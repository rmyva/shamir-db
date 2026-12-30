//! Drives one HTTP/1.1 connection under its deadlines, over any byte stream.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use http::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::watch;
use tokio::time::{sleep, sleep_until, Instant, Sleep};
use tokio_util::sync::CancellationToken;
use tower::service_fn;

use super::outcome::mark_outcome;
use super::request::{RequestHandler, SIGNING_MARGIN};
use crate::admission::AddressToken;
use crate::config::{JackServerEvent, JackTimeoutPhase};

/// How long and how much of an unread request is discarded behind its answer.
const LINGER_TIME: Duration = Duration::from_secs(1);
const LINGER_BYTES: usize = 64 * 1024;

/// A stream that is closed gently while the peer may still be sending.
///
/// Closing a socket with unread input resets the connection, and the reset can take the answer
/// away before the peer has read it. As long as `unread` is set, the shutdown therefore ends the
/// own side first and then discards input until the peer ends its side or a bound is reached.
struct Lingering<I> {
    stream: I,
    unread: Arc<AtomicBool>,
    ended: bool,
    room: usize,
    deadline: Option<Pin<Box<Sleep>>>,
}

impl<I: AsyncRead + Unpin> AsyncRead for Lingering<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<I: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Lingering<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.ended {
            ready!(Pin::new(&mut this.stream).poll_shutdown(cx))?;
            this.ended = true;
        }
        if !this.unread.load(Ordering::Acquire) {
            return Poll::Ready(Ok(()));
        }
        let deadline = this
            .deadline
            .get_or_insert_with(|| Box::pin(sleep(LINGER_TIME)));
        let mut discarded = [0; 1024];
        while this.room > 0 && deadline.as_mut().poll(cx).is_pending() {
            let end = this.room.min(discarded.len());
            let mut buf = ReadBuf::new(&mut discarded[..end]);
            let read = ready!(Pin::new(&mut this.stream).poll_read(cx, &mut buf));
            if read.is_err() || buf.filled().is_empty() {
                break;
            }
            this.room -= buf.filled().len();
        }
        Poll::Ready(Ok(()))
    }
}

/// Answers one request of `stream`, sent by the host of `peer`, and marks how it ended.
/// cancel-safe: NO — cancellation drops the connection and any in-flight write.
pub(crate) async fn serve_connection<I>(
    stream: I,
    handler: Arc<RequestHandler>,
    peer: Arc<AddressToken>,
    shutdown: CancellationToken,
    outcome: Arc<AtomicU8>,
) where
    I: AsyncRead + AsyncWrite + Unpin,
{
    let limits = *handler.limits();
    let unread = Arc::new(AtomicBool::new(true));
    let stream = Lingering {
        stream,
        unread: Arc::clone(&unread),
        ended: false,
        room: LINGER_BYTES,
        deadline: None,
    };
    // The write deadline starts when the reply is ready.
    let (replied, mut write_deadline) = watch::channel(None::<Instant>);
    let request_outcome = Arc::clone(&outcome);
    let request_unread = Arc::clone(&unread);
    let service = service_fn(move |request: Request<Incoming>| {
        let handler = Arc::clone(&handler);
        let peer = Arc::clone(&peer);
        let outcome = Arc::clone(&request_outcome);
        let unread = Arc::clone(&request_unread);
        let replied = replied.clone();
        async move {
            let response = handler.answer(request, &peer, &unread, &outcome).await;
            replied.send_replace(Some(Instant::now() + limits.write_timeout));
            Ok::<_, Infallible>(response)
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(false)
        // Input is not watched while a request is in progress, so a peer that closes its sending
        // side still gets its reply, and one that goes away does not end a dispatch halfway.
        .half_close(true)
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
        .saturating_add(SIGNING_MARGIN)
        .saturating_add(limits.write_timeout);
    let mut deadline = Instant::now() + connection_timeout;
    let mut phase = JackTimeoutPhase::Connection;
    let mut draining = false;
    let event = loop {
        tokio::select! {
            _ = shutdown.cancelled(), if !draining => {
                // The peer has no claim to a gentle end that would hold up the shutdown.
                unread.store(false, Ordering::Release);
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
