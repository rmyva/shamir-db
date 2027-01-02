//! Per-transport accept loops for the launched server: TCP+TLS, plain TCP,
//! local IPC, QUIC, native WSS and browser WSS. Each loop reserves connection
//! slots (global + per-IP) before any expensive handshake work and runs
//! every connection task under `run_until_cancelled`.

use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use shamir_transport_ipc::IpcListener;
use shamir_transport_quic::{
    Delivery, QuicConnection, QuicError, QuicIncoming, QuicListener, QuicStream, Refusal,
};
use shamir_transport_tcp::tls::extract_tls_exporter;
use shamir_transport_ws::browser::{validate_origin, BrowserOriginPolicy};
use shamir_transport_ws::server::{
    accept_browser_ws_with_origin, accept_native_ws, BROWSER_WS_PATH,
};
use shamir_transport_ws::tls_exporter::BROWSER_CHANNEL_BINDING;
use shamir_transport_ws::{PreAuthLimited, MAX_PRE_AUTH_BYTES};
use shamir_types::core::bounded_text::log_text;

use tokio::net::TcpListener;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;

use crate::conn_limiter::{ConnGuard, ConnLimiter, PerIpLimiter};
use crate::connection::{handle_connection_with_guard, ConnectionContext};
use crate::framer::{TcpFramer, WsFramer};
use crate::observability::ListenerHealth;

use super::helpers::{run_until_cancelled, IPC_PEER_ADDR};

/// Per-listener WS accept parameters (endpoint path + origin policy),
/// bundled so the accept-loop signatures stay under the clippy
/// argument limit.
pub(super) struct WsAcceptParams {
    pub(super) path: String,
    pub(super) policy: Arc<BrowserOriginPolicy>,
}

/// TCP+TLS accept loop. The accept_loop itself never blocks: every step
/// is async, and per-connection work is `tokio::spawn`'d so multiple
/// in-flight TLS handshakes / Argon2id verifies don't serialise on the
/// listener.
pub(super) async fn accept_loop_tcp(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    ctx: Arc<ConnectionContext>,
    shutdown: tokio_util::sync::CancellationToken,
    limiter: ConnLimiter,
    per_ip: PerIpLimiter,
) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                tracing::debug!("accept_loop_tcp: shutdown cancelled, exiting");
                break;
            }
            res = listener.accept() => {
                let (tcp, peer_addr) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(?e, "tcp accept failed; sleeping briefly");
                        tokio::time::sleep(shamir_tunables::instance_defaults::SERVER_POLL_INTERVAL).await;
                        continue;
                    }
                };
                // Reserve a slot BEFORE the TLS handshake so a saturated
                // server doesn't waste CPU on TLS for connections we're
                // about to close. Drop closes the TCP socket immediately
                // (the `tcp` binding goes out of scope) — kernel sends RST.
                let guard = match limiter.try_acquire_unauthenticated() {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ?peer_addr,
                            active = limiter.active(),
                            cap = limiter.cap(),
                            "max_active_connections reached, refusing",
                        );
                        continue;
                    }
                };
                // Cheapest-check-first: the global cap already rejected
                // above; now enforce the per-source-IP cap before we burn
                // TLS CPU on a host that's already at its allowance. If
                // this rejects, the global `guard` drops here, releasing
                // the global slot (audit §2a / top-5 #4).
                let per_ip_guard = match per_ip.try_acquire(peer_addr.ip()) {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ip = %peer_addr.ip(),
                            active = per_ip.active(peer_addr.ip()),
                            cap = per_ip.cap(),
                            "max_active_connections_per_ip reached, refusing",
                        );
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let ctx = ctx.clone();
                let tasks = ctx.tasks.clone();
                tasks.spawn(run_until_cancelled(shutdown.clone(), async move {
                    let mut guard = guard; // keep alive and promote on login
                    let _per_ip_guard = per_ip_guard;
                    // Bound the TLS handshake — without this a client that
                    // opens a TCP socket and never sends a ClientHello
                    // holds the slot forever (audit §2a / top-5 #4).
                    // Reuses `ctx.auth_init_timeout` (the same window that
                    // bounds the post-handshake `auth_init` read).
                    let tls = match tokio::time::timeout(
                        ctx.auth_init_timeout,
                        acceptor.accept(tcp),
                    ).await {
                        Ok(Ok(t)) => t,
                        Ok(Err(e)) => {
                            tracing::debug!(?peer_addr, ?e, "tls handshake failed");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(
                                ?peer_addr,
                                timeout = ?ctx.auth_init_timeout,
                                "tls handshake timed out",
                            );
                            return;
                        }
                    };
                    let exporter = match extract_tls_exporter(&tls) {
                        Ok(exporter) => exporter,
                        Err(e) => {
                            tracing::warn!(?peer_addr, ?e, "TLS exporter unavailable; closing connection");
                            return;
                        }
                    };
                    let framer = TcpFramer::new(tls);
                    handle_connection_with_guard(ctx, peer_addr, framer, exporter, Some(&mut guard))
                        .await;
                }));
            }
        }
    }
}

