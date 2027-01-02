//! Listener bring-up for [`ServerLauncher::launch`](super::ServerLauncher):
//! TLS material, the per-kind bind + accept-loop spawn and the shared
//! per-connection context construction.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::db_handler::ShamirDbHandler;
use crate::observability::ListenerHealth;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::config::ServerSecrets;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::lockout::InMemoryLockoutStore;
use shamir_connect::server::rate_limit::InMemoryRateLimiter;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::SessionStore;

use shamir_transport_ipc::IpcListener;
use shamir_transport_quic::QuicListener;
use shamir_transport_tcp::listener::{
    bind_validated as bind_tcp, ListenerProfile as TcpListenerProfile,
};
use shamir_transport_ws::listener::{bind_validated as bind_ws, WsListenerProfile};
use shamir_transport_ws::server::{BROWSER_WS_PATH, NATIVE_WS_PATH};
use shamir_transport_ws::BrowserOriginPolicy;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::server::server_handle::HttpListenerOutcome;

/// A plain listener task always proves settled; a future typed-outcome
/// listener would report its own outcome instead.
pub(super) fn spawn_settled<F>(fut: F) -> JoinHandle<HttpListenerOutcome>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        fut.await;
        HttpListenerOutcome::settled()
    })
}

/// One warning per accepted-but-limited origin pattern of a listener.
fn warn_risky_origins(addr: SocketAddr, policy: &BrowserOriginPolicy) {
    for (pattern, reason) in policy.warnings() {
        tracing::warn!(%addr, pattern, reason, "browser_origin_allowlist entry");
    }
}

use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::config::{
    listener_kind_name, listener_pair_supported, profile_kind_name, Config, ListenerConfig,
    ListenerKind, ProfileKind,
};
use crate::conn_limiter::ConnLimiter;
use crate::connection::{ConnTasks, ConnectionContext};
use crate::server::boot_error::BootError;
use crate::server::jack::{bind_jack_listener_with_metrics_gate, JackServices};
use crate::server_meta::ServerMetaStore;
use crate::tls::{load_or_generate, subject_alts_from_addrs, LoadedTls};
use crate::user_directory::FjallUserDirectory;

use super::accept_loops::{
    accept_loop_ipc, accept_loop_plain, accept_loop_quic, accept_loop_tcp, accept_loop_ws_browser,
    accept_loop_ws_native, WsAcceptParams,
};
use super::helpers::{browser_origin_policy_from, build_ctx, kdf_from_config, AcceptPath};
use super::http::{spawn_rest_listener, RestTls};

/// Session audience for all listeners (stream frames carry no per-listener
/// audience; the process-wide constant matches the client side).
pub(super) const STREAM_AUDIENCE: &str = "shamir-db";

/// Everything a listener needs to build its per-connection context, borrowed
/// from the launcher's locals.
pub(super) struct ListenerEnv<'a> {
    pub(super) config: &'a Config,
    pub(super) identity: &'a Arc<ServerIdentityState>,
    pub(super) secrets: &'a Arc<ServerSecrets>,
    pub(super) kdf: KdfParams,
    pub(super) session_store: &'a Arc<SessionStore>,
    pub(super) family_store: &'a Arc<shamir_connect::server::family::store::SessionFamilyStore>,
    pub(super) rest_nonces: &'a Arc<shamir_connect::server::rest_nonce::store::RestNonceStore>,
    pub(super) user_dir: &'a Arc<FjallUserDirectory>,
    pub(super) lockout: &'a Arc<InMemoryLockoutStore>,
    pub(super) rate_limit: &'a Arc<InMemoryRateLimiter>,
    pub(super) argon2_sem: &'a Arc<Argon2Semaphore>,
    pub(super) audit_writer: &'a Arc<AuditChainWriter>,
    pub(super) handler: &'a Arc<dyn RequestHandler>,
    pub(super) meta: &'a Arc<ServerMetaStore>,
    pub(super) handler_concrete: &'a Arc<ShamirDbHandler>,
    /// The process-wide in-flight response-byte budget (RI-15) — the SAME
    /// instance the handler clones; every stream listener shares it.
    pub(super) response_budget: &'a crate::byte_budget::ByteBudget,
    /// JACK does not serve until the launcher's metrics recorder and its zero
    /// series are ready. Cloned by `spawn_listeners` into the JACK task.
    pub(super) jack_metrics_ready: watch::Receiver<bool>,
    pub(super) conn_tasks: &'a ConnTasks,
}

