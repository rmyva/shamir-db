//! Top-level connection entry-point and pre-auth first-frame dispatcher.
//!
//! One strict dispatcher classifies the first frame (SCRAM activation,
//! key login or reconnect) and hands off to the corresponding flow in
//! `super::flow`. Anything unrecognised — maps, named maps, old numeric
//! request envelopes, old resume frames — is rejected before any flow
//! work starts.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::latency::{target_constant_time_ms, LatencyPadGuard};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::TransportKind;
use shamir_connect::server::handshake::{
    AUTH_ATTEMPT_ADMISSION, AUTH_ATTEMPT_BAD_PROOF, AUTH_ATTEMPT_IO_OR_DECODE,
    AUTH_ATTEMPT_LOCKED_OUT, AUTH_ATTEMPT_POLICY, AUTH_ATTEMPT_RATE_LIMITED, AUTH_ATTEMPT_SUCCESS,
    AUTH_ATTEMPT_UNKNOWN_USER, AUTH_ATTEMPT_UNSUPPORTED_VERSION,
};
use shamir_connect::server::lockout::subnet_of;
use shamir_connect::server::rate_limit::RateDecision;

use crate::conn_limiter::ConnGuard;
use crate::framer::Framer;

use super::flow::first_frame::{classify_first_frame, FirstFrameKind};
use super::request_loop::request_loop;
use super::ConnectionContext;

pub(crate) fn checked_query_version(version: u32) -> Result<u8, std::num::TryFromIntError> {
    u8::try_from(version)
}

/// Helper for the auth_attempts_total counter — keeps the result label
/// values consistent across emit sites.
fn record_auth_attempt(result: &'static str) {
    metrics::counter!("auth_attempts_total", "result" => result).increment(1);
}

pub(super) fn audit_emit(
    ctx: &ConnectionContext,
    event: &str,
    user: &str,
    subnet: shamir_connect::server::lockout::Subnet,
    sid_prefix: Option<&[u8; 8]>,
    result: &str,
) {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(error) => {
            tracing::error!(%error, "audit clock unavailable");
            return;
        }
    };
    let prefix = sid_prefix.copied().unwrap_or([0u8; 8]);
    if let Err(error) = ctx.audit.append(
        event,
        match ctx.transport_kind {
            TransportKind::Tcp => "tcp",
            TransportKind::WebSocket => "ws",
            TransportKind::Unix => "unix",
            TransportKind::Quic => "quic",
            TransportKind::Jack => "jack",
        },
        user,
        format!("{:?}", subnet),
        prefix,
        result,
        Vec::new(),
        now_ns,
    ) {
        tracing::error!(%error, "audit append rejected event");
    }
}

/// Spec §8 `HANDSHAKE_TIMEOUT = max(15s, kdf_time × 5)` — the absolute
/// budget for the post-`auth_init` handshake (challenge → proof → auth
/// decision). `kdf_time` MUST be the EFFECTIVE challenge time — a known
/// user's stored KDF time, else the listener default.
pub(crate) fn handshake_budget(kdf_time: u32) -> Duration {
    Duration::from_secs(15).max(Duration::from_secs(u64::from(kdf_time) * 5))
}

/// Best-effort terminal close with a FIXED grace: a backpressured
/// transport (e.g. a WS close handshake that never completes) must not
/// retain the connection task — and the admission guards that live until
/// it returns — past this bound (RV-TRANSPORT-TCP-B5244FA2). The result
/// is intentionally ignored: shutdown is advisory.
async fn bounded_shutdown<F: Framer>(framer: &mut F) {
    const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, framer.shutdown()).await;
}

async fn bounded_close<F: Framer>(framer: &mut F, err: &crate::framer::FramerError) {
    const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
    if let Some((code, reason)) = err.ws_close_code() {
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, framer.close_with(code, reason)).await;
    } else {
        bounded_shutdown(framer).await;
    }
}

/// Failure-only diagnostics: debug level so an unauthenticated peer cannot
/// amplify the log; the test tracing ring captures debug.
fn note_pre_challenge_close(rule: &'static str) {
    tracing::debug!(rule, "connection closed before challenge");
}

pub(super) fn prefix_8(sid: &[u8; 32]) -> [u8; 8] {
    let mut out = [0u8; 8];
    out.copy_from_slice(&sid[..8]);
    out
}

