use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_connect::server::conn_services::{PushRejected, PushSink};
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};
use tokio::sync::{mpsc, Notify};

/// First accepted event is synchronized; later pushes stay rejected until released.
pub(super) struct PausingSink {
    pub frames: mpsc::Sender<SubscriptionPush>,
    pub event_attempts: AtomicUsize,
    pub entered: Notify,
    pub allow_after_revoke: AtomicBool,
}

impl PausingSink {
    pub fn new(frames: mpsc::Sender<SubscriptionPush>) -> Arc<Self> {
        Arc::new(Self {
            frames,
            event_attempts: AtomicUsize::new(0),
            entered: Notify::new(),
            allow_after_revoke: AtomicBool::new(false),
        })
    }
}

impl PushSink for PausingSink {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        let envelope = decode_push(&frame).unwrap();
        if envelope.kind == PushKind::Event {
            let n = self.event_attempts.fetch_add(1, Ordering::AcqRel);
            if n > 0 && !self.allow_after_revoke.load(Ordering::Acquire) {
                self.entered.notify_one();
                return Err(PushRejected);
            }
        }
        self.frames.try_send(envelope).map_err(|_| PushRejected)
    }
}
