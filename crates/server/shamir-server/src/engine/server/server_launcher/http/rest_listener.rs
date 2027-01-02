//! Bring-up of the optional HTTPS REST listener, and the connection gate it
//! shares with the stream listeners.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use shamir_connect::common::crypto::sha256;
use shamir_connect::server::rest_nonce::layout::MAX_OUTSTANDING_REST_NONCES;
use shamir_connect::server::rest_nonce::store::RestNonceStore;
use shamir_transport_http::{RestConnectionGate, RestHeld, RestServerConfig};
use tokio::task::JoinHandle;
use tokio_rustls::rustls::ServerConfig;
use tokio_util::sync::CancellationToken;

use super::{RestControl, RestDispatcherImpl, RestSessionVerifierImpl};
use crate::config::{Config, RestListenerConfig};
use crate::conn_limiter::{ConnLimiter, PerIpLimiter};
use crate::server::boot_error::BootError;
use crate::server::server_handle::HttpListenerOutcome;
use crate::server::server_launcher::listeners::{spawn_settled, ListenerEnv};

/// The nonce store of the server's REST sessions.
pub(in crate::engine::server::server_launcher) fn rest_nonce_store(
    config: &Config,
) -> RestNonceStore {
    let ttl_ms = config
        .security
        .rest_listener
        .as_ref()
        .map_or(u64::MAX, |rest| u64::from(rest.nonce_ttl_ms));
    // The store clamps both limits to the protocol caps.
    RestNonceStore::with_limits(
        MAX_OUTSTANDING_REST_NONCES,
        ttl_ms.saturating_mul(1_000_000),
    )
}

/// The global and per-IP connection caps of every listener.
struct SharedLimits {
    global: ConnLimiter,
    per_ip: PerIpLimiter,
}

impl RestConnectionGate for SharedLimits {
    fn admit(&self, peer: IpAddr) -> Option<RestHeld> {
        let global = self.global.try_acquire_unauthenticated()?;
        let per_ip = self.per_ip.try_acquire(peer)?;
        Some(Box::new((global, per_ip)))
    }
}

/// TLS material of the REST listener.
pub(in crate::engine::server::server_launcher) struct RestTls<'a> {
    pub(in crate::engine::server::server_launcher) config: Arc<ServerConfig>,
    /// DER of the served certificate, which clients pin.
    pub(in crate::engine::server::server_launcher) certificate: &'a [u8],
}

/// Bind the REST listener, attach its control side to the handler and spawn
/// its accept loop on `shutdown`.
pub(in crate::engine::server::server_launcher) async fn spawn_rest_listener(
    env: &ListenerEnv<'_>,
    rest: &RestListenerConfig,
    tls: RestTls<'_>,
    (global, per_ip): (ConnLimiter, PerIpLimiter),
    shutdown: CancellationToken,
) -> Result<(SocketAddr, JoinHandle<HttpListenerOutcome>), BootError> {
    let addr: SocketAddr = rest.addr.parse().map_err(|e| {
        BootError::Bind(format!(
            "rest_listener.addr {} is not a SocketAddr: {e}",
            rest.addr
        ))
    })?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| BootError::Bind(format!("rest {addr}: {e}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
    // Port 0: what was bound counts, not what was configured.
    let authority = match rest.authority.strip_suffix(":0") {
        Some(host) => format!("{host}:{}", local_addr.port()),
        None => rest.authority.clone(),
    };
    let config = RestServerConfig::new(authority)
        .map_err(|_| BootError::Bind("rest_listener.authority is not canonical".to_string()))?;
    let (rest_query_version_min, rest_query_version_max) =
        shamir_sync::version::query_version_range();
    env.handler_concrete.bind_rest_control(RestControl::new(
        Arc::clone(env.family_store),
        Arc::clone(env.rest_nonces),
        config.authority().to_owned(),
        config.audience().to_owned(),
        sha256(tls.certificate),
        rest_query_version_min,
        rest_query_version_max,
    ));
    let verifier = Arc::new(RestSessionVerifierImpl::new(
        Arc::clone(env.family_store),
        Arc::clone(env.rest_nonces),
        Arc::clone(env.session_store),
        Arc::clone(env.user_dir),
        config.authority().to_owned(),
        config.audience().to_owned(),
    ));
    let dispatcher = Arc::new(RestDispatcherImpl::new(Arc::clone(env.handler)));
    tracing::info!(
        local_addr = %local_addr,
        authority = %config.authority(),
        "REST endpoint ready"
    );
    let gate = Arc::new(SharedLimits { global, per_ip });
    let tls = tls.config;
    let task = spawn_settled(async move {
        if let Err(error) = shamir_transport_http::serve(
            listener,
            tls,
            Arc::new(config),
            verifier,
            dispatcher,
            gate,
            shutdown,
        )
        .await
        {
            tracing::error!(%error, "REST listener terminated");
        }
    });
    Ok((local_addr, task))
}
