//! [`QuicStream`]: the two directions of one stream as `AsyncRead + AsyncWrite`.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use quinn::{ConnectionError, ReadError, RecvStream, SendStream, VarInt};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;

use crate::channel::delivery::{Delivery, Tail, Unacknowledged};
use crate::limits;

/// `true` once the peer has everything (or the connection is gone).
type Drain = Pin<Box<dyn Future<Output = bool> + Send + Sync + 'static>>;

enum Shutdown {
    Open,
    Draining(Drain),
    /// Given up waiting; the last bytes are waited for after `Drop`.
    Unacknowledged,
    Done,
}

/// The connection's stream. The connection lives at least as long as this.
///
/// Shutdown ends the send side and completes once the peer acknowledged every
/// byte, so that closing the connection afterwards loses nothing; it gives up
/// after [`limits::SHUTDOWN_WAIT`]. A dropped stream hands what is left to its
/// [`Delivery`]; without one (a client) a detached task keeps the connection for
/// up to [`limits::DRAIN_ON_DROP`].
pub struct QuicStream {
    send: SendStream,
    recv: RecvStream,
    shutdown: Shutdown,
    /// Of a WebTransport session: dropped once the bytes are delivered, which
    /// ends the session.
    session: Option<oneshot::Sender<()>>,
    /// Takes over on `Drop`, see [`Self::delivery`].
    report: Option<oneshot::Sender<Tail>>,
}

impl QuicStream {
    pub(crate) fn new(send: SendStream, recv: RecvStream) -> Self {
        Self {
            send,
            recv,
            shutdown: Shutdown::Open,
            session: None,
            report: None,
        }
    }

    /// The stream of a WebTransport session.
    pub(crate) fn in_session(
        send: SendStream,
        recv: RecvStream,
        session: oneshot::Sender<()>,
    ) -> Self {
        let mut stream = Self::new(send, recv);
        stream.session = Some(session);
        stream
    }

    /// Leave the wait for the last bytes, after this stream is dropped, to the
    /// returned value.
    pub fn delivery(&mut self) -> Delivery {
        let (report, dropped) = oneshot::channel();
        self.report = Some(report);
        Delivery(dropped)
    }
}

/// An orderly close of the connection by the peer ends the byte stream, as a
/// TCP FIN does.
fn is_orderly_close(error: &io::Error) -> bool {
    let Some(ReadError::ConnectionLost(ConnectionError::ApplicationClosed(close))) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<ReadError>())
    else {
        return false;
    };
    let code = close.error_code;
    code == VarInt::from_u32(limits::CLOSE_NORMAL)
        || code == VarInt::from_u32(limits::CLOSE_SHUTDOWN)
        || code == VarInt::from_u32(limits::H3_NO_ERROR)
}

impl AsyncRead for QuicStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match ready!(AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)) {
            Err(error) if is_orderly_close(&error) => Poll::Ready(Ok(())),
            result => Poll::Ready(result),
        }
    }
}

impl AsyncWrite for QuicStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        loop {
            match &mut this.shutdown {
                Shutdown::Open => {
                    // Already finished or reset: nothing more to send.
                    let _ = this.send.finish();
                    let stopped = tokio::time::timeout(limits::SHUTDOWN_WAIT, this.send.stopped());
                    this.shutdown =
                        Shutdown::Draining(Box::pin(async move { stopped.await.is_ok() }));
                }
                Shutdown::Draining(drain) => {
                    this.shutdown = if ready!(drain.as_mut().poll(cx)) {
                        Shutdown::Done
                    } else {
                        Shutdown::Unacknowledged
                    };
                }
                Shutdown::Unacknowledged | Shutdown::Done => return Poll::Ready(Ok(())),
            }
        }
    }
}

impl Drop for QuicStream {
    fn drop(&mut self) {
        let unacknowledged = (!matches!(self.shutdown, Shutdown::Done)).then(|| {
            let _ = self.send.finish();
            // The future holds the connection open until the peer has the bytes.
            let stopped = self.send.stopped();
            Box::pin(async move {
                let _ = stopped.await;
            }) as Unacknowledged
        });
        let mut tail = Tail::new(unacknowledged, self.session.take());
        if let Some(report) = self.report.take() {
            match report.send(tail) {
                Ok(()) => return,
                Err(unclaimed) => tail = unclaimed,
            }
        }
        if tail.is_empty() {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { tail.acknowledged().await });
        }
    }
}