#[derive(Debug)]
pub(super) enum HandshakeError {
    /// Read error from the transport, retained so WS rejection codes survive.
    Framer(crate::framer::FramerError),
    Io,
    Decode,
    Policy,
    /// Client sent an invalid `client_proof`. Carries the per-pair
    /// exponential backoff (spec §5.2.5 NORMATIVE) returned by
    /// [`LockoutStore::register_failure`] so the negative-path latency pad
    /// can be widened to `max(constant_time_floor, backoff_ms)` — i.e. the
    /// Nth failure from a `(subnet, username_hash)` pair is delayed
    /// `100ms × 2^N` (capped 30s) before its response is released (NEW-2).
    BadProof {
        /// Backoff delay in milliseconds dictated by the failure count for
        /// this pair. `0` only if the store reports no backoff.
        backoff_ms: u64,
    },
    UnknownUser,
    LockedOut,
    /// Session admission rejected by the per-user cap (spec §7.4; internal
    /// only — the wire sees a generic failure). NOT a wrong-password event:
    /// no lockout failure registration, no lockout reset.
    Admission,
    /// Client requested a handshake-protocol version this server does not
    /// implement. Fast-rejected before any Argon2id work.
    UnsupportedVersion,
}

/// Top-level entry — drive a single accepted connection through its
/// pre-auth handshake flow and, on success, the post-handshake request
/// loop.
///
/// Generic over [`Framer`] so the same code path serves both TCP+TLS
/// (`TcpFramer`) and WebSocket (`WsFramer`). Caller is responsible for:
/// - Performing the TLS handshake (and WS upgrade for WS listeners).
/// - Extracting the TLS exporter BEFORE constructing the framer (the
///   raw TLS stream is moved into the framer at construction time).
/// - Choosing the right exporter (`[0u8; 32]` for `binding_mode = 0x00`
///   or `0x02`; real exporter for `0x01`).
/// - Wiring the listener-pinned `binding_mode` into [`ConnectionContext`].
///
/// `peer_addr` is used for subnet derivation (rate-limit / lockout keys).
pub async fn handle_connection<F>(
    ctx: Arc<ConnectionContext>,
    peer_addr: SocketAddr,
    framer: F,
    exporter: [u8; 32],
) where
    F: Framer,
{
    handle_connection_with_guard(ctx, peer_addr, framer, exporter, None).await;
}

