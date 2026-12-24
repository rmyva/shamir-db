//! Liveness answers while the server is still booting.
//!
//! Recovery can take long; a supervisor that gets "connection refused" for
//! that time restarts the server and recovery begins again.

use std::net::{SocketAddr, TcpListener as StdListener};

use axum::http::{header, StatusCode};
use axum::routing::get;
use axum::Router;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// `/healthz` answers 200, `/readyz` and `/metrics` 503, until [`Self::stop`].
pub struct BootProbe {
    bound_addr: SocketAddr,
    task: Option<JoinHandle<()>>,
    /// A second handle to the listening socket, for the server that follows.
    listener: StdListener,
}

impl BootProbe {
    pub async fn spawn(addr: SocketAddr) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?.into_std()?;
        let bound_addr = listener.local_addr()?;
        let kept = listener.try_clone()?;
        let listener = TcpListener::from_std(listener)?;
        // `close`: no connection may outlive the probe and keep saying 503.
        let not_ready = || async {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONNECTION, "close")],
                "not ready\n",
            )
        };
        let app = Router::new()
            .route(
                "/healthz",
                get(|| async { ([(header::CONNECTION, "close")], "ok\n") }),
            )
            .route("/readyz", get(not_ready))
            .route("/metrics", get(not_ready));
        let task = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::warn!(error = %e, "boot probe exited with error");
            }
        });
        Ok(Self {
            bound_addr,
            task: Some(task),
            listener: kept,
        })
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    /// Stops answering and hands over the socket, still listening: a request
    /// made from now on waits for whoever serves it next. Dropping the
    /// returned listener frees the port.
    pub async fn stop(mut self) -> std::io::Result<StdListener> {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        self.listener.try_clone()
    }
}

impl Drop for BootProbe {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