/// Plain (no TLS) TCP accept loop — `binding_mode = None`, channel binding
/// is always `[0u8; 32]` (spec TRANSPORT_TCP §4: `tcp+plain` always carries
/// zeroed `tls_exporter_or_zeros`). `bind_tcp`'s `ListenerProfile::Plain`
/// policy (loopback-only) already gated the bind itself before this loop
/// starts; `Config::validate` gates it a second time at config-load time.
/// No TLS handshake step, so no handshake-timeout wrapper is needed here —
/// `handle_connection` already bounds the first-frame (`auth_init`) read by
/// `ctx.auth_init_timeout`.
pub(super) async fn accept_loop_plain(
    listener: TcpListener,
    ctx: Arc<ConnectionContext>,
    shutdown: tokio_util::sync::CancellationToken,
    limiter: ConnLimiter,
    per_ip: PerIpLimiter,
) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                tracing::debug!("accept_loop_plain: shutdown cancelled, exiting");
                break;
            }
            res = listener.accept() => {
                let (tcp, peer_addr) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(?e, "tcp accept failed; sleeping briefly");
                        tokio::time::sleep(shamir_tunables::instance_defaults::SERVER_POLL_INTERVAL).await;
                        continue;
                    }
                };
                let guard = match limiter.try_acquire_unauthenticated() {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ?peer_addr,
                            active = limiter.active(),
                            cap = limiter.cap(),
                            "max_active_connections reached, refusing",
                        );
                        continue;
                    }
                };
                let per_ip_guard = match per_ip.try_acquire(peer_addr.ip()) {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ip = %peer_addr.ip(),
                            active = per_ip.active(peer_addr.ip()),
                            cap = per_ip.cap(),
                            "max_active_connections_per_ip reached, refusing",
                        );
                        continue;
                    }
                };
                let ctx = ctx.clone();
                let tasks = ctx.tasks.clone();
                tasks.spawn(run_until_cancelled(shutdown.clone(), async move {
                    let mut guard = guard; // keep alive and promote on login
                    let _per_ip_guard = per_ip_guard;
                    let framer = TcpFramer::new(tcp);
                    handle_connection_with_guard(
                        ctx,
                        peer_addr,
                        framer,
                        [0u8; 32],
                        Some(&mut guard),
                    )
                    .await;
                }));
            }
        }
    }
}

