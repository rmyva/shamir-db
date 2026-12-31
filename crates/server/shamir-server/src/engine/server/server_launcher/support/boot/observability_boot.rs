//! The collection of the metrics: over the HTTP endpoint, or without it when
//! the endpoint is off. Never both, and always one of them.

use std::net::SocketAddr;
use std::sync::Arc;

use shamir_db::ShamirDb;

use crate::byte_budget::ByteBudget;
use crate::config::ObservabilityConfig;
use crate::db_handler::ShamirDbHandler;
use crate::observability::{
    spawn_metrics_only, MetricsHandle, ObservabilityError, ObservabilityHandle, ObservabilityState,
};
use crate::server::boot_error::BootError;

use super::helpers::spawn_observability;

/// R4b-1: install the per-server activity gauge source on THIS server's
/// observability state. The four `shamir_active_*` gauges are appended per
/// scrape from this handler's `activity_counts()` mirrors, never written into
/// the process-global Prometheus recorder — two servers in one process share
/// that recorder, so a concurrent scrape of one must never return the other's
/// counts. The source holds the handler only by `Weak`: the observability state
/// cannot keep the handler alive past shutdown, and after the handler is
/// dropped the gauges render zeros instead of a stale server's mirrors.
pub(super) fn bind_activity_source(state: &ObservabilityState, handler: &Arc<ShamirDbHandler>) {
    let handler = Arc::downgrade(handler);
    state.set_activity_source(Arc::new(move || {
        handler
            .upgrade()
            .map_or_else(Default::default, |handler| handler.activity_counts())
    }));
}

/// Start the collection over `state`, whose sources are bound already: with the
/// HTTP endpoint when it has an address, over the socket of the boot probe if
/// there is one, and by itself otherwise. The second handle is `None` with the
/// endpoint on, and when another library of the process owns the metrics.
pub(super) async fn start_metrics(
    config: &ObservabilityConfig,
    state: &Arc<ObservabilityState>,
    probe_socket: Option<&std::net::TcpListener>,
    byte_budget: &ByteBudget,
    shamir: &Arc<ShamirDb>,
) -> Result<(Option<ObservabilityHandle>, Option<MetricsHandle>), BootError> {
    if config.addr.is_empty() {
        let started = spawn_metrics_only(
            Arc::clone(state),
            Some(byte_budget.clone()),
            Some(Arc::clone(shamir)),
        );
        // The server works without its metrics; the log says so.
        let metrics = started
            .inspect_err(|error| tracing::warn!(%error, "server_metrics is unavailable"))
            .ok();
        return Ok((None, metrics));
    }
    let addr: SocketAddr = config
        .addr
        .parse()
        .map_err(|e| BootError::Bind(format!("observability.addr {} invalid: {e}", config.addr)))?;
    // M-tier audit M5: `allow_public_metrics` comes straight from the parsed
    // config (`ObservabilityConfig::allow_public_metrics`, default `false`). A
    // non-loopback `addr` is rejected up-front unless the operator has
    // explicitly opted in.
    let spawn = |install_recorder| {
        spawn_observability(
            probe_socket,
            addr,
            Arc::clone(state),
            install_recorder,
            Some(byte_budget.clone()),
            Some(Arc::clone(shamir)),
            config.allow_public_metrics,
        )
    };
    let started = match spawn(true).await {
        // A duplicate global recorder must not stop boot (typical in a test
        // process): the endpoint starts without a Prometheus handle.
        Err(ObservabilityError::RecorderInstall(_)) => spawn(false).await,
        started => started,
    };
    let handle = started.map_err(|e| BootError::Bind(format!("observability: {e}")))?;
    Ok((Some(handle), None))
}
