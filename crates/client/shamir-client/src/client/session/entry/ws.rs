//! WebSocket and plain-TCP entry points: [`Client::connect_ws`],
//! [`Client::connect_plain`], [`Client::connect_ws_browser`],
//! [`Client::connect_key_ws`] and [`Client::connect_key_ws_browser`]. Same
//! three steps as the TCP twins in `native.rs`: dial, `run_scram` / key
//! login, `assemble`.

use std::future::Future;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::aws_lc_rs::default_provider;
use tokio::io::AsyncRead;

use shamir_connect::common::types::ProtocolVersion;
use shamir_connect::common::username::NormalizedUsername;
use shamir_types::core::own_frame::on_heap;

use crate::client::handshake::{run_scram, ScramRequest};
use crate::client::session::client::Client;
use crate::client::session::entry::native::KeyLoginInputs;
use crate::client::session::entry::{phase_name, session_meta, PHASE_TCP};
use crate::client::session::options::{
    deadline_from_now, effective_timeout, BrowserWsOptions, ConnectOptions, KeyConnectOptions,
    DEFAULT_HANDSHAKE_TIMEOUT,
};
use crate::client::transport::{
    dial_tcp_plain, dial_ws_browser, dial_ws_native, Dialed, LifecycleHooks, WssTrust,
};
use crate::error::ClientError;

/// Run a login or reconnect under its `handshake_timeout` option.
pub(in crate::client) async fn bound_handshake<T>(
    handshake_timeout: Option<Duration>,
    phase: &AtomicU8,
    fut: impl Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    let limit = effective_timeout(handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
    match deadline_from_now(limit)? {
        None => fut.await,
        Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
            ClientError::HandshakeTimeout(
                limit.unwrap_or_default(),
                Arc::from(phase_name(phase.load(Ordering::Relaxed))),
            )
        })?,
    }
}

impl Client {
    /// Run the full TCP→TLS→WebSocket upgrade→SCRAM handshake against a native
    /// WebSocket listener (`kind: ws`, `profile: tls_exporter`, path
    /// `/shamir/v1`) and return a ready client. Same options and trust model
    /// as [`Client::connect`]; `handshake_timeout` bounds the whole sequence
    /// including the upgrade.
    pub async fn connect_ws(opts: ConnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let handshake_timeout = opts.handshake_timeout;
        let fut = on_heap(|| Self::handshake_ws(opts, username, phase.clone()));
        bound_handshake(handshake_timeout, &phase, fut).await
    }

