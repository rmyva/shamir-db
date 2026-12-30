//! Drives one HTTP/1.1 connection under its deadlines, over any byte stream.

use std::convert::Infallible;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::time::Duration;

use http::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::{sleep_until, Instant};
use tokio_util::sync::CancellationToken;
use tower::service_fn;

use super::outcome::mark_outcome;
use super::request::RequestHandler;
use crate::config::{JackServerEvent, JackTimeoutPhase};

/// Answers one request of `stream` and marks how the connection ended.
/// cancel-safe: NO — cancellation drops the connection and any in-flight write.
pub(crate) async fn serve_connection<I>(
    stream: I,
    handler: Arc<RequestHandler>,
    shutdown: CancellationToken,
    outcome: Arc<AtomicU8>,
) where
    I: AsyncRead + AsyncWrite + Unpin,
{
    let limits = *handler.limits();
    // The write deadline starts when the reply is ready.
    let (replied, mut write_deadline) = watch::channel(None::<Instant>);
    let request_outcome = Arc::clone(&outcome);
    let service = service_fn(move |request: Request<Incoming>| {
        let handler = Arc::clone(&handler);
        let outcome = Arc::clone(&request_outcome);
        let replied = replied.clone();
        async move {
            let response = handler.answer(request, &outcome).await;
            replied.send_replace(Some(Instant::now() + limits.write_timeout));
            Ok::<_, Infallible>(response)
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(false)
        .timer(TokioTimer::new())
        .max_headers(limits.max_headers)
        .header_read_timeout(limits.head_timeout)
        .max_buf_size(limits.max_head_bytes);
    let connection =
        builder.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
    tokio::pin!(connection);

    let connection_timeout = limits
        .head_timeout
        .saturating_add(limits.body_timeout)
        .saturating_add(limits.dispatch_timeout)
        .saturating_add(Duration::from_secs(1))
        .saturating_add(limits.write_timeout);
    let mut deadline = Instant::now() + connection_timeout;
    let mut phase = JackTimeoutPhase::Connection;
    let mut draining = false;
    let event = loop {
        tokio::select! {
            _ = shutdown.cancelled(), if !draining => {
                connection.as_mut().graceful_shutdown();
                draining = true;
                deadline = Instant::now() + limits.connection_drain_timeout;
            }
            Ok(()) = write_deadline.changed(), if !draining => {
                if let Some(end) = *write_deadline.borrow() {
                    deadline = end;
                    phase = JackTimeoutPhase::Write;
                }
            }
            _ = sleep_until(deadline) => {
                break if draining {
                    JackServerEvent::Cancellation
                } else {
                    JackServerEvent::Timeout(phase)
                };
            }
            result = &mut connection => {
                break match result {
                    Ok(()) => JackServerEvent::Served,
                    Err(error) if error.is_timeout() => JackServerEvent::Timeout(JackTimeoutPhase::Head),
                    Err(error) if error.is_parse_too_large() => JackServerEvent::HeadLimit,
                    Err(error) if error.is_parse() => JackServerEvent::RequestRefused,
                    Err(_) => JackServerEvent::IoError,
                };
            }
        }
    };
    mark_outcome(&outcome, event);
}
