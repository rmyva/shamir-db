//! The probe listener runs on a thread of its own, so `/healthz` answers
//! while every worker of the server runtime is busy.

use super::{
    sample_metrics, start_metrics, AppState, ByteBudget, CancelOnDrop, ObservabilityError,
    ObservabilityState, OBS_TASK_JOIN_TIMEOUT,
};
use std::io;
use std::sync::{Arc, OnceLock};

use axum::Router;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Owns collection when no HTTP listener is configured. Drop cancels the poller.
#[must_use]
pub struct MetricsHandle {
    pub(super) shutdown: CancelOnDrop,
    pub(super) task: JoinHandle<()>,
}

impl MetricsHandle {
    pub fn cancel(&self) {
        self.shutdown.0.cancel();
    }
    /// True only when the poller joined cleanly before its deadline.
    pub async fn shutdown(self) -> bool {
        self.cancel();
        matches!(
            tokio::time::timeout(OBS_TASK_JOIN_TIMEOUT, self.task).await,
            Ok(Ok(()))
        )
    }
}

impl ObservabilityState {
    /// The body of `/metrics`, written on the blocking pool; `None` while no
    /// collection runs.
    pub(crate) async fn metrics_exposition(&self) -> Option<String> {
        let render = {
            // Not held while the text is written: it has the database.
            let app = self.metrics.load_full()?.upgrade()?;
            sample_metrics(&app, app.prom.as_ref()?).await?
        };
        tokio::task::spawn_blocking(render).await.ok()
    }

    /// Makes `sources` the running collection, unless another one runs.
    pub(super) fn claim_metrics(&self, sources: &Arc<AppState>) -> bool {
        let current = self.metrics.load_full();
        let running = current.as_ref().and_then(|app| app.upgrade());
        if running.is_some_and(|app| !app.shutdown.is_cancelled()) {
            return false;
        }
        let claim = Some(Arc::new(Arc::downgrade(sources)));
        let found = self.metrics.compare_and_swap(&current, claim);
        found.as_ref().map(Arc::as_ptr) == current.as_ref().map(Arc::as_ptr)
    }
}

/// Registers and collects the metrics without an HTTP listener. It takes the
/// place of the HTTP spawn: a second collection over one state is refused with
/// [`ObservabilityError::MetricsRunning`].
pub fn spawn_metrics_only(
    state: Arc<ObservabilityState>,
    byte_budget: Option<ByteBudget>,
    db: Option<Arc<shamir_db::ShamirDb>>,
) -> Result<MetricsHandle, ObservabilityError> {
    let prom = crate::ops::install_metrics_recorder()
        .map_err(|e| ObservabilityError::RecorderInstall(e.to_string()))?;
    let (_, owner) = start_metrics(state, Some(prom), byte_budget, db)?;
    Ok(owner)
}

/// One per process, never dropped: dropping a runtime inside another panics.
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> io::Result<&'static Runtime> {
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let built = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("shamir-probe")
        .enable_all()
        .build()?;
    // A racing builder loses; its idle runtime is shut down without waiting.
    if let Err(spare) = RUNTIME.set(built) {
        spare.shutdown_background();
    }
    RUNTIME
        .get()
        .ok_or_else(|| io::Error::other("probe runtime is missing"))
}

/// Serve `app` over `listener` until `shutdown` is cancelled.
pub(super) fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: CancellationToken,
) -> io::Result<JoinHandle<()>> {
    // The socket must be driven by the probe runtime's reactor.
    let listener = listener.into_std()?;
    let runtime = runtime()?;
    let listener = {
        let _on_probe = runtime.enter();
        TcpListener::from_std(listener)?
    };
    Ok(runtime.spawn(async move {
        let shutdown_signal = async move {
            shutdown.cancelled().await;
            tracing::debug!(
                "observability listener_task: shutdown signal fired, \
                 waiting for axum::serve's graceful shutdown to drain \
                 open connections"
            );
        };
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal)
            .await
        {
            tracing::warn!(error = %e, "observability server exited with error");
        }
    }))
}