/// Local-IPC (Unix domain socket / Windows Named Pipe) accept loop.
/// `binding_mode = None`, channel binding always `[0u8; 32]` — same
/// wire-level semantics as [`accept_loop_plain`], just over
/// `shamir_transport_ipc::IpcStream` instead of a bare `TcpStream`. No TLS
/// handshake, so (as with `accept_loop_plain`) no extra handshake-timeout
/// wrapper is needed — `handle_connection` already bounds the first-frame
/// read by `ctx.auth_init_timeout`.
pub(super) async fn accept_loop_ipc(
    mut listener: IpcListener,
    ctx: Arc<ConnectionContext>,
    shutdown: tokio_util::sync::CancellationToken,
    limiter: ConnLimiter,
    per_ip: PerIpLimiter,
) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                tracing::debug!("accept_loop_ipc: shutdown cancelled, exiting");
                break;
            }
            res = listener.accept() => {
                let stream = match res {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(?e, "ipc accept failed; sleeping briefly");
                        tokio::time::sleep(shamir_tunables::instance_defaults::SERVER_POLL_INTERVAL).await;
                        continue;
                    }
                };
                let guard = match limiter.try_acquire_unauthenticated() {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            active = limiter.active(),
                            cap = limiter.cap(),
                            "max_active_connections reached, refusing (ipc)",
                        );
                        continue;
                    }
                };
                let per_ip_guard = match per_ip.try_acquire(IPC_PEER_ADDR.ip()) {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            active = per_ip.active(IPC_PEER_ADDR.ip()),
                            cap = per_ip.cap(),
                            "max_active_connections_per_ip reached, refusing (ipc)",
                        );
                        continue;
                    }
                };
                let ctx = ctx.clone();
                let tasks = ctx.tasks.clone();
                tasks.spawn(run_until_cancelled(shutdown.clone(), async move {
                    let mut guard = guard; // keep alive and promote on login
                    let _per_ip_guard = per_ip_guard;
                    let framer = TcpFramer::new(stream);
                    handle_connection_with_guard(
                        ctx,
                        IPC_PEER_ADDR,
                        framer,
                        [0u8; 32],
                        Some(&mut guard),
                    )
                    .await;
                }));
            }
        }
    }
}

/// How long a stopping QUIC listener waits for its closes to be sent.
const QUIC_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// How long a stopping server waits for a connection to deliver its replies;
/// within the shutdown's connection drain budget.
const QUIC_STOP_WAIT: Duration = Duration::from_secs(6);

/// The pause before a stopped QUIC endpoint is bound again.
const QUIC_REBIND_PAUSE: Duration = Duration::from_secs(1);

/// Failures with no connection taken in between after which the server is not
/// ready.
const QUIC_FAILURES_UNTIL_NOT_READY: u32 = 3;

/// What one QUIC listener has told [`ListenerHealth`].
struct QuicFailures {
    health: Arc<ListenerHealth>,
    count: u32,
    down: bool,
}

impl QuicFailures {
    fn failed(&mut self) {
        metrics::counter!("shamir_listener_failures_total", "transport" => "quic").increment(1);
        self.count = self.count.saturating_add(1);
        if self.count >= QUIC_FAILURES_UNTIL_NOT_READY && !self.down {
            self.down = true;
            self.health.lost();
        }
    }

    fn restored(&mut self) {
        if std::mem::take(&mut self.down) {
            self.health.restored();
        }
    }
}

