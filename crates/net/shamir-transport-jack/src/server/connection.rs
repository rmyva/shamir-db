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
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, sleep_until, Instant, Sleep};
use tokio_util::sync::CancellationToken;
use tower::service_fn;

use super::outcome::{is_served, mark_outcome};
use super::request::{Exchange, RequestHandler, SIGNING_MARGIN};
use crate::admission::AddressToken;
use crate::config::{JackServerEvent, JackTimeoutPhase};

/// How long and how much of an unread request is discarded behind its answer.
const LINGER_TIME: Duration = Duration::from_secs(1);
const LINGER_BYTES: usize = 64 * 1024;

/// A stream that is closed gently while the peer may still be sending.
///
/// Closing a socket with unread input resets the connection, and the reset can take the answer
/// away before the peer has read it. As long as `unread` is set, the end of the stream therefore
/// ends the own side first and then discards input until the peer ends its side or a bound is
/// reached.
///
/// It also looks once whether the peer is still there. Nothing reads the stream while a request is
/// in progress, and the operating system takes a reply for a peer that has closed: only a read
/// tells that it is gone.
struct Lingering<I> {
    stream: I,
    unread: Arc<AtomicBool>,
    /// Set when a shutdown does not wait for a gentle end.
    hurried: Arc<AtomicBool>,
    /// Set when the peer had ended its side before the reply to a complete request.
    gone: Arc<AtomicBool>,
    looked: bool,
    ended: bool,
    room: usize,
    deadline: Option<Pin<Box<Sleep>>>,
}

impl<I: AsyncRead + Unpin> Lingering<I> {
    /// Looks for the end of the input before the first byte of the reply. What stands behind a
    /// complete request is no part of it and is discarded.
    fn look_for_peer(&mut self, cx: &mut Context<'_>) {
        if self.looked || self.unread.load(Ordering::Acquire) {
            return;
        }
        self.looked = true;
        while self.room > 0 {
            match self.discard(cx) {
                Poll::Pending => return,
                Poll::Ready(true) => {}
                Poll::Ready(false) => {
                    self.gone.store(true, Ordering::Release);
                    return;
                }
            }
        }
    }

    /// Reads and forgets a part of the input; `false` at its end.
    fn discard(&mut self, cx: &mut Context<'_>) -> Poll<bool> {
        let mut discarded = [0; 1024];
        let end = self.room.min(discarded.len());
        let mut buf = ReadBuf::new(&mut discarded[..end]);
        let read = ready!(Pin::new(&mut self.stream).poll_read(cx, &mut buf));
        self.room -= buf.filled().len();
        Poll::Ready(read.is_ok() && !buf.filled().is_empty())
    }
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
        self.look_for_peer(cx);
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.look_for_peer(cx);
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
        if !this.unread.load(Ordering::Acquire) || this.hurried.load(Ordering::Acquire) {
            return Poll::Ready(Ok(()));
        }
        while this.room > 0 {
            let deadline = this
                .deadline
                .get_or_insert_with(|| Box::pin(sleep(LINGER_TIME)));
            if deadline.as_mut().poll(cx).is_ready() || !ready!(this.discard(cx)) {
                break;
            }
        }
        Poll::Ready(Ok(()))
    }
}

/// Answers one request of `stream`, sent by the host of `peer`, marks how it ended and settles the
/// receipt of its reply.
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
    let hurried = Arc::new(AtomicBool::new(false));
    let gone = Arc::new(AtomicBool::new(false));
    let stream = Lingering {
        stream,
        unread: Arc::clone(&unread),
        hurried: Arc::clone(&hurried),
        gone: Arc::clone(&gone),
        looked: false,
        ended: false,
        room: LINGER_BYTES,
        deadline: None,
    };
    // The write deadline starts when the reply is ready.
    let (replied, mut write_deadline) = watch::channel(None::<Instant>);
    // Dropped with this future when it is aborted, and a receipt in it counts as undelivered.
    let (receipts, mut receipt) = mpsc::channel(1);
    let exchange = Arc::new(Exchange {
        unread,
        outcome: Arc::clone(&outcome),
        receipts,
    });
    let service = service_fn(move |request: Request<Incoming>| {
        let handler = Arc::clone(&handler);
        let peer = Arc::clone(&peer);
        let exchange = Arc::clone(&exchange);
        let replied = replied.clone();
        async move {
            let response = handler.answer(request, &peer, &exchange).await;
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
                hurried.store(true, Ordering::Release);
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
    if is_served(&outcome) && !gone.load(Ordering::Acquire) {
        if let Ok(receipt) = receipt.try_recv() {
            receipt.delivered();
        }
    }
}