/// Listener results (in listener order) and their shared connection limiter.
pub(super) struct SpawnedListeners {
    pub(super) conn_limiter: ConnLimiter,
    /// Listeners that are down, for `/readyz`.
    pub(super) listener_health: Arc<ListenerHealth>,
    pub(super) bound_addrs: Vec<Option<SocketAddr>>,
    pub(super) bound_ipc_paths: Vec<Option<String>>,
    /// Address of the REST listener, when one is enabled.
    pub(super) rest_addr: Option<SocketAddr>,
    /// Address of the mcp-jack listener, when it is enabled.
    pub(super) jack_addr: Option<SocketAddr>,
    pub(super) listener_tasks: Vec<JoinHandle<HttpListenerOutcome>>,
}

impl ListenerEnv<'_> {
    /// What the mcp-jack listener shares with the others.
    fn jack_services(&self) -> JackServices {
        JackServices {
            handler: Arc::clone(self.handler_concrete),
            user_dir: Arc::clone(self.user_dir),
            families: Arc::clone(self.family_store),
            sessions: Arc::clone(self.session_store),
            audit: Arc::clone(self.audit_writer),
            tasks: self.conn_tasks.clone(),
            #[cfg(test)]
            seams: Default::default(),
        }
    }

    /// Per-connection context for one listener bound at `bound` (`None` for
    /// local IPC).
    fn context(
        &self,
        binding_mode: BindingMode,
        transport_kind: TransportKind,
        l: &ListenerConfig,
        bound: Option<SocketAddr>,
    ) -> Arc<ConnectionContext> {
        // Connection-level security knobs from config (slow-loris timeout, etc.)
        let auth_init_timeout =
            Duration::from_millis(self.config.security.connection.auth_init_timeout_ms);
        let canonical_authorities = l.key_login_authorities(bound);
        if canonical_authorities.is_empty() {
            tracing::warn!(
                addr = %l.addr,
                "key login is refused on this listener: set its `authority` to the \
                 host:port clients dial"
            );
        }
        let session = crate::connection::SessionSettings {
            family_store: Arc::clone(self.family_store),
            audience: STREAM_AUDIENCE.to_owned(),
            canonical_authorities,
            // The browser accept loop sets the origin of each connection.
            origin: None,
            listener_profile: shamir_connect::frames::session::listener_profile_name(
                transport_kind,
            )
            .to_owned(),
        };
        build_ctx(
            self.identity,
            self.secrets,
            self.kdf,
            self.session_store,
            self.user_dir,
            self.lockout.clone(),
            self.rate_limit.clone(),
            self.argon2_sem,
            self.audit_writer,
            session,
            self.handler,
            binding_mode,
            transport_kind,
            l.kdf_override.as_ref().map(kdf_from_config),
            auth_init_timeout,
            self.meta,
            self.handler_concrete.db(),
            self.response_budget,
            self.conn_tasks.clone(),
        )
    }
}