/// QUIC accept loop — `binding_mode = TlsExporter`, or with `origins` the
/// browser profile over WebTransport (`TlsNoExport`). Slots are reserved before
/// the handshake, as on TCP, for validated addresses only (the listener answers
/// every other with a Retry).
pub(super) async fn accept_loop_quic(
    listener: QuicListener,
    ctx: Arc<ConnectionContext>,
    shutdown: tokio_util::sync::CancellationToken,
    limiter: ConnLimiter,
    per_ip: PerIpLimiter,
    origins: Option<Arc<BrowserOriginPolicy>>,
    health: Arc<ListenerHealth>,
) {
    run_quic_listener(listener, &shutdown, health, |incoming| {
        let peer_addr = incoming.remote_address();
        let guard = match limiter.try_acquire_unauthenticated() {
            Some(g) => g,
            None => {
                tracing::debug!(
                    ?peer_addr,
                    active = limiter.active(),
                    cap = limiter.cap(),
                    "max_active_connections reached (quic), refusing",
                );
                incoming.refuse();
                return;
            }
        };
        let per_ip_guard = match per_ip.try_acquire(peer_addr.ip()) {
            Some(g) => g,
            None => {
                tracing::debug!(
                    ip = %peer_addr.ip(),
                    active = per_ip.active(peer_addr.ip()),
                    cap = per_ip.cap(),
                    "max_active_connections_per_ip reached (quic), refusing",
                );
                incoming.refuse();
                return;
            }
        };
        let ctx = ctx.clone();
        let shutdown = shutdown.clone();
        let origins = origins.clone();
        let tasks = ctx.tasks.clone();
        tasks.spawn(async move {
            let mut guard = guard;
            let _per_ip_guard = per_ip_guard;
            serve_quic(ctx, incoming, shutdown, origins, &mut guard).await;
        });
    })
    .await;
}

/// The shared QUIC loop body: hand every incoming attempt to `on_incoming`;
/// a stopped, dead or panicking endpoint is reported through
/// [`ListenerHealth`] and the same address is bound again, until shutdown.
/// Drains the listener on exit.
async fn run_quic_listener(
    mut listener: QuicListener,
    shutdown: &tokio_util::sync::CancellationToken,
    health: Arc<ListenerHealth>,
    mut on_incoming: impl FnMut(QuicIncoming),
) {
    let mut failures = QuicFailures {
        health,
        count: 0,
        down: false,
    };
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                tracing::debug!("accept_loop_quic: shutdown cancelled, exiting");
                break;
            }
            // A panic of the library ends the endpoint the same way.
            accepted = AssertUnwindSafe(listener.accept()).catch_unwind() => {
                let Ok(Some(incoming)) = accepted else {
                    tracing::error!("quic endpoint stopped, binding it again");
                    failures.failed();
                    let rebound = listener.rebind(QUIC_REBIND_PAUSE, |error| {
                        tracing::error!(%error, "quic endpoint could not be bound");
                        failures.failed();
                    });
                    listener = tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => return,
                        rebound = rebound => rebound,
                    };
                    failures.restored();
                    continue;
                };
                failures.count = 0;
                on_incoming(incoming);
            }
        }
    }
    listener.drain(QUIC_CLOSE_GRACE).await;
}

/// One QUIC connection: handshake, the client's stream, the protocol, then the
/// wait for the peer to have the replies, all under the connection's slots. A
/// server shutdown stops the reading as over TCP and closes with its code once
/// the replies are delivered.
async fn serve_quic(
    ctx: Arc<ConnectionContext>,
    incoming: QuicIncoming,
    shutdown: tokio_util::sync::CancellationToken,
    origins: Option<Arc<BrowserOriginPolicy>>,
    guard: &mut ConnGuard,
) {
    let peer_addr = incoming.remote_address();
    // One bound for everything up to the first frame.
    let deadline = Instant::now() + ctx.auth_init_timeout;
    let handshake = incoming.handshake_unless(shutdown.cancelled());
    let connection = match tokio::time::timeout_at(deadline, handshake).await {
        Ok(Ok(Some(connection))) => connection,
        // Closed with the code of the shutdown.
        Ok(Ok(None)) => return,
        Ok(Err(e)) => {
            tracing::debug!(?peer_addr, error = %log_text(&e), "quic handshake failed");
            return;
        }
        Err(_) => {
            tracing::debug!(
                ?peer_addr,
                timeout = ?ctx.auth_init_timeout,
                "quic handshake timed out",
            );
            return;
        }
    };
    let mut delivery = None;
    {
        let served = async {
            match &origins {
                None => {
                    serve_quic_stream(ctx, peer_addr, &connection, deadline, &mut delivery, guard)
                        .await
                }
                Some(origins) => {
                    serve_webtransport(
                        ctx,
                        peer_addr,
                        &connection,
                        deadline,
                        origins,
                        &mut delivery,
                        guard,
                    )
                    .await
                }
            }
        };
        tokio::pin!(served);
        // Dropping `served` cancels the work before the login; the request
        // loop, a task of its own, sees the drain signal and flushes.
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {}
            _ = &mut served => {}
        }
    }
    let overdue = async {
        shutdown.cancelled().await;
        tokio::time::sleep(QUIC_STOP_WAIT).await;
    };
    let finished = connection.finish(delivery, origins.is_some(), shutdown.is_cancelled());
    tokio::select! {
        () = finished => {}
        () = overdue => connection.close_for_shutdown(),
    }
}

