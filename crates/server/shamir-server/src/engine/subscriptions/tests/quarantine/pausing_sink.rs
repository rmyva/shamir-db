use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};
use tokio::sync::{mpsc, Notify};

use crate::byte_budget::ByteBudget;

/// First accepted event is synchronized; later pushes stay rejected until released.
///
/// Budgeted variant: prepare reserves `4 + frame.len()` under `session`,
/// and the reservation rides with the retained envelope across retries —
/// the ledger can be inspected while the sink is refusing and must be
/// empty again after the retained push is released.
pub(super) struct PausingSink {
    pub frames: mpsc::Sender<SubscriptionPush>,
    pub event_attempts: AtomicUsize,
    pub entered: Notify,
    pub allow_after_revoke: AtomicBool,
    budget: ByteBudget,
    session: [u8; 32],
}

impl PausingSink {
    pub fn with_budget(
        frames: mpsc::Sender<SubscriptionPush>,
        budget: ByteBudget,
        session: [u8; 32],
    ) -> Arc<Self> {
        Arc::new(Self {
            frames,
            event_attempts: AtomicUsize::new(0),
            entered: Notify::new(),
            allow_after_revoke: AtomicBool::new(false),
            budget,
            session,
        })
    }

    pub fn used(&self) -> usize {
        self.budget.used()
    }
}

impl PushSink for PausingSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).unwrap();
        let charge = 4 + frame.len();
        let guard = self
            .budget
            .try_acquire_for_session(self.session, charge)
            .ok_or(PushRejected)?;
        let frames = &self.frames;
        let event_attempts = &self.event_attempts;
        let entered = &self.entered;
        let allow_after_revoke = &self.allow_after_revoke;
        let mut retained = Some((envelope, guard));
        Ok(Box::new(move || {
            let (envelope, guard) = retained.take().ok_or(PushRejected)?;
            if envelope.kind == PushKind::Event {
                let n = event_attempts.fetch_add(1, Ordering::AcqRel);
                if n > 0 && !allow_after_revoke.load(Ordering::Acquire) {
                    entered.notify_one();
                    retained = Some((envelope, guard));
                    return Err(PushRejected);
                }
            }
            match frames.try_send(envelope) {
                Ok(()) => {
                    drop(guard);
                    Ok(())
                }
                Err(err) => {
                    retained = Some((err.into_inner(), guard));
                    Err(PushRejected)
                }
            }
        }))
    }
}