    async fn handshake_ws(
        opts: ConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| {
            dial_ws_native(
                opts.addr,
                &opts.server_name,
                opts.connect_timeout,
                Some(phase.as_ref()),
            )
        })
        .await?;
        on_heap(|| Self::scram_and_assemble(dialed, opts, username, phase.as_ref(), None)).await
    }

    /// Open a session over plain TCP (`kind: tcp`, `profile: plain`, binding
    /// mode 0x00). The server accepts plain TCP on loopback only, so a
    /// non-loopback `opts.addr` is refused here, before any socket is
    /// opened. `opts.server_name` is ignored.
    pub async fn connect_plain(opts: ConnectOptions) -> Result<Self, ClientError> {
        if !opts.addr.ip().to_canonical().is_loopback() {
            return Err(ClientError::handshake("plain TCP is loopback-only"));
        }
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let handshake_timeout = opts.handshake_timeout;
        let fut = on_heap(|| Self::handshake_plain(opts, username, phase.clone()));
        bound_handshake(handshake_timeout, &phase, fut).await
    }

    async fn handshake_plain(
        opts: ConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| dial_tcp_plain(opts.addr, opts.connect_timeout)).await?;
        on_heap(|| Self::scram_and_assemble(dialed, opts, username, phase.as_ref(), None)).await
    }

    pub(super) async fn scram_and_assemble<R>(
        mut dialed: Dialed<R>,
        opts: ConnectOptions,
        username: NormalizedUsername,
        phase: &AtomicU8,
        origin: Option<&str>,
    ) -> Result<Self, ClientError>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let account = username.as_str().to_owned();
        let outcome = on_heap(|| {
            run_scram(
                &mut dialed.read,
                &mut dialed.write,
                ScramRequest {
                    username,
                    binding: dialed.binding,
                    trusted_pin: opts.trusted_pin,
                    protocol_version: ProtocolVersion(2),
                    accept_new_host: opts.accept_new_host,
                    password: &opts.password,
                    origin,
                    phase: Some(phase),
                },
            )
        })
        .await?;

        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            session_meta(
                outcome,
                dialed.binding,
                account,
                opts.request_timeout,
                origin.map(str::to_owned),
            ),
            LifecycleHooks::default(),
        ))
    }

    /// Run the full TCP→TLS→WebSocket upgrade→key-login handshake against a
    /// native WebSocket listener. Same transport and trust model as
    /// [`Client::connect_ws`]; the credential is an enrolled signing key
    /// instead of a password.
    pub async fn connect_key_ws(opts: KeyConnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let handshake_timeout = opts.handshake_timeout;
        let canonical_authority = opts.authority_to_sign();
        let fut = async {
            let dialed = on_heap(|| {
                dial_ws_native(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            on_heap(|| {
                Self::key_and_assemble(
                    dialed,
                    KeyLoginInputs {
                        username,
                        kid: opts.kid,
                        credential: opts.credential,
                        trusted_pin: opts.trusted_pin,
                        canonical_authority,
                        origin: opts.origin,
                        request_timeout: opts.request_timeout,
                    },
                    Some(phase.as_ref()),
                )
            })
            .await
        };
        bound_handshake(handshake_timeout, &phase, fut).await
    }

    /// Key login over the browser-profile WebSocket listener: the transport
    /// and trust of [`Client::connect_ws_browser`], the credential of
    /// [`Client::connect_key`]. `opts.origin` is sent as the `Origin` header
    /// and bound into the challenge the key signs; without an allowed one the
    /// listener refuses the upgrade.
    pub async fn connect_key_ws_browser(
        opts: KeyConnectOptions,
        trust: WssTrust,
    ) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let handshake_timeout = opts.handshake_timeout;
        let canonical_authority = opts.authority_to_sign();
        let fut = async {
            let origin = opts.origin.unwrap_or_default();
            let dialed = on_heap(|| {
                dial_ws_browser(
                    opts.addr,
                    &opts.server_name,
                    &origin,
                    &trust,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            on_heap(|| {
                Self::key_and_assemble(
                    dialed,
                    KeyLoginInputs {
                        username,
                        kid: opts.kid,
                        credential: opts.credential,
                        trusted_pin: opts.trusted_pin,
                        canonical_authority,
                        origin: Some(origin),
                        request_timeout: opts.request_timeout,
                    },
                    Some(phase.as_ref()),
                )
            })
            .await
        };
        bound_handshake(handshake_timeout, &phase, fut).await
    }

    /// Run the full TCP→TLS→WebSocket upgrade→SCRAM handshake against a
    /// browser-profile WebSocket listener (`kind: ws`, `profile:
    /// tls_no_export`, path `/shamir/v1/browser`, binding mode 0x02) and
    /// return a ready client. Useful behind a TLS-terminating proxy that
    /// breaks the TLS exporter: the TLS server is authenticated by the
    /// ordinary certificate check against `opts.trust`, and the Ed25519
    /// identity TOFU-pin dance is unchanged. `handshake_timeout` bounds the
    /// whole sequence including the upgrade.
    pub async fn connect_ws_browser(opts: BrowserWsOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.inner.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let handshake_timeout = opts.inner.handshake_timeout;
        let fut = on_heap(|| Self::handshake_ws_browser(opts, username, phase.clone()));
        bound_handshake(handshake_timeout, &phase, fut).await
    }

    async fn handshake_ws_browser(
        opts: BrowserWsOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let BrowserWsOptions {
            inner,
            origin,
            trust,
        } = opts;
        let dialed = on_heap(|| {
            dial_ws_browser(
                inner.addr,
                &inner.server_name,
                &origin,
                &trust,
                inner.connect_timeout,
                Some(phase.as_ref()),
            )
        })
        .await?;
        on_heap(|| {
            Self::scram_and_assemble(
                dialed,
                inner,
                username,
                phase.as_ref(),
                Some(origin.as_str()),
            )
        })
        .await
    }
}
