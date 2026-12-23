//! Subscription pushes: one native handle per subscription id, pulled by
//! JavaScript.

use std::collections::BTreeMap;
use std::sync::Arc;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::sync::{watch, Mutex};

use shamir_client as core;

use super::ShamirClient;
use crate::{infra_error, u64_argument};

pub(crate) struct Subscription {
    /// Held across the wait for the next push: one reader at a time.
    handle: Mutex<core::SubscriptionHandle>,
    closed: watch::Sender<bool>,
}

pub(crate) type Subscriptions = BTreeMap<u64, Arc<Subscription>>;

/// One push of a subscription; `data` is the numeric `SubscriptionData`.
#[napi(object)]
pub struct PushFrame {
    /// `'event'`, `'gap'`, `'slow_consumer'`, `'ready'` or `'closed'`.
    pub kind: String,
    /// Position in the subscription; a jump means pushes were dropped here.
    pub seq: BigInt,
    /// Payload of an `event` push.
    pub data: Option<Buffer>,
    /// First version missed, on a `gap` push.
    pub gap_at: Option<BigInt>,
}

#[napi]
impl ShamirClient {
    /// Take the pushes of subscription `subId`, granted by an `execute` of
    /// this client, the ones that arrived before included. At most 256 wait;
    /// a further one is dropped and the connection keeps being read.
    #[napi]
    pub fn open_subscription(&mut self, sub_id: BigInt) -> Result<()> {
        let id = u64_argument(sub_id, "subId")?;
        if self.subscriptions.contains_key(&id) {
            return Err(Error::from_reason("this subscription is already open"));
        }
        let handle = self.with_client(|client| client.subscribe_push(id))?;
        let (closed, _) = watch::channel(false);
        self.subscriptions.insert(
            id,
            Arc::new(Subscription {
                handle: Mutex::new(handle),
                closed,
            }),
        );
        Ok(())
    }

    /// The next push of an open subscription, or `null` once it was closed
    /// here. Rejects when the connection ended under it.
    #[napi(ts_return_type = "Promise<PushFrame | null>")]
    pub fn next_push<'env>(
        &self,
        env: &'env Env,
        sub_id: BigInt,
    ) -> Result<PromiseRaw<'env, Option<PushFrame>>> {
        let id = u64_argument(sub_id, "subId")?;
        let subscription = self.subscriptions.get(&id).cloned();
        env.spawn_future(async move {
            let Some(subscription) = subscription else {
                return Ok(None);
            };
            let mut closed = subscription.closed.subscribe();
            let mut handle = subscription.handle.lock().await;
            // Closed before this future first ran.
            if *closed.borrow_and_update() {
                return Ok(None);
            }
            let push = tokio::select! {
                biased;
                _ = closed.changed() => return Ok(None),
                push = handle.next() => push,
            };
            match push {
                Some(push) => Ok(Some(frame(push))),
                None => match handle.termination() {
                    None | Some(core::CloseCause::LocalClose) => Ok(None),
                    // Reading pushes changes nothing.
                    Some(cause) => Err(infra_error(core::ClientError::ConnectionClosed(
                        cause,
                        core::LostOutcome::NothingApplied,
                    ))),
                },
            }
        })
    }

    /// Stop taking the pushes of `subId`; a waiting `nextPush` resolves to
    /// `null`. The server keeps sending until the batch op `unsubscribe`.
    #[napi]
    pub fn close_subscription(&mut self, sub_id: BigInt) -> Result<()> {
        let id = u64_argument(sub_id, "subId")?;
        if let Some(subscription) = self.subscriptions.remove(&id) {
            subscription.closed.send_replace(true);
        }
        Ok(())
    }
}

fn frame(push: core::PushEnvelope) -> PushFrame {
    let kind = match push.push {
        core::PushKind::Event => "event",
        core::PushKind::Gap => "gap",
        core::PushKind::SlowConsumer => "slow_consumer",
        core::PushKind::Ready => "ready",
        core::PushKind::Closed => "closed",
    };
    PushFrame {
        kind: kind.to_owned(),
        seq: BigInt::from(push.seq),
        data: push.data.map(Buffer::from),
        gap_at: push.gap_at.map(BigInt::from),
    }
}
