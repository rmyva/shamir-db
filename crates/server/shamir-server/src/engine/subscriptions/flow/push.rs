use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::push_envelope::PushKind;
use shamir_connect::server::conn_services::PushSink;
use shamir_db::access::Actor;
use shamir_db::engine::table::InternerReadView;
use shamir_db::shamir_db::ChangelogDeliveryGate;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::{
    encode_push, PushKind as WirePushKind, SubscriptionPush, SubscriptionWireError,
};
use shamir_tunables::instance_defaults::SLOW_CONSUMER_THRESHOLD;

use super::reactive::{execute_reactive_batch, execute_reactive_call};
use crate::subscriptions::payload::{make_event_data, make_keys_data};

/// Serialize ONE outer push frame (all five kinds) as the numeric
/// `SubscriptionPush` struct root. The retry path re-pushes the SAME returned
/// `Vec<u8>` (retrying the retained prepared push, never re-serializing).
pub(crate) fn encode_outer_frame(
    kind: PushKind,
    sub: u64,
    seq: u64,
    data: Option<&[u8]>,
    gap_at: Option<u64>,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let push = SubscriptionPush {
        kind: match kind {
            PushKind::Event => WirePushKind::Event,
            PushKind::Gap => WirePushKind::Gap,
            PushKind::SlowConsumer => WirePushKind::SlowConsumer,
            PushKind::Ready => WirePushKind::Ready,
            PushKind::Closed => WirePushKind::Closed,
        },
        sub,
        seq,
        data: data.map(<[u8]>::to_vec),
        gap_at,
    };
    encode_push(&push)
}

/// Build deliver payload for a single change, dispatching on `DeliverMode`.
/// `Err` is a real encoding failure: the caller must not cache or push it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn make_deliver_data(
    deliver: &DeliverMode,
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    actor: &Actor,
    change: &shamir_tx::changefeed::RecordChange,
    value_qv: Option<&QueryValue>,
    interner: Option<&InternerReadView>,
    commit_version: u64,
    source_ordinal: u64,
    incarnation: Option<[u8; 16]>,
    policy: &ExecPolicy,
) -> Result<Vec<u8>, SubscriptionWireError> {
    match deliver {
        DeliverMode::Records => make_event_data(
            change,
            value_qv,
            interner,
            commit_version,
            source_ordinal,
            incarnation,
        ),
        DeliverMode::Keys => make_keys_data(
            &change.table,
            &change.op,
            &change.key,
            commit_version,
            source_ordinal,
            incarnation,
        ),
        DeliverMode::Batch(sub_batch) => {
            execute_reactive_batch(
                db,
                db_name,
                repo,
                actor,
                sub_batch,
                change,
                commit_version,
                policy,
            )
            .await
        }
        DeliverMode::Call(call_op) => {
            execute_reactive_call(
                db,
                db_name,
                repo,
                actor,
                call_op,
                change,
                commit_version,
                policy,
            )
            .await
        }
    }
}

// 100 attempts with 99 delays: at most 495 ms of scheduled retry sleep per
// required frame (executor scheduling can add latency). No commit-path wait.
const PUSH_RETRY_DELAY: Duration = Duration::from_millis(5);

/// Best-effort terminal SlowConsumer frame: one prepare/try_push shot under
/// the delivery lease, with the sequence advanced inside the acceptance
/// closure iff a lease is open AND the sink accepts. Returns false
/// unconditionally: the subscription is closing either way.
fn slow_consumer_terminal(
    gate: &ChangelogDeliveryGate,
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
) -> bool {
    let slow_consumer_frame = encode_outer_frame(
        PushKind::SlowConsumer,
        sub_id,
        seq.load(Ordering::Relaxed),
        None,
        None,
    );
    if let Ok(frame) = slow_consumer_frame {
        let _accepted = gate.try_with_delivery(|| {
            if push.try_push(frame).is_ok() {
                seq.fetch_add(1, Ordering::Relaxed);
                true
            } else {
                false
            }
        });
    }
    tracing::warn!(sub_id, "slow consumer - closing subscription");
    false
}