async fn serve_quic_stream(
    ctx: Arc<ConnectionContext>,
    peer_addr: SocketAddr,
    connection: &QuicConnection,
    deadline: Instant,
    delivery: &mut Option<Delivery>,
    guard: &mut ConnGuard,
) {
    let exporter = match connection.exporter() {
        Ok(exporter) => exporter,
        Err(e) => {
            tracing::warn!(?peer_addr, error = %log_text(&e), "TLS exporter unavailable; closing connection");
            return;
        }
    };
    // The stream appears with the client's first bytes.
    match tokio::time::timeout_at(deadline, connection.accept_stream()).await {
        Ok(Ok(mut stream)) => {
            *delivery = Some(stream.delivery());
            let framer = quic_framer(stream, connection, deadline);
            handle_connection_with_guard(ctx, peer_addr, framer, exporter, Some(guard)).await;
        }
        Ok(Err(e)) => tracing::debug!(?peer_addr, error = %log_text(&e), "quic stream not opened"),
        Err(_) => tracing::debug!(?peer_addr, "quic stream not opened in time"),
    }
}

/// The framing of TCP over the connection's stream: the first frame is due by
/// `deadline`, and the login widens what the peer may send unread.
fn quic_framer(
    stream: QuicStream,
    connection: &QuicConnection,
    deadline: Instant,
) -> TcpFramer<QuicStream> {
    let connection = connection.clone();
    TcpFramer::new(stream)
        .with_first_frame_deadline(deadline)
        .with_on_login(move || connection.lift_receive_window())
}

/// The browser profile: the CONNECT request (path, `Origin`), then the
/// session's stream, all within the handshake window. The channel binding is
/// zeros, as for the browser WebSocket.
async fn serve_webtransport(
    ctx: Arc<ConnectionContext>,
    peer_addr: SocketAddr,
    connection: &QuicConnection,
    deadline: Instant,
    origins: &BrowserOriginPolicy,
    delivery: &mut Option<Delivery>,
    guard: &mut ConnGuard,
) {
    let session = open_webtransport(peer_addr, connection, origins);
    match tokio::time::timeout_at(deadline, session).await {
        Ok(Ok(Some((mut stream, origin)))) => {
            *delivery = Some(stream.delivery());
            let ctx = Arc::new(ctx.with_origin(origin));
            let framer = quic_framer(stream, connection, deadline);
            handle_connection_with_guard(
                ctx,
                peer_addr,
                framer,
                BROWSER_CHANNEL_BINDING,
                Some(guard),
            )
            .await;
        }
        Ok(Ok(None)) => {}
        Ok(Err(e)) => {
            tracing::debug!(?peer_addr, error = %log_text(&e), "webtransport session not opened")
        }
        Err(_) => tracing::debug!(?peer_addr, "webtransport session not opened in time"),
    }
}

