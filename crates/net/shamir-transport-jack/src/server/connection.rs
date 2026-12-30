//! Generic HTTP/1.1 connection driver shared by TCP and duplex streams.

use std::convert::Infallible;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tower::Service;

use super::outcome::mark_outcome;
use crate::config::{JackLimits, JackServerEvent, JackTimeoutPhase};

/// Serves one HTTP/1.1 connection on any async stream.
/// cancel-safe: NO — cancellation drops the connection and any in-flight write.
pub(crate) async fn serve_connection<I, S>(
    stream: I,
    service: S,
    limits: JackLimits,
    shutdown: CancellationToken,
    outcome: Arc<AtomicU8>,
    mut write_deadline_rx: watch::Receiver<Option<tokio::time::Instant>>,
) where
    I: AsyncRead + AsyncWrite + Unpin,
    S: Service<Request<Incoming>, Response = Response<Full<Bytes>>, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(false)
        .timer(TokioTimer::new())
        .max_headers(limits.max_headers)
        .header_read_timeout(limits.head_timeout)
        .max_buf_size(limits.max_head_bytes);
    let connection =
        builder.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
    let connection_timeout = limits
        .head_timeout
        .saturating_add(limits.body_timeout)
        .saturating_add(limits.dispatch_timeout)
        .saturating_add(Duration::from_secs(1))
        .saturating_add(limits.write_timeout);
    let mut deadline = tokio::time::Instant::now() + connection_timeout;
    let mut phase = JackTimeoutPhase::Connection;
    tokio::pin!(connection);
    let mut draining = false;
    let mut watch_open = true;
    loop {
        tokio::select! {
            _ = shutdown.cancelled(), if !draining => {
                connection.as_mut().graceful_shutdown();
                draining = true;
                phase = JackTimeoutPhase::Connection;
                deadline = tokio::time::Instant::now() + limits.connection_drain_timeout;
            },
            changed = write_deadline_rx.changed(), if !draining && watch_open => {
                if changed.is_ok() {
                    if let Some(write_deadline) = *write_deadline_rx.borrow() {
                        deadline = write_deadline;
                        phase = JackTimeoutPhase::Write;
                    }
                } else { watch_open = false; }
            },
            _ = tokio::time::sleep_until(deadline) => {
                mark_outcome(&outcome, if draining { JackServerEvent::Cancellation } else { JackServerEvent::Timeout(phase) });
                return;
            },
            result = &mut connection => {
                let event = match result {
                    Ok(()) => JackServerEvent::Served,
                    Err(error) if error.is_timeout() => JackServerEvent::Timeout(JackTimeoutPhase::Head),
                    Err(error) if error.is_parse_too_large() => JackServerEvent::HeadLimit,
                    Err(error) if error.is_parse() => JackServerEvent::RequestRefused,
                    Err(_) => JackServerEvent::IoError,
                };
                mark_outcome(&outcome, event);
                return;
            },
        }
    }
}

/// Creates the write-deadline channel used by the production connection and duplex tests.
pub(crate) fn write_deadline_channel() -> (
    watch::Sender<Option<tokio::time::Instant>>,
    watch::Receiver<Option<tokio::time::Instant>>,
) {
    watch::channel(None)
}
