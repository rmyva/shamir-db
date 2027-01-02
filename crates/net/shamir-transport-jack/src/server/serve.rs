//! Listener construction, accept loop and shutdown.

use std::future::Future;
#[cfg(feature = "testsupport")]
use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::time::Duration;

use mcp_jack::encryption::{Encryption, SessionLimits};
use mcp_jack::server::http::HandlerBuilder;
use mcp_jack::server::state::StateStore;
use mcp_jack::server::verify::VerifierBuilder;
use mcp_jack::user_key::ServerSigningKey;
#[cfg(feature = "testsupport")]
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::connection::serve_connection;
use super::outcome::OutcomeGuard;
use super::request::RequestHandler;
use super::sdk_adapters::{
    earliest_signing_time, unix_seconds, KeyState, SdkNonceAdapter, WhoamiOnly, WINDOW_SECONDS,
};
use crate::admission::{AddressAdmission, AddressRefusal};
use crate::config::{JackEncryption, JackServerConfig, JackServerEvent};
use crate::dispatch::{JackDispatcher, JackKeyStore, JackServeDeps};
use crate::nonce::BoundedNonceAdmission;

/// Listener construction or runtime failure.
#[derive(Debug, thiserror::Error)]
pub enum JackServeError {
    /// SDK verifier construction failed.
    #[error("mcp-jack verifier configuration failed")]
    Verifier,
    /// Socket bind address conflicts with configured listener security settings.
    #[error("mcp-jack listener address differs from configuration")]
    AddressMismatch,
    /// Socket error.
    #[error("mcp-jack listener: {0}")]
    Io(#[from] std::io::Error),
}

/// Serves one request per HTTP/1.1 connection until shutdown, then drains active calls.
/// cancel-safe: NO — dropping the future ends requests in progress without a drain. Cancel
/// `shutdown` and await the future instead.
pub async fn serve(
    listener: TcpListener,
    config: Arc<JackServerConfig>,
    deps: JackServeDeps,
    response_key_seed: [u8; 32],
    shutdown: CancellationToken,
) -> Result<(), JackServeError> {
    let start = unix_seconds();
    serve_from(listener, config, deps, response_key_seed, shutdown, start).await
}

/// Builds the request path of a listener that started at `start` (Unix seconds).
pub(crate) fn request_handler(
    config: &JackServerConfig,
    keys: Arc<dyn JackKeyStore>,
    dispatcher: Arc<dyn JackDispatcher>,
    response_key_seed: &[u8; 32],
    start: i64,
) -> Result<RequestHandler, JackServeError> {
    let limits = *config.limits();
    let bounded = BoundedNonceAdmission::new(limits.max_nonces_total, limits.max_nonces_per_key)
        .ok_or(JackServeError::Verifier)?;
    // The verifier keeps its own running clock; the start only bounds the signing time.
    let keys = Arc::new(KeyState { keys });
    let registry: Arc<dyn StateStore> = Arc::clone(&keys) as Arc<dyn StateStore>;
    let verifier = VerifierBuilder::new(config.audience(), registry)
        .window_seconds(WINDOW_SECONDS)
        .nonces(Arc::new(SdkNonceAdapter {
            bounded,
            signed_from: earliest_signing_time(config.encryption(), start),
        }))
        .native_tools(Some(Arc::new(WhoamiOnly)))
        .try_build()
        .map_err(|_| JackServeError::Verifier)?;
    let signing_key =
        ServerSigningKey::from_seed(response_key_seed).map_err(|_| JackServeError::Verifier)?;
    let sessions = SessionLimits::new(
        SessionLimits::default().lifetime_seconds(),
        limits.max_sessions_per_user,
        limits.max_sessions_total,
    )
    .map_err(|_| JackServeError::Verifier)?;
    let layer = HandlerBuilder::new(Arc::new(verifier), signing_key)
        .session_limits(sessions)
        .max_body_bytes(limits.max_body_bytes)
        .max_response_bytes(limits.max_response_bytes)
        .encryption(match config.encryption() {
            JackEncryption::Required => Encryption::Required,
            JackEncryption::Optional => Encryption::Optional,
        })
        .build();
    Ok(RequestHandler::new(
        layer,
        keys,
        dispatcher,
        limits,
        config.audience().to_owned(),
    ))
}

/// TEST-ONLY: the request path of a listener over one byte stream, without a
/// socket. The listener counts as started an hour ago.
/// cancel-safe: NO — as `serve`.
#[cfg(feature = "testsupport")]
#[doc(hidden)]
pub async fn serve_stream<I>(
    stream: I,
    config: &JackServerConfig,
    keys: Arc<dyn JackKeyStore>,
    dispatcher: Arc<dyn JackDispatcher>,
    response_key_seed: [u8; 32],
) -> Result<(), JackServeError>
where
    I: AsyncRead + AsyncWrite + Unpin,
{
    let start = unix_seconds().saturating_sub(3600);
    let handler = request_handler(config, keys, dispatcher, &response_key_seed, start)?;
    let limits = *config.limits();
    let hosts = Arc::new(AddressAdmission::with_limits(
        limits.max_per_address,
        limits.max_requests_per_address,
        limits.buffered_bytes_per_address(),
        limits.per_address_window,
    ));
    // The first connection of a host is within every quota.
    let peer = hosts
        .admit(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .map_err(|_| JackServeError::Verifier)?;
    let outcome = Arc::new(AtomicU8::new(0));
    let _outcome_guard = OutcomeGuard {
        outcome: Arc::clone(&outcome),
        observer: Arc::clone(config.observer()),
    };
    serve_connection(
        stream,
        Arc::new(handler),
        Arc::new(peer),
        CancellationToken::new(),
        outcome,
    )
    .await;
    Ok(())
}

/// [`serve`] with a given start, so that tests need not wait out [`earliest_signing_time`].
/// cancel-safe: NO — as `serve`.
pub(crate) async fn serve_from(
    listener: TcpListener,
    config: Arc<JackServerConfig>,
    deps: JackServeDeps,
    response_key_seed: [u8; 32],
    shutdown: CancellationToken,
    start: i64,
) -> Result<(), JackServeError> {
    let bound = listener.local_addr()?;
    if bound.ip() != config.addr().ip()
        || (config.addr().port() != 0 && bound.port() != config.addr().port())
        || (config.encryption() == JackEncryption::Optional && !bound.ip().is_loopback())
    {
        return Err(JackServeError::AddressMismatch);
    }
    let JackServeDeps {
        keys,
        dispatcher,
        gate,
    } = deps;
    let limits = *config.limits();
    let handler = Arc::new(request_handler(
        &config,
        keys,
        dispatcher,
        &response_key_seed,
        start,
    )?);
    let observer = Arc::clone(config.observer());
    let connection_permits = Arc::new(Semaphore::new(limits.max_connections));
    let address_admission = Arc::new(AddressAdmission::with_limits(
        limits.max_per_address,
        limits.max_requests_per_address,
        limits.buffered_bytes_per_address(),
        limits.per_address_window,
    ));

    let accept_source = listener;
    let accept_operation = accept_listener;
    let on_accept_error = |_: &std::io::Error| observer.on_event(JackServerEvent::IoError);
    let mut accept_future: AcceptFuture<'_> = Box::pin(accept_with_retry(
        &accept_source,
        &accept_operation,
        &shutdown,
        &on_accept_error,
    ));
    let mut tasks = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tasks.join_next(), if !tasks.is_empty() => continue,
            result = &mut accept_future => result,
        };
        let Some((socket, peer)) = accepted else {
            break;
        };
        accept_future = Box::pin(accept_with_retry(
            &accept_source,
            &accept_operation,
            &shutdown,
            &on_accept_error,
        ));
        let Some(gate_token) = gate.admit(peer.ip()) else {
            observer.on_event(JackServerEvent::GateRefused);
            continue;
        };
        // Before the address, so that a refused connection leaves no entry in its map.
        let Ok(connection_permit) = Arc::clone(&connection_permits).try_acquire_owned() else {
            observer.on_event(JackServerEvent::ConnectionLimit);
            continue;
        };
        let address_token = match address_admission.admit(peer.ip()) {
            Ok(token) => Arc::new(token),
            Err(AddressRefusal::Active) => {
                observer.on_event(JackServerEvent::AddressActiveLimit);
                continue;
            }
            Err(AddressRefusal::Rate) => {
                observer.on_event(JackServerEvent::AddressRateLimit);
                continue;
            }
        };
        let handler = Arc::clone(&handler);
        let connection_shutdown = shutdown.clone();
        let outcome = Arc::new(AtomicU8::new(0));
        let outcome_guard = OutcomeGuard {
            outcome: Arc::clone(&outcome),
            observer: Arc::clone(&observer),
        };
        tasks.spawn(async move {
            let _outcome_guard = outcome_guard;
            let _gate_token = gate_token;
            let _connection_permit = connection_permit;
            serve_connection(socket, handler, address_token, connection_shutdown, outcome).await;
        });
    }
    let drain_deadline = tokio::time::Instant::now() + limits.connection_drain_timeout;
    while !tasks.is_empty() {
        if tokio::time::timeout_at(drain_deadline, tasks.join_next())
            .await
            .is_err()
        {
            break;
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    Ok(())
}

type Accepted = (tokio::net::TcpStream, std::net::SocketAddr);
type AcceptFuture<'a> = Pin<Box<dyn Future<Output = Option<Accepted>> + Send + 'a>>;

fn accept_listener(
    listener: &TcpListener,
) -> Pin<Box<dyn Future<Output = std::io::Result<Accepted>> + Send + '_>> {
    Box::pin(listener.accept())
}

/// Retries every accept error, including resource exhaustion, with short capped backoff.
/// cancel-safe: yes (accepted results are returned intact; retry starts only after an error).
pub(crate) async fn accept_with_retry<S, F, T>(
    source: &S,
    accept: &F,
    shutdown: &CancellationToken,
    on_error: &(dyn Fn(&std::io::Error) + Send + Sync),
) -> Option<T>
where
    F: for<'a> Fn(&'a S) -> Pin<Box<dyn Future<Output = std::io::Result<T>> + Send + 'a>>
        + Send
        + Sync,
{
    let mut failures = 0u32;
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return None,
            result = accept(source) => match result {
                Ok(value) => return Some(value),
                Err(error) => {
                    on_error(&error);
                    if shutdown.is_cancelled() {
                        return None;
                    }
                    failures = failures.saturating_add(1);
                    let millis = u64::from(failures.min(5)) * 10;
                    tokio::select! {
                        _ = shutdown.cancelled() => return None,
                        _ = tokio::time::sleep(Duration::from_millis(millis)) => {}
                    }
                }
            }
        }
    }
}