/// [`handle_connection`] variant that promotes the connection's guard from
/// unauthenticated to authenticated once login succeeds.
pub async fn handle_connection_with_guard<F>(
    ctx: Arc<ConnectionContext>,
    peer_addr: SocketAddr,
    mut framer: F,
    exporter: [u8; 32],
    conn_guard: Option<&mut ConnGuard>,
) where
    F: Framer,
{
    let subnet = subnet_of(peer_addr.ip());

    // Pre-handshake: rate-limit per-subnet.
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => {
            note_pre_challenge_close("clock_unavailable");
            bounded_shutdown(&mut framer).await;
            return;
        }
    };
    match ctx.rate_limit.check(subnet, now_ns) {
        RateDecision::Allowed => {}
        RateDecision::RateLimited { retry_after_secs } => {
            tracing::info!(
                ip_subnet = ?subnet,
                retry_after_secs,
                "rate_limited at accept",
            );
            if ctx.refusal_audit.is_due(subnet, now_ns) {
                audit_emit(
                    &ctx,
                    "rate_limited",
                    "<unknown>",
                    subnet,
                    None,
                    "rate_limited",
                );
            }
            record_auth_attempt(AUTH_ATTEMPT_RATE_LIMITED);
            note_pre_challenge_close("rate_limit");
            // Best-effort drop — peer hasn't sent anything yet.
            bounded_shutdown(&mut framer).await;
            return;
        }
    }

    // Per-connection scratch buffers (Optim #1 / Optim #7 zero-alloc loop).
    let mut frame_buf: Vec<u8> =
        Vec::with_capacity(shamir_tunables::instance_defaults::IO_FRAME_BUFFER_CAP);
    let mut write_scratch: Vec<u8> =
        Vec::with_capacity(shamir_tunables::instance_defaults::IO_FRAME_BUFFER_CAP);

    // Read the first frame up-front (bounded by auth_init_timeout and the
    // pre-auth 4 KiB ceiling). This frame is then classified strictly and
    // dispatched to the matching flow.
    //
    // HIGH-1: MAX_PRE_AUTH_FRAME (4 KiB) — an unauthenticated peer must
    // never make the server allocate the post-auth 16 MiB ceiling.
    let read_fut = framer.read_frame_into(MAX_PRE_AUTH_FRAME, &mut frame_buf);
    match tokio::time::timeout(ctx.auth_init_timeout, read_fut).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::debug!(?e, "first frame read failed");
            note_pre_challenge_close("first_frame_read_error");
            bounded_close(&mut framer, &e).await;
            return;
        }
        Err(_elapsed) => {
            tracing::info!(
                timeout_ms = ctx.auth_init_timeout.as_millis() as u64,
                ?subnet,
                "first frame timeout (slow-loris)",
            );
            note_pre_challenge_close("auth_init_timeout");
            bounded_shutdown(&mut framer).await;
            return;
        }
    }

    // Latency padding covers the entire auth flow so negative paths can't
    // be timed (spec §8.5).
    let pad_guard = LatencyPadGuard::start();

    // Strict first-frame classification and dispatch. Each flow wraps its
    // own reads in its own budget (SCRAM in the spec §8 handshake budget;
    // key login / reconnect in 15 s read timeouts).
    let flow_result = match classify_first_frame(&frame_buf) {
        Some(FirstFrameKind::Scram) => {
            super::flow::scram_activation::run(
                &ctx,
                &mut framer,
                &frame_buf,
                &mut write_scratch,
                subnet,
                exporter,
            )
            .await
        }
        Some(FirstFrameKind::KeyLogin) => {
            super::flow::key_login::run(
                &ctx,
                &mut framer,
                &frame_buf,
                &mut write_scratch,
                subnet,
                exporter,
            )
            .await
        }
        Some(FirstFrameKind::Reconnect) => {
            super::flow::reconnect::run(
                &ctx,
                &mut framer,
                &frame_buf,
                &mut write_scratch,
                subnet,
                exporter,
            )
            .await
        }
        None => Err(HandshakeError::Decode),
    };

    match flow_result {
        Ok(session) => {
            // Pad on success path too — both paths must be wall-clock equivalent.
            let pad = pad_guard.finish_with_target(target_constant_time_ms());
            if pad > Duration::ZERO {
                tokio::time::sleep(pad).await;
            }
            record_auth_attempt(AUTH_ATTEMPT_SUCCESS);
            if let Some(guard) = conn_guard {
                guard.promote();
            }
            // Split the framer into directional halves — the duplex request
            // loop (M1) drives reading and writing from independent tasks.
            let (reader, writer) = framer.split();
            request_loop(ctx, reader, writer, Arc::new(session)).await;
        }
        Err(e) => {
            // Bucket the failure into a coarse counter label. Detailed
            // categorisation (which user / which subnet) lives in the
            // audit log; the counter is for at-a-glance dashboards.
            let label = match &e {
                HandshakeError::LockedOut => AUTH_ATTEMPT_LOCKED_OUT,
                HandshakeError::BadProof { .. } => AUTH_ATTEMPT_BAD_PROOF,
                HandshakeError::UnknownUser => AUTH_ATTEMPT_UNKNOWN_USER,
                HandshakeError::Admission => AUTH_ATTEMPT_ADMISSION,
                HandshakeError::UnsupportedVersion => AUTH_ATTEMPT_UNSUPPORTED_VERSION,
                HandshakeError::Policy => AUTH_ATTEMPT_POLICY,
                HandshakeError::Framer(_) | HandshakeError::Io | HandshakeError::Decode => {
                    AUTH_ATTEMPT_IO_OR_DECODE
                }
            };
            record_auth_attempt(label);
            // NEW-2: on a bad `client_proof`, widen the latency pad to the
            // per-pair exponential backoff (spec §5.2.5). The constant-time
            // floor (spec §8.5) remains the lower bound. All other failure
            // variants carry no backoff → pad with the floor only.
            let backoff_ms = match &e {
                HandshakeError::BadProof { backoff_ms } => *backoff_ms,
                _ => 0,
            };
            let target_ms = target_constant_time_ms().max(backoff_ms);
            let pad = pad_guard.finish_with_target(target_ms);
            if pad > Duration::ZERO {
                tokio::time::sleep(pad).await;
            }
            // RV-TRANSPORT-TCP-B5244FA2: bounded so a backpressured
            // transport cannot retain the connection task (and the
            // admission guards that live until it returns) after the
            // handshake is already over.
            match &e {
                HandshakeError::Framer(error) => bounded_close(&mut framer, error).await,
                _ => bounded_shutdown(&mut framer).await,
            }
        }
    }
}