/// Load the TLS material, bind every configured listener and spawn its
/// accept loop on `shutdown_token`.
pub(super) async fn spawn_listeners(
    env: &ListenerEnv<'_>,
    shutdown_token: &CancellationToken,
) -> Result<SpawnedListeners, (BootError, bool, bool)> {
    let config = env.config;
    // 9. TLS material — load or generate before binding any TCP+TLS
    //    listener so we can fail fast on missing PEMs.
    //
    // A generated cert names `localhost` and every literal IP in the
    // configured listeners. Native Rust/Node clients check the Ed25519 pin
    // in `auth_ok`; every other client also verifies the certificate.
    let parsed_addrs: Vec<SocketAddr> = config
        .listeners
        .iter()
        .filter_map(|l| l.addr.parse::<SocketAddr>().ok())
        .collect();
    let LoadedTls {
        server_config: tls_server,
        generated,
        leaf_certificate,
    } = load_or_generate(
        &config.tls.cert_path,
        &config.tls.key_path,
        subject_alts_from_addrs(&parsed_addrs),
    )
    .map_err(|error| (BootError::Tls(error), true, true))?;
    if generated {
        tracing::warn!(
            cert_path = ?config.tls.cert_path,
            "tls: self-signed cert generated — native Rust/Node clients pin \
             the Ed25519 identity; browsers, the browser profile and the \
             TypeScript client also verify this certificate",
        );
    }
    let tls_base = Arc::clone(&tls_server);
    let tls_acceptor = TlsAcceptor::from(tls_server);

    // 10. Spawn accept loops. They share the root `shutdown_token`
    //     created at the top of `launch()` — `shutdown()` cancels it
    //     once and every accept loop observes the cancel on its next
    //     `select!` poll.
    let mut bound_addrs: Vec<Option<SocketAddr>> = Vec::with_capacity(config.listeners.len());
    // Companion to `bound_addrs`, same length/order — `kind: unix`
    // listeners have no `SocketAddr` to report (see the early-return
    // branch below), so they get `None` in `bound_addrs` and `Some(path)`
    // here instead. Every other listener kind pushes `None` here.
    let mut bound_ipc_paths: Vec<Option<String>> = Vec::with_capacity(config.listeners.len());
    let mut listener_tasks: Vec<JoinHandle<HttpListenerOutcome>> = Vec::new();

    // Global cap on simultaneously-active connections — shared across
    // every listener.
    let listener_health = Arc::new(ListenerHealth::default());
    let conn_limiter = ConnLimiter::new(config.security.connection.max_active_connections);
    // Per-source-IP cap — bounds a single attacker host to a small
    // fraction of the global cap (audit §2a / top-5 #4). `0` = off.
    let per_ip_limiter =
        conn_limiter.per_ip(config.security.connection.max_active_connections_per_ip);
    let mut rest_addr: Option<SocketAddr> = None;
    let mut jack_addr: Option<SocketAddr> = None;
    let result = async {
        // Before the stream listeners: a control connection must find the
        // REST side already attached.
        if let Some(rest) = config.security.rest_listener.as_ref().filter(|r| r.enabled) {
            let tls = RestTls {
                config: Arc::clone(&tls_base),
                certificate: &leaf_certificate,
            };
            let limits = (conn_limiter.clone(), per_ip_limiter.clone());
            let (addr, task) =
                spawn_rest_listener(env, rest, tls, limits, shutdown_token.clone()).await?;
            rest_addr = Some(addr);
            listener_tasks.push(task);
        }
        if config.security.jack_listener.enabled {
            let (addr, task) = bind_jack_listener_with_metrics_gate(
                config,
                env.jack_services(),
                env.meta,
                (conn_limiter.clone(), per_ip_limiter.clone()),
                Arc::clone(&listener_health),
                shutdown_token.clone(),
                Some(env.jack_metrics_ready.clone()),
            )
            .await?;
            jack_addr = Some(addr);
            listener_tasks.push(task);
        }
        for l in &config.listeners {
            if !l
                .profile
                .is_some_and(|profile| listener_pair_supported(l.kind, profile))
            {
                return Err(BootError::Bind(format!(
                    "unsupported listener pair: kind={}, profile={}",
                    listener_kind_name(l.kind),
                    l.profile.map_or("unset", profile_kind_name)
                )));
            }
            // Local IPC (`kind: unix`) addresses a filesystem path / pipe
            // name, not a `SocketAddr` — handled entirely on its own path,
            // separate from the TCP/WS SocketAddr-based dispatch below
            // (`Config::validate` already rejected any other `l.kind` +
            // `l.addr` combination that wouldn't make sense here).
            if l.kind == ListenerKind::Unix {
                let listener = IpcListener::bind(&l.addr)
                    .await
                    .map_err(|e| BootError::Bind(format!("unix {}: {e}", l.addr)))?;
                tracing::info!(path = %l.addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                let ctx = env.context(BindingMode::None, TransportKind::Unix, l, None);
                let token = shutdown_token.clone();
                let limiter = conn_limiter.clone();
                let per_ip = per_ip_limiter.clone();
                listener_tasks.push(spawn_settled(accept_loop_ipc(
                    listener, ctx, token, limiter, per_ip,
                )));
                bound_addrs.push(None);
                bound_ipc_paths.push(Some(l.addr.clone()));
                continue;
            }
            bound_ipc_paths.push(None);

            let addr: SocketAddr = match l.addr.parse() {
                Ok(a) => a,
                Err(e) => {
                    return Err(BootError::Bind(format!(
                        "addr {} is not a SocketAddr: {e}",
                        l.addr
                    )));
                }
            };

            // Resolve listener transport dispatch.
            let (transport_kind, binding_mode, accept_path) = match (l.kind, l.profile) {
                (ListenerKind::Tcp, Some(ProfileKind::TlsExporter)) => (
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    AcceptPath::TcpTlsExporter,
                ),
                (ListenerKind::Quic, Some(ProfileKind::TlsExporter)) => (
                    TransportKind::Quic,
                    BindingMode::TlsExporter,
                    AcceptPath::QuicTlsExporter,
                ),
                (ListenerKind::Quic, Some(ProfileKind::TlsNoExport)) => {
                    let policy = browser_origin_policy_from(&l.browser_origin_allowlist)?;
                    warn_risky_origins(addr, &policy);
                    (
                        TransportKind::Quic,
                        BindingMode::TlsNoExport,
                        AcceptPath::WebTransport(policy),
                    )
                }
                (ListenerKind::Tcp, Some(ProfileKind::Plain)) => {
                    (TransportKind::Tcp, BindingMode::None, AcceptPath::TcpPlain)
                }
                (ListenerKind::Ws, Some(ProfileKind::TlsExporter)) => (
                    TransportKind::WebSocket,
                    BindingMode::TlsExporter,
                    AcceptPath::WsNative,
                ),
                (ListenerKind::Ws, Some(ProfileKind::TlsNoExport)) => {
                    let policy = browser_origin_policy_from(&l.browser_origin_allowlist)?;
                    warn_risky_origins(addr, &policy);
                    (
                        TransportKind::WebSocket,
                        BindingMode::TlsNoExport,
                        AcceptPath::WsBrowser(policy),
                    )
                }
                (kind, profile) => {
                    return Err(BootError::Bind(format!(
                        "unsupported listener pair: kind={}, profile={}",
                        listener_kind_name(kind),
                        profile.map_or("unset", profile_kind_name)
                    )));
                }
            };

            let local_addr = match accept_path {
                AcceptPath::TcpTlsExporter => {
                    let listener = bind_tcp(addr, TcpListenerProfile::TlsExporter)
                        .await
                        .map_err(|e| BootError::Bind(format!("tcp {addr}: {e}")))?;
                    let local_addr = listener
                        .local_addr()
                        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
                    tracing::info!(local_addr = %local_addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                    let ctx = env.context(binding_mode, transport_kind, l, Some(local_addr));
                    let acceptor = tls_acceptor.clone();
                    let token = shutdown_token.clone();
                    let limiter = conn_limiter.clone();
                    let per_ip = per_ip_limiter.clone();
                    listener_tasks.push(spawn_settled(accept_loop_tcp(
                        listener, acceptor, ctx, token, limiter, per_ip,
                    )));
                    local_addr
                }
                AcceptPath::QuicTlsExporter => {
                    let listener = QuicListener::bind(addr, &tls_base)
                        .map_err(|e| BootError::Bind(format!("quic {addr}: {e}")))?;
                    let local_addr = listener
                        .local_addr()
                        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
                    tracing::info!(local_addr = %local_addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                    let ctx = env.context(binding_mode, transport_kind, l, Some(local_addr));
                    let token = shutdown_token.clone();
                    let limiter = conn_limiter.clone();
                    let per_ip = per_ip_limiter.clone();
                    listener_tasks.push(spawn_settled(accept_loop_quic(
                        listener,
                        ctx,
                        token,
                        limiter,
                        per_ip,
                        None,
                        listener_health.clone(),
                    )));
                    local_addr
                }
                AcceptPath::WebTransport(policy) => {
                    let listener = QuicListener::bind_webtransport(addr, &tls_base)
                        .map_err(|e| BootError::Bind(format!("quic {addr}: {e}")))?;
                    let local_addr = listener
                        .local_addr()
                        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
                    tracing::info!(local_addr = %local_addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                    let ctx = env.context(binding_mode, transport_kind, l, Some(local_addr));
                    let token = shutdown_token.clone();
                    let limiter = conn_limiter.clone();
                    let per_ip = per_ip_limiter.clone();
                    listener_tasks.push(spawn_settled(accept_loop_quic(
                        listener,
                        ctx,
                        token,
                        limiter,
                        per_ip,
                        Some(Arc::new(policy)),
                        listener_health.clone(),
                    )));
                    local_addr
                }
                AcceptPath::TcpPlain => {
                    let listener = bind_tcp(addr, TcpListenerProfile::Plain)
                        .await
                        .map_err(|e| BootError::Bind(format!("tcp {addr}: {e}")))?;
                    let local_addr = listener
                        .local_addr()
                        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
                    tracing::info!(local_addr = %local_addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                    let ctx = env.context(binding_mode, transport_kind, l, Some(local_addr));
                    let token = shutdown_token.clone();
                    let limiter = conn_limiter.clone();
                    let per_ip = per_ip_limiter.clone();
                    listener_tasks.push(spawn_settled(accept_loop_plain(
                        listener, ctx, token, limiter, per_ip,
                    )));
                    local_addr
                }
                AcceptPath::WsNative => {
                    let listener = bind_ws(addr, WsListenerProfile::Wss)
                        .await
                        .map_err(|e| BootError::Bind(format!("ws {addr}: {e}")))?;
                    let local_addr = listener
                        .local_addr()
                        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
                    tracing::info!(local_addr = %local_addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                    let ctx = env.context(binding_mode, transport_kind, l, Some(local_addr));
                    let acceptor = tls_acceptor.clone();
                    let token = shutdown_token.clone();
                    let limiter = conn_limiter.clone();
                    let per_ip = per_ip_limiter.clone();
                    let path = l.path.clone().unwrap_or_else(|| NATIVE_WS_PATH.to_string());
                    let policy = Arc::new(
                        BrowserOriginPolicy::try_allow(l.browser_origin_allowlist.iter().cloned())
                            .map_err(BootError::Bind)?,
                    );
                    warn_risky_origins(addr, &policy);
                    listener_tasks.push(spawn_settled(accept_loop_ws_native(
                        listener,
                        acceptor,
                        ctx,
                        token,
                        limiter,
                        per_ip,
                        WsAcceptParams { path, policy },
                    )));
                    local_addr
                }
                AcceptPath::WsBrowser(policy) => {
                    let listener = bind_ws(addr, WsListenerProfile::WssBrowser)
                        .await
                        .map_err(|e| BootError::Bind(format!("ws {addr}: {e}")))?;
                    let local_addr = listener
                        .local_addr()
                        .map_err(|e| BootError::Bind(format!("local_addr: {e}")))?;
                    tracing::info!(local_addr = %local_addr, kind = ?l.kind, profile = ?l.profile, "listener bound");
                    let ctx = env.context(binding_mode, transport_kind, l, Some(local_addr));
                    let acceptor = tls_acceptor.clone();
                    let token = shutdown_token.clone();
                    let limiter = conn_limiter.clone();
                    let per_ip = per_ip_limiter.clone();
                    let path = l
                        .path
                        .clone()
                        .unwrap_or_else(|| BROWSER_WS_PATH.to_string());
                    listener_tasks.push(spawn_settled(accept_loop_ws_browser(
                        listener,
                        acceptor,
                        ctx,
                        token,
                        limiter,
                        per_ip,
                        WsAcceptParams {
                            path,
                            policy: Arc::new(policy),
                        },
                    )));
                    local_addr
                }
            };
            bound_addrs.push(Some(local_addr));
        }

        Ok::<(), BootError>(())
    }
    .await;

    match result {
        Err(error) => {
            // The accept loops stop only on this token: without the cancel the
            // drain below waits out its whole bound for every spawned listener.
            shutdown_token.cancel();
            let (connections_settled, listeners_settled) =
                drain_listener_producers(listener_tasks, env.conn_tasks).await;
            Err((error, connections_settled, listeners_settled))
        }
        Ok(()) => Ok(SpawnedListeners {
            conn_limiter,
            listener_health,
            bound_addrs,
            bound_ipc_paths,
            rest_addr,
            jack_addr,
            listener_tasks,
        }),
    }
}

/// Stop listener and accepted-connection producers during either launch rollback.
pub(super) async fn drain_listener_producers(
    listener_tasks: Vec<JoinHandle<HttpListenerOutcome>>,
    conn_tasks: &ConnTasks,
) -> (bool, bool) {
    let listeners_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut listeners_settled = true;
    for mut task in listener_tasks {
        let abort = task.abort_handle();
        match tokio::time::timeout_at(listeners_deadline, &mut task).await {
            Ok(Ok(outcome)) => {
                listeners_settled &=
                    outcome.login_workers_settled && outcome.audit_consumer_settled;
            }
            Ok(Err(join_error)) => {
                tracing::error!(%join_error, "listener task failed during launch rollback");
                listeners_settled = false;
            }
            Err(_) => {
                tracing::error!("HTTP listener drain exceeded during launch rollback; aborting");
                abort.abort();
                let abort_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                if !matches!(
                    tokio::time::timeout_at(abort_deadline, &mut task).await,
                    Ok(Ok(_))
                ) {
                    tracing::error!("listener task did not stop after launch rollback abort");
                    listeners_settled = false;
                }
            }
        }
    }
    let connections_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let connections_settled =
        if tokio::time::timeout_at(connections_deadline, conn_tasks.wait_idle())
            .await
            .is_ok()
        {
            true
        } else {
            conn_tasks.abort_all();
            let abort_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            tokio::time::timeout_at(abort_deadline, conn_tasks.wait_idle())
                .await
                .is_ok()
        };
    if !connections_settled {
        tracing::error!("connection tasks did not quiesce after launch rollback abort");
    }
    (connections_settled, listeners_settled)
}
