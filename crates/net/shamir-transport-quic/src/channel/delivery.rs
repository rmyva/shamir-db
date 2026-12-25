//! [`Delivery`]: what is left of a server's stream once it is dropped.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::oneshot;

use crate::limits;

/// Resolves once the peer has every byte (or the connection is gone).
pub(crate) type Unacknowledged = Pin<Box<dyn Future<Output = ()> + Send + Sync + 'static>>;

pub(crate) struct Tail {
    unacknowledged: Option<Unacknowledged>,
    /// Of a WebTransport session: dropping it ends the session.
    pub(crate) session: Option<oneshot::Sender<()>>,
}

impl Tail {
    pub(crate) fn new(
        unacknowledged: Option<Unacknowledged>,
        session: Option<oneshot::Sender<()>>,
    ) -> Self {
        Self {
            unacknowledged,
            session,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.unacknowledged.is_none() && self.session.is_none()
    }

    /// Waits for the last bytes, at most [`limits::DRAIN_ON_DROP`].
    pub(crate) async fn acknowledged(&mut self) {
        if let Some(waiting) = self.unacknowledged.take() {
            let _ = tokio::time::timeout(limits::DRAIN_ON_DROP, waiting).await;
        }
    }
}

/// Handed out by [`QuicStream::delivery`](crate::QuicStream::delivery) and
/// consumed by [`QuicConnection::finish`](crate::QuicConnection::finish), so
/// that the connection's owner, not a detached task, waits for the last bytes.
pub struct Delivery(pub(crate) oneshot::Receiver<Tail>);
