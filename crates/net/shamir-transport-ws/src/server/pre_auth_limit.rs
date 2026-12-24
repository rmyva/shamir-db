//! Bound on the bytes a connection may send before it is authenticated.
//!
//! Tungstenite assembles a whole message, up to 16 MiB, before the framing
//! layer sees its size, and its ceilings cannot change after the upgrade. The
//! bound therefore sits below it: the transport stops yielding bytes.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Bytes of the upgrade request (tungstenite takes 64 KiB at most) and of the
/// login frames (4 KiB each) with their control frames.
pub const MAX_PRE_AUTH_BYTES: usize = 128 * 1024;

/// Lifts the bound of the [`PreAuthLimited`] stream it was created with.
#[derive(Clone, Debug)]
pub struct PreAuthGate(Arc<AtomicBool>);

impl PreAuthGate {
    /// The peer is authenticated: no bound from here on.
    pub fn lift(&self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A transport that yields at most a fixed number of bytes until its
/// [`PreAuthGate`] is lifted; writes pass through.
#[derive(Debug)]
pub struct PreAuthLimited<S> {
    inner: S,
    remaining: usize,
    lifted: Arc<AtomicBool>,
}

impl<S> PreAuthLimited<S> {
    /// Bound `inner` to `limit` bytes.
    pub fn new(inner: S, limit: usize) -> (Self, PreAuthGate) {
        let lifted = Arc::new(AtomicBool::new(false));
        let gate = PreAuthGate(Arc::clone(&lifted));
        (
            Self {
                inner,
                remaining: limit,
                lifted,
            },
            gate,
        )
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PreAuthLimited<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.lifted.load(Ordering::Acquire) {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }
        if this.remaining == 0 {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many bytes before authentication",
            )));
        }
        let room = this.remaining.min(buf.remaining());
        let mut window = ReadBuf::new(buf.initialize_unfilled_to(room));
        let polled = Pin::new(&mut this.inner).poll_read(cx, &mut window);
        let read = window.filled().len();
        this.remaining -= read;
        buf.advance(read);
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PreAuthLimited<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}
