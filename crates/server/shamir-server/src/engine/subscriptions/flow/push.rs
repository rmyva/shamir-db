use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use shamir_connect::common::push_envelope::PushKind;
use shamir_connect::server::conn_services::PushSink;
use shamir_db::access::Actor;
use shamir_db::engine::table::InternerReadView;
use shamir_db::shamir_db::ChangelogDeliveryGate;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::{
    encode_push, PushKind as WirePushKind, SubscriptionPush, SubscriptionWireError,
};
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_tunables::instance_defaults::SLOW_CONSUMER_THRESHOLD;

use super::reactive::{execute_reactive_batch, execute_reactive_call};
use crate::subscriptions::payload::{make_event_data, make_keys_data};

/// Borrowing version of [`PushEnvelope`] used for serialization only.
///
/// Identical wire format — the `data` field borrows a `&[u8]` instead of
/// owning a `Vec<u8>`, eliminating a per-subscriber deep-copy of the
/// cached payload.
#[derive(Serialize)]
struct PushEnvelopeRef<'a> {
    push: PushKind,
    sub: u64,
    seq: u64,
    /// RV-CONNECT-60D4DAB1: bin encoding, matching `PushEnvelope`.
    #[serde(skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    data: Option<&'a [u8]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gap_at: Option<u64>,
}

/// Serialize ONE outer push frame in the profile's outer codec (all five
/// kinds). Numeric = the tagged `SubscriptionPush` struct root; named = the
/// historical borrowed `PushEnvelopeRef` shape, byte-identical. The retry
/// path re-pushes the SAME returned `Vec<u8>` (cloned per attempt by the
/// sink), so the one owned-bin copy in the numeric arm is paid once per
/// frame, not per retry — the same allocation envelope the named path has.
pub(crate) fn encode_outer_frame(
    kind: PushKind,
    sub: u64,
    seq: u64,
    data: Option<&[u8]>,
    gap_at: Option<u64>,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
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
    } else {
        let envelope = PushEnvelopeRef {
            push: kind,
            sub,
            seq,
            data,
            gap_at,
        };
        encode_reply(&envelope, codec)
            .map_err(|error| SubscriptionWireError::Encode(error.to_string()))
    }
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
    query_limits: &BatchLimits,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    match deliver {
        DeliverMode::Records => make_event_data(
            change,
            value_qv,
            interner,
            commit_version,
            source_ordinal,
            codec,
        ),
        DeliverMode::Keys => make_keys_data(
            &change.table,
            &change.op,
            &change.key,
            commit_version,
            source_ordinal,
            codec,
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
                query_limits,
                codec,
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
                query_limits,
                codec,
            )
            .await
        }
    }
}

// 100 attempts with 99 delays: at most 495 ms of scheduled retry sleep per
// required frame (executor scheduling can add latency). No commit-path wait.
const PUSH_RETRY_DELAY: Duration = Duration::from_millis(5);

/// Retry only while the delivery lease is open; sink acceptance and sequence
/// advancement are one synchronous lease operation, linearized with closure.
pub(crate) async fn push_required_gated(
    gate: &ChangelogDeliveryGate,
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    frame: Vec<u8>,
    outer: BodyCodec,
) -> bool {
    for attempt in 0..SLOW_CONSUMER_THRESHOLD {
        if let Some(accepted) = gate.try_with_delivery(|| push.try_push(frame.clone()).is_ok()) {
            if accepted {
                seq.fetch_add(1, Ordering::Relaxed);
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

    let slow_consumer_frame = encode_outer_frame(
        PushKind::SlowConsumer,
        sub_id,
        seq.load(Ordering::Relaxed),
        None,
        None,
        outer,
    );
    if let Ok(frame) = slow_consumer_frame {
        if let Some(accepted) = gate.try_with_delivery(|| push.try_push(frame).is_ok()) {
            if accepted {
                seq.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    tracing::warn!(sub_id, "slow consumer - closing subscription");
    false
}

/// Serialize an Event and retry each sink acceptance under a delivery lease.
pub(crate) async fn try_push_event_gated(
    gate: &ChangelogDeliveryGate,
    push: &Arc<dyn PushSink>,
    sub_id: u64,
    seq: &AtomicU64,
    data: &[u8],
    outer: BodyCodec,
) -> bool {
    let frame = match encode_outer_frame(
        PushKind::Event,
        sub_id,
        seq.load(Ordering::Relaxed),
        Some(data),
        None,
        outer,
    ) {
        Ok(frame) => frame,
        Err(error) => {
            tracing::warn!(sub_id, %error, "event serialization failed - closing subscription");
            return false;
        }
    };
    push_required_gated(gate, push, sub_id, seq, frame, outer).await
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
    for attempt in 0..SLOW_CONSUMER_THRESHOLD {
        // PushSink consumes the Vec even on rejection and returns no payload.
        // Keep the original serialized bytes; do not rebuild reactive delivery.
        if push.try_push(frame.clone()).is_ok() {
            seq.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        if attempt + 1 < SLOW_CONSUMER_THRESHOLD {
            tokio::time::sleep(PUSH_RETRY_DELAY).await;
        }
    }

    let slow_consumer_frame = encode_outer_frame(
        PushKind::SlowConsumer,
        sub_id,
        seq.load(Ordering::Relaxed),
        None,
        None,
        BodyCodec::Numeric,
    );
    if let Ok(frame) = slow_consumer_frame {
        // Terminal notification only: rejection cannot keep the bridge alive.
        if push.try_push(frame).is_ok() {
            seq.fetch_add(1, Ordering::Relaxed);
        }
    }
    tracing::warn!(sub_id, "slow consumer - closing subscription");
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
        BodyCodec::Numeric,
    ) {
        Ok(frame) => frame,
        Err(error) => {
            tracing::warn!(sub_id, %error, "event serialization failed - closing subscription");
            return false;
        }
    };
    push_required(push, sub_id, seq, frame).await
}