/// The session's stream and origin; `None` for a refused request.
async fn open_webtransport(
    peer_addr: SocketAddr,
    connection: &QuicConnection,
    origins: &BrowserOriginPolicy,
) -> Result<Option<(QuicStream, String)>, QuicError> {
    let request = connection.accept_webtransport().await?;
    if request.path() != BROWSER_WS_PATH {
        tracing::debug!(
            ?peer_addr,
            path = request.path(),
            "webtransport path refused"
        );
        request.reject(Refusal::NotFound).await?;
        return Ok(None);
    }
    if let Err(e) = validate_origin(origins, request.origin()) {
        tracing::debug!(?peer_addr, ?e, "webtransport origin refused");
        request.reject(Refusal::Forbidden).await?;
        return Ok(None);
    }
    let origin = request.origin().unwrap_or_default().to_owned();
    Ok(Some((request.accept().await?, origin)))
}

/// Native WSS accept loop — `tcp -> tls -> ws upgrade -> handle_connection`.
/// binding_mode = TlsExporter. The exporter is extracted BEFORE the WS
/// upgrade by choice: it keeps the extraction failure a cheap pre-upgrade
/// reject. (TLS remains reachable post-upgrade via `ws.get_ref()`; the
/// earlier ordering is a choice, not an access restriction.)
pub(super) async fn accept_loop_ws_native(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    ctx: Arc<ConnectionContext>,
    shutdown: tokio_util::sync::CancellationToken,
    limiter: ConnLimiter,
    per_ip: PerIpLimiter,
    params: WsAcceptParams,
) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                tracing::debug!("accept_loop_ws_native: shutdown cancelled, exiting");
                break;
            }
            res = listener.accept() => {
                let (tcp, peer_addr) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(?e, "ws accept failed; sleeping briefly");
                        tokio::time::sleep(shamir_tunables::instance_defaults::SERVER_POLL_INTERVAL).await;
                        continue;
                    }
                };
                let guard = match limiter.try_acquire_unauthenticated() {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ?peer_addr,
                            active = limiter.active(),
                            cap = limiter.cap(),
                            "max_active_connections reached (ws native), refusing",
                        );
                        continue;
                    }
                };
                let per_ip_guard = match per_ip.try_acquire(peer_addr.ip()) {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ip = %peer_addr.ip(),
                            active = per_ip.active(peer_addr.ip()),
                            cap = per_ip.cap(),
                            "max_active_connections_per_ip reached (ws native), refusing",
                        );
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let ctx = ctx.clone();
                let params = WsAcceptParams {
                    path: params.path.clone(),
                    policy: params.policy.clone(),
                };
                let tasks = ctx.tasks.clone();
                tasks.spawn(run_until_cancelled(shutdown.clone(), async move {
                    let mut guard = guard;
                    let _per_ip_guard = per_ip_guard;
                    let tls = match tokio::time::timeout(
                        ctx.auth_init_timeout,
                        acceptor.accept(tcp),
                    ).await {
                        Ok(Ok(t)) => t,
                        Ok(Err(e)) => {
                            tracing::debug!(?peer_addr, ?e, "tls handshake failed (ws native)");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(
                                ?peer_addr,
                                timeout = ?ctx.auth_init_timeout,
                                "tls handshake timed out (ws native)",
                            );
                            return;
                        }
                    };
                    // Extract BEFORE the WS upgrade by choice (cheap
                    // pre-upgrade reject on failure); TLS stays reachable
                    // after the upgrade via `ws.get_ref()`.
                    let exporter = match extract_tls_exporter(&tls) {
                        Ok(exporter) => exporter,
                        Err(e) => {
                            tracing::warn!(?peer_addr, ?e, "TLS exporter unavailable; closing connection");
                            return;
                        }
                    };
                    let (limited, gate) = PreAuthLimited::new(tls, MAX_PRE_AUTH_BYTES);
                    let ws = match tokio::time::timeout(
                        ctx.auth_init_timeout,
                        accept_native_ws(limited, &params.path, &params.policy),
                    ).await {
                        Ok(Ok(ws)) => ws,
                        Ok(Err(e)) => {
                            tracing::debug!(?peer_addr, ?e, "ws native upgrade failed");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(
                                ?peer_addr,
                                timeout = ?ctx.auth_init_timeout,
                                "ws native upgrade timed out",
                            );
                            return;
                        }
                    };
                    let framer = WsFramer::with_pre_auth_gate(ws, gate);
                    handle_connection_with_guard(ctx, peer_addr, framer, exporter, Some(&mut guard))
                        .await;
                }));
            }
        }
    }
}

