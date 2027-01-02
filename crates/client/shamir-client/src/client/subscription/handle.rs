use tokio::sync::mpsc;
use tokio::sync::oneshot;

use shamir_connect::common::push_envelope::PushEnvelope;

use super::SubsMap;
use crate::error::CloseCause;

/// Per-subscription channel capacity. A stalled consumer can no longer
/// balloon client memory unboundedly — the reader task drops new data
/// pushes (with a `tracing::warn!`) when this many envelopes are already
/// queued for the sub. The drop never hides the end of the subscription: a
/// `closed` frame retires the route whether or not the queue took it (a
/// full queue preserves the frame on the terminal channel), so the stream
/// ends after the buffered events. This local overflow is
/// independent of the server-side `slow_consumer` push, which is not
/// guaranteed to arrive first.
//
// TODO: lift to shamir-tunables when a client-tunables module is added.
pub(crate) const CLIENT_SUB_CHANNEL_CAP: usize = 256;

/// Sender half for routing push frames to a subscription handle.
pub type PushSender = mpsc::Sender<PushEnvelope>;

/// Receiver half yielding push frames to the subscription consumer.
pub type PushReceiver = mpsc::Receiver<PushEnvelope>;

/// Handle to a live subscription stream. Yields push envelopes as they
/// arrive; after the connection terminates, queued items drain and the
/// stream ends (`next()` → `None`), with the terminal cause available via
/// [`Self::termination`].
pub struct SubscriptionHandle {
    /// Server-assigned subscription id.
    pub sub_id: u64,
    rx: PushReceiver,
    owner: mpsc::WeakSender<PushEnvelope>,
    registry: SubsMap,
    /// Typed termination channel: resolved by `Lifecycle::shutdown` (or
    /// pre-resolved when the handle was created on a closed client), or by
    /// the registry when a server `closed` frame hit a full queue.
    term_rx: Option<oneshot::Receiver<SubEnd>>,
    /// The preserved `closed` frame, delivered by `next()` after the queue
    /// drained, exactly once.
    pending_closed: Option<PushEnvelope>,
    /// Cached connection cause once observed.
    terminal: Option<CloseCause>,
    /// Set when a strict subscription loses a push.
    overflowed: bool,
}

/// How one subscription stream ends.
#[derive(Debug, PartialEq)]
pub(crate) enum SubEnd {
    /// The whole connection reached its terminal state.
    Connection(CloseCause),
    /// The server ended this subscription; the frame is the received
    /// `closed` push, preserved when the queue was full.
    ServerClosed(PushEnvelope),
    /// A strict consumer lost a push to the bounded queue.
    Overflow,
}

impl SubscriptionHandle {
    /// Create a new handle (crate-internal).
    pub(crate) fn new(
        sub_id: u64,
        rx: PushReceiver,
        owner: mpsc::WeakSender<PushEnvelope>,
        registry: SubsMap,
        termination: oneshot::Receiver<SubEnd>,
    ) -> Self {
        Self {
            sub_id,
            rx,
            owner,
            registry,
            term_rx: Some(termination),
            pending_closed: None,
            terminal: None,
            overflowed: false,
        }
    }

    /// Receive the next push envelope, or `None` once the subscription
    /// stream ended. A `closed` frame preserved by the registry after a
    /// full queue is delivered last, exactly once, after every buffered
    /// envelope.
    pub async fn next(&mut self) -> Option<PushEnvelope> {
        if let Some(env) = self.rx.recv().await {
            return Some(env);
        }
        // The channel ended; surface the preserved terminal frame, if any.
        self.drain_sub_end();
        self.pending_closed.take()
    }

    /// The terminal close cause of the CONNECTION, `Some` once the client
    /// has terminated. A subscription the server itself ended does not set
    /// it: its stream simply ends after the preserved `closed` frame.
    /// Synchronous: reads the cached cause or non-blockingly polls the
    /// termination channel (`None` = no connection end observed yet).
    pub fn termination(&mut self) -> Option<CloseCause> {
        if let Some(cause) = &self.terminal {
            return Some(cause.clone());
        }
        self.drain_sub_end();
        self.terminal.clone()
    }

    /// Whether this stream ended after losing a push in strict mode. The
    /// retained prefix still drains through `next()` before it returns `None`.
    pub fn overflowed(&mut self) -> bool {
        self.drain_sub_end();
        self.overflowed
    }

    /// Consume the single-shot termination channel, caching its outcome.
    fn drain_sub_end(&mut self) {
        let Some(rx) = self.term_rx.as_mut() else {
            return;
        };
        match rx.try_recv() {
            Ok(SubEnd::Connection(cause)) => {
                self.term_rx = None;
                self.terminal = Some(cause);
            }
            Ok(SubEnd::ServerClosed(env)) => {
                self.term_rx = None;
                self.pending_closed = Some(env);
            }
            Ok(SubEnd::Overflow) => {
                self.term_rx = None;
                self.overflowed = true;
            }
            // The sender is gone without a resolution: nothing will come.
            Err(oneshot::error::TryRecvError::Closed) => self.term_rx = None,
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
    }
}

impl Drop for SubscriptionHandle {
    fn drop(&mut self) {
        // Remove from registry so no more pushes are routed here and no
        // terminal send is attempted on a dead handle. The removal is
        // conditional on the registered sender still being this handle's own
        // channel, so a replacement registered under the same id survives.
        if let Some(owner) = self.owner.upgrade() {
            self.registry.remove_owned(self.sub_id, &owner, None);
        }
    }
}