/// Serialize-and-reserve ONCE, then retry only the sink's queue slot while
/// the delivery lease is open: sink acceptance and sequence advancement are
/// one synchronous lease operation, linearized with closure. A prepare
/// refusal (budget/cap/share, decode) drops the frame immediately and goes
/// straight to the slow-consumer path — the budgeted sink retains nothing
/// and no uncharged retry runs. A retry that exhausts the attempt budget
/// releases the retained reservation BEFORE the terminal SlowConsumer frame
/// reserves under the same share. A gate that closes at any point returns
/// false with the reservation dropped; the lease is never held across an
/// await.
pub(crate) async fn push_required_gated(
    gate: &ChangelogDeliveryGate,
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    frame: Vec<u8>,
) -> bool {
    // Prepare under a lease: reservation and wire bytes exist only while
    // this subscription may still deliver.
    let mut prepared = match gate.try_with_delivery(|| push.prepare_push(frame)) {
        None => {
            tracing::debug!(sub_id, "delivery gate closed; frame not prepared");
            return false;
        }
        Some(Ok(prepared)) => prepared,
        Some(Err(_)) => {
            tracing::debug!(sub_id, "push prepare rejected; frame dropped");
            return slow_consumer_terminal(gate, push, sub_id, seq);
        }
    };
    for attempt in 0..SLOW_CONSUMER_THRESHOLD {
        if let Some(accepted) = gate.try_with_delivery(|| {
            if prepared().is_ok() {
                seq.fetch_add(1, Ordering::Relaxed);
                true
            } else {
                false
            }
        }) {
            if accepted {
                return true;
            }
            if attempt == 0 {
                tracing::debug!(sub_id, "push sink rejected the frame; retrying");
            }
        } else {
            tracing::debug!(sub_id, attempt, "delivery gate closed; frame not pushed");
            return false;
        }
        if attempt + 1 < SLOW_CONSUMER_THRESHOLD {
            tokio::select! {
                _ = gate.closed() => {
                    tracing::debug!(sub_id, attempt, "delivery gate closed while retrying a frame");
                    return false;
                }
                () = tokio::time::sleep(PUSH_RETRY_DELAY) => {}
            }
        }
    }

    // Exhaustion: release the retained reservation FIRST — the terminal
    // frame reserves under the same session share.
    drop(prepared);
    slow_consumer_terminal(gate, push, sub_id, seq)
}

/// Serialize an Event and retry each sink acceptance under a delivery lease.
pub(crate) async fn try_push_event_gated(
    gate: &ChangelogDeliveryGate,
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    data: &[u8],
) -> bool {
    let frame = match encode_outer_frame(
        PushKind::Event,
        sub_id,
        seq.load(Ordering::Relaxed),
        Some(data),
        None,
    ) {
        Ok(frame) => frame,
        Err(error) => {
            tracing::warn!(sub_id, %error, "event serialization failed - closing subscription");
            return false;
        }
    };
    push_required_gated(gate, push, sub_id, seq, frame).await
}

/// Test-only shared slow-consumer exit for the ungated retry loop: one
/// default try_push shot, no gate.
#[cfg(test)]
fn slow_consumer_terminal_ungated(push: &Arc<dyn PushSink>, sub_id: u64, seq: &AtomicU64) {
    let slow_consumer_frame = encode_outer_frame(
        PushKind::SlowConsumer,
        sub_id,
        seq.load(Ordering::Relaxed),
        None,
        None,
    );
    if let Ok(frame) = slow_consumer_frame {
        // Terminal notification only: rejection cannot keep the bridge alive.
        if push.try_push(frame).is_ok() {
            seq.fetch_add(1, Ordering::Relaxed);
        }
    }
    tracing::warn!(sub_id, "slow consumer - closing subscription");
}

/// Retain a serialized required frame until accepted, or close on exhaustion.
/// The caller must stop delivery on `false`; terminal notifications are best-effort.
/// cancel-safe: NO - cancellation discards the retained frame; only cancel when
/// terminating the subscription, never cancel and resume ordinary delivery.
#[cfg(test)]
pub(crate) async fn push_required(
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    frame: Vec<u8>,
) -> bool {
    let mut prepared = match push.prepare_push(frame) {
        Ok(prepared) => prepared,
        Err(_) => {
            tracing::debug!(sub_id, "push prepare rejected; frame dropped");
            slow_consumer_terminal_ungated(push, sub_id, seq);
            return false;
        }
    };
    for attempt in 0..SLOW_CONSUMER_THRESHOLD {
        if prepared().is_ok() {
            seq.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        if attempt == 0 {
            tracing::debug!(sub_id, "push sink rejected the frame; retrying");
        }
        if attempt + 1 < SLOW_CONSUMER_THRESHOLD {
            tokio::time::sleep(PUSH_RETRY_DELAY).await;
        }
    }

    drop(prepared);
    slow_consumer_terminal_ungated(push, sub_id, seq);
    false
}

/// Serialize an Event once and retry its frame; `false` terminates the bridge.
/// Seq advances only after acceptance, never for a rejected event.
/// cancel-safe: NO - cancellation must terminate the subscription, not resume it.
#[cfg(test)]
pub(crate) async fn try_push_event(
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    data: &[u8],
) -> bool {
    let frame = match encode_outer_frame(
        PushKind::Event,
        sub_id,
        seq.load(Ordering::Relaxed),
        Some(data),
        None,
    ) {
        Ok(frame) => frame,
        Err(error) => {
            tracing::warn!(sub_id, %error, "event serialization failed - closing subscription");
            return false;
        }
    };
    push_required(push, sub_id, seq, frame).await
}

/// The journal gap of one repo is a REQUIRED frame: encoded here, retried
/// through the repo's own delivery gate (`push_required_gated`) — a sink that
/// rejects it is retried, the sequence advances once on acceptance — and a
/// closed gate abandons it at once. The journal drain terminates right after
/// the callback returns either way.
pub(crate) async fn push_journal_gap(
    gate: &ChangelogDeliveryGate,
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    at: u64,
) {
    let frame = encode_outer_frame(
        PushKind::Gap,
        sub_id,
        seq.load(Ordering::Relaxed),
        None,
        Some(at),
    );
    if let Ok(frame) = frame {
        let _ = push_required_gated(gate, push, sub_id, seq, frame).await;
    }
}