/// Browser WSS accept loop — origin-allowlist enforced inside
/// `accept_browser_ws_with_origin`. binding_mode = TlsNoExport (exporter = zeros per
/// spec §6.4 because the JS environment can't access it).
pub(super) async fn accept_loop_ws_browser(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    ctx: Arc<ConnectionContext>,
    shutdown: tokio_util::sync::CancellationToken,
    limiter: ConnLimiter,
    per_ip: PerIpLimiter,
    params: WsAcceptParams,
) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                tracing::debug!("accept_loop_ws_browser: shutdown cancelled, exiting");
                break;
            }
            res = listener.accept() => {
                let (tcp, peer_addr) = match res {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(?e, "ws-browser accept failed; sleeping briefly");
                        tokio::time::sleep(shamir_tunables::instance_defaults::SERVER_POLL_INTERVAL).await;
                        continue;
                    }
                };
                let guard = match limiter.try_acquire_unauthenticated() {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ?peer_addr,
                            active = limiter.active(),
                            cap = limiter.cap(),
                            "max_active_connections reached (ws browser), refusing",
                        );
                        continue;
                    }
                };
                let per_ip_guard = match per_ip.try_acquire(peer_addr.ip()) {
                    Some(g) => g,
                    None => {
                        tracing::debug!(
                            ip = %peer_addr.ip(),
                            active = per_ip.active(peer_addr.ip()),
                            cap = per_ip.cap(),
                            "max_active_connections_per_ip reached (ws browser), refusing",
                        );
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let ctx = ctx.clone();
                let params = WsAcceptParams {
                    path: params.path.clone(),
                    policy: params.policy.clone(),
                };
                let tasks = ctx.tasks.clone();
                tasks.spawn(run_until_cancelled(shutdown.clone(), async move {
                    let mut guard = guard;
                    let _per_ip_guard = per_ip_guard;
                    let tls = match tokio::time::timeout(
                        ctx.auth_init_timeout,
                        acceptor.accept(tcp),
                    ).await {
                        Ok(Ok(t)) => t,
                        Ok(Err(e)) => {
                            tracing::debug!(?peer_addr, ?e, "tls handshake failed (ws browser)");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(
                                ?peer_addr,
                                timeout = ?ctx.auth_init_timeout,
                                "tls handshake timed out (ws browser)",
                            );
                            return;
                        }
                    };
                    // Browser binding mode: exporter MUST be zeros per spec.
                    let exporter = BROWSER_CHANNEL_BINDING;
                    let (limited, gate) = PreAuthLimited::new(tls, MAX_PRE_AUTH_BYTES);
                    let (ws, origin) = match tokio::time::timeout(
                        ctx.auth_init_timeout,
                        accept_browser_ws_with_origin(limited, &params.path, &params.policy),
                    ).await {
                        Ok(Ok(accepted)) => accepted,
                        Ok(Err(e)) => {
                            tracing::debug!(?peer_addr, ?e, "ws browser upgrade failed");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(
                                ?peer_addr,
                                timeout = ?ctx.auth_init_timeout,
                                "ws browser upgrade timed out",
                            );
                            return;
                        }
                    };
                    let framer = WsFramer::with_pre_auth_gate(ws, gate);
                    handle_connection_with_guard(
                        Arc::new(ctx.with_origin(origin)),
                        peer_addr,
                        framer,
                        exporter,
                        Some(&mut guard),
                    ).await;
                }));
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/metrics/quic_failure_tests.rs"]
mod quic_failure_tests;

#[cfg(test)]
#[path = "tests/quic_stop_tests.rs"]
mod quic_stop_tests;
