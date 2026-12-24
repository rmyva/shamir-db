//! The probe listener runs on a thread of its own, so `/healthz` answers
//! while every worker of the server runtime is busy.

use std::io;
use std::sync::OnceLock;

use axum::Router;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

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
