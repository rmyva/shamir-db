//! An event without room in one frame: the stream ends and says where and why,
//! or tells the error in place of a reactive result. Nothing is lost in silence.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::push_envelope::PushKind as OuterKind;
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::{BatchLimits, SubBatchOp};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionPush,
};
use shamir_query_types::wire::WireFaultCode;
use tokio::sync::mpsc;

use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::push::{data_with_room, encode_outer_frame, EVENT_ENVELOPE_BYTES};
use crate::subscriptions::registry::SubscriptionRegistry;
use crate::subscriptions::tests::bridge::bridge_snapshot_cut_tests::{database, write};

const WATCHDOG: Duration = Duration::from_secs(120);

/// Room for the event of a short record, not for that of a long one.
const MAX_PUSH: usize = 1024;

/// A connection whose frames carry at most [`MAX_PUSH`] bytes.
struct NarrowSink(mpsc::UnboundedSender<SubscriptionPush>);

impl PushSink for NarrowSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        assert!(
            frame.len() <= MAX_PUSH,
            "a frame of {} bytes would end the connection",
            frame.len()
        );
        let mut push = Some(decode_push(&frame).expect("a valid push frame"));
        Ok(Box::new(move || {
            let push = push.take().ok_or(PushRejected)?;
            self.0.send(push).map_err(|_| PushRejected)
        }))
    }

    fn max_push_bytes(&self) -> Option<usize> {
        Some(MAX_PUSH)
    }
}

/// All frames of a subscription to `users`, in the way they come, to its end or
/// to the first `count`.
async fn frames(
    long_first: bool,
    deliver: DeliverMode,
    initial: bool,
    count: usize,
) -> (Vec<SubscriptionPush>, [u64; 2]) {
    let db = database().await;
    let long = "x".repeat(4 * MAX_PUSH);
    let mut versions = [0; 2];
    let keys = if long_first {
        [long.as_str(), "short"]
    } else {
        ["short", long.as_str()]
    };
    for (key, version) in keys.into_iter().zip(&mut versions) {
        write(db.clone(), key, false).await;
        *version = db
            .current_commit_version("test_db", "main")
            .await
            .expect("the version of the write");
    }
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().expect("reserve");
    registry.reserve_pending(1);
    let (sent, mut received) = mpsc::unbounded_channel();
    let bridge = tokio::spawn(bridge_task(
        1,
        db,
        "test_db".to_owned(),
        vec![SourceBuilder::table("users").build()],
        deliver,
        Actor::System,
        Arc::new(NarrowSink(sent)),
        (!initial).then_some(versions[0]),
        initial,
        BatchLimits::default(),
        registry,
    ));
    let mut frames = Vec::new();
    while frames.len() < count {
        let frame = tokio::time::timeout(WATCHDOG, received.recv())
            .await
            .expect("a frame within the watchdog");
        let Some(frame) = frame else { break };
        frames.push(frame);
    }
    bridge.abort();
    (frames, versions)
}

fn kinds(frames: &[SubscriptionPush]) -> Vec<PushKind> {
    frames.iter().map(|frame| frame.kind).collect()
}

fn error_code(frame: &SubscriptionPush) -> WireFaultCode {
    let data = frame.data.as_deref().expect("an event has data");
    match decode_subscription_data(data).expect("decode") {
        SubscriptionData::ReactiveError(error) => error.error.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

// Before: the frame reached the writer, which closed the connection.
#[tokio::test]
async fn a_record_without_room_ends_the_stream_with_its_version_and_the_reason() {
    let (frames, versions) = frames(false, DeliverMode::Records, false, 4).await;
    assert_eq!(
        kinds(&frames),
        [
            PushKind::Event,
            PushKind::Gap,
            PushKind::Event,
            PushKind::Closed
        ]
    );
    assert_eq!(frames[1].gap_at, Some(versions[1]));
    assert_eq!(error_code(&frames[2]), WireFaultCode::ResultTooLarge);
    let seqs: Vec<u64> = frames.iter().map(|frame| frame.seq).collect();
    assert_eq!(seqs, [0, 1, 2, 3]);
}

// The way past such a record: the version after the gap, or the keys alone.
#[tokio::test]
async fn the_keys_of_a_record_without_room_are_delivered() {
    let (frames, _) = frames(true, DeliverMode::Keys, false, 2).await;
    assert_eq!(kinds(&frames), [PushKind::Event, PushKind::Event]);
}

// The rows of a snapshot have no version to name.
#[tokio::test]
async fn a_snapshot_row_without_room_ends_the_stream_before_ready() {
    let (frames, _) = frames(true, DeliverMode::Records, true, 4).await;
    let end = &frames[frames.len() - 2..];
    assert_eq!(kinds(end), [PushKind::Event, PushKind::Closed]);
    assert_eq!(error_code(&end[0]), WireFaultCode::ResultTooLarge);
    assert!(!kinds(&frames).contains(&PushKind::Ready));
}

#[test]
fn a_reactive_result_without_room_becomes_an_error() {
    let (sent, _received) = mpsc::unbounded_channel();
    let push: Arc<dyn PushSink> = Arc::new(NarrowSink(sent));
    let reactive = DeliverMode::Batch(SubBatchOp {
        batch: Batch::new().build(),
        bind: Default::default(),
    });
    let whole = Arc::new(vec![0; MAX_PUSH - EVENT_ENVELOPE_BYTES]);
    let longer = Arc::new(vec![0; whole.len() + 1]);

    let kept = data_with_room(&push, &reactive, Arc::clone(&whole)).expect("room");
    assert!(Arc::ptr_eq(&kept, &whole), "nothing is built again");
    assert!(data_with_room(&push, &DeliverMode::Records, whole).is_some());

    let told = data_with_room(&push, &reactive, Arc::clone(&longer)).expect("an error");
    match decode_subscription_data(&told).expect("decode") {
        SubscriptionData::ReactiveError(error) => {
            assert_eq!(error.error.code, WireFaultCode::ResultTooLarge);
        }
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(data_with_room(&push, &DeliverMode::Records, longer).is_none());
}

#[test]
fn the_envelope_of_an_event_is_never_longer_than_its_reserve() {
    let data = vec![0; 70_000];
    let frame = encode_outer_frame(OuterKind::Event, u64::MAX, u64::MAX, Some(&data), None)
        .expect("encode");
    assert_eq!(frame.len(), data.len() + EVENT_ENVELOPE_BYTES);
}
