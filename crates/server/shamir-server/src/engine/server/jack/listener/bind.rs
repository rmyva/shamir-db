//! Bring-up, run and end of the listener.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::time::ns;
use shamir_server_security::jack_key_id;
use shamir_transport_jack::{serve, JackServeDeps, JackServeError, JackServerConfig};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use zeroize::Zeroizing;

use super::super::identity::{DirectoryKeys, KeySessions};
use super::super::observe::{show_sessions, show_zero_counters, TransportMetrics};
use super::super::reply::MAX_REFUSAL_BYTES;
use super::super::request::{FlowLimits, RequestDispatcher, RequestFlow};
use super::gate::SharedConnectionLimits;
use super::JackServices;
use crate::config::Config;
use crate::conn_limiter::{ConnLimiter, PerIpLimiter};
use crate::observability::ListenerHealth;
use crate::server::boot_error::BootError;
use crate::server::server_handle::HttpListenerOutcome;
use crate::server_meta::ServerMetaStore;

/// How often idle sessions are ended.
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// Bytes the transport adds around a named reply: the JSON-RPC envelope with a
/// request id of at most 128 bytes.
const ENVELOPE_BYTES: usize = 256;

/// Take the key index and the answer key, bind, and serve on `shutdown`. Each
/// failure fails the start of the server.
pub(in crate::engine::server) async fn bind_jack_listener(
    config: &Config,
    services: JackServices,
    meta: &ServerMetaStore,
    (global, per_ip): (ConnLimiter, PerIpLimiter),
    health: Arc<ListenerHealth>,
    shutdown: CancellationToken,
) -> Result<(SocketAddr, JoinHandle<HttpListenerOutcome>), BootError> {
    let settings = &config.security.jack_listener;
    let query_limits = &config.security.query_limits;
    let transport = settings
        .transport(query_limits.max_execution_time_secs)?
        .with_observer(Arc::new(TransportMetrics));
    #[cfg(test)]
    let transport = services.seams.applied_to(transport);
    services
        .user_dir
        .attach_jack_key_index()
        .map_err(|error| BootError::UserDirectory(format!("mcp-jack key index: {error}")))?;
    let answer_seed = meta
        .jack_answer_seed()
        .map_err(|error| BootError::ServerMeta(format!("mcp-jack answer key: {error}")))?;
    let listener = TcpListener::bind(transport.addr())
        .await
        .map_err(|error| BootError::Bind(format!("jack {}: {error}", transport.addr())))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| BootError::Bind(format!("local_addr: {error}")))?;
    // Public: what the callers pin, in the form of the command `jack-public-key`.
    let answer_key = Ed25519Keypair::from_seed(&answer_seed).public_bytes();
    tracing::info!(
        local_addr = %local_addr,
        audience = %settings.audience,
        encryption = ?settings.encryption,
        answer_key = %URL_SAFE_NO_PAD.encode(answer_key),
        answer_key_id = %jack_key_id(&answer_key),
        "mcp-jack listener bound (experimental)"
    );

    let keys = Arc::new(DirectoryKeys::new(Arc::clone(&services.user_dir)));
    let sessions = Arc::new(KeySessions::new(
        services.clone(),
        &settings.audience,
        settings.idle_timeout_secs.saturating_mul(ns::SECOND),
    ));
    let limits = FlowLimits {
        reply_bytes: settings.max_reply_bytes - ENVELOPE_BYTES,
        batch_operations: query_limits.max_queries_per_batch,
    };
    let running = TaskTracker::new();
    let tasks = services.tasks.clone();
    let flow = RequestFlow::new(services, Arc::clone(&keys), Arc::clone(&sessions), limits);
    let deps = JackServeDeps {
        keys,
        dispatcher: Arc::new(RequestDispatcher::new(
            Arc::new(flow),
            running.clone(),
            tasks,
        )),
        gate: Arc::new(SharedConnectionLimits { global, per_ip }),
    };
    let run = Run {
        listener,
        transport: Arc::new(transport),
        deps,
        answer_seed,
        sessions,
        running,
        health,
    };
    let task = tokio::spawn(async move {
        run.until(shutdown).await;
        HttpListenerOutcome::settled()
    });
    Ok((local_addr, task))
}

/// Every refusal fits beside the envelope into the smallest reply limit.
const _: () = assert!(MAX_REFUSAL_BYTES + ENVELOPE_BYTES <= 1024);

struct Run {
    listener: TcpListener,
    transport: Arc<JackServerConfig>,
    deps: JackServeDeps,
    answer_seed: Zeroizing<[u8; 32]>,
    sessions: Arc<KeySessions>,
    running: TaskTracker,
    health: Arc<ListenerHealth>,
}

impl Run {
    /// Serve until `shutdown`. The transport then takes no new request and
    /// waits for the running ones; the sessions end after the last of them, and
    /// their open transactions roll back.
    async fn until(self, shutdown: CancellationToken) {
        let Self {
            listener,
            transport,
            deps,
            answer_seed,
            sessions,
            running,
            health,
        } = self;
        let mut served = Box::pin(serve(listener, transport, deps, *answer_seed, shutdown));
        let mut sweep = tokio::time::interval(SWEEP_INTERVAL);
        sweep.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let ended: Result<(), JackServeError> = loop {
            tokio::select! {
                biased;
                ended = &mut served => break ended,
                _ = sweep.tick() => {
                    // Not once: the recorder is installed after the listeners.
                    show_zero_counters();
                    sessions.sweep();
                }
            }
        };
        if let Err(error) = ended {
            tracing::error!(%error, "mcp-jack listener terminated");
            metrics::counter!("shamir_listener_failures_total", "transport" => "jack").increment(1);
            health.lost();
        }
        // The transport waits for no request any longer, which cuts the last ones.
        running.close();
        running.wait().await;
        sessions.end_all();
        show_sessions(0);
    }
}
