//! Reactive (Batch) deliver success and error payloads, plus denied/oversize
//! ack handling, for BOTH codecs. Each oracle fails if a subscriber ever
//! receives the other codec's bytes, if a failure is silently swallowed, or
//! if a rejected ack leaks the subscription slot.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
use shamir_connect::server::conn_services::{PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::{BatchLimits, SubBatchOp};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::preflight::BodyCodec;

use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::registry::SubscriptionRegistry;

#[derive(Debug, serde::Deserialize)]
struct SnapshotRow {
    table: String,
    op: String,
    key: QueryValue,
    value: Option<QueryValue>,
    commit_version: u64,
}

fn decode_snapshot(bytes: &[u8], codec: BodyCodec) -> SnapshotRow {
    let mut row: SnapshotRow = match codec {
        BodyCodec::Named => rmp_serde::from_slice(bytes).unwrap(),
        BodyCodec::Numeric => wire_decode(bytes).unwrap(),
    };
    row.key = decode_storage_key(bytes, &row.key);
    row
}

fn decode_payload(bytes: &[u8], codec: BodyCodec) -> QueryValue {
    match codec {
        BodyCodec::Named => rmp_serde::from_slice(bytes).unwrap(),
        BodyCodec::Numeric => wire_decode(bytes).unwrap(),
    }
}

fn decode_storage_key(bytes: &[u8], parsed: &QueryValue) -> QueryValue {
    if !matches!(parsed, QueryValue::Bin(_)) {
        return parsed.clone();
    }
    let QueryValue::Map(fields) = rmp_serde::from_slice(bytes).unwrap() else {
        panic!("record payload must be a map");
    };
    fields.get("key").cloned().unwrap_or_else(|| parsed.clone())
}

struct AcceptingSink(mpsc::Sender<PushEnvelope>);

impl PushSink for AcceptingSink {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        self.0
            .try_send(rmp_serde::from_slice(&frame).unwrap())
            .map_err(|_| PushRejected)
    }
}

/// Rejects frames matching a predicate (denied: every Event; oversize: every
/// Event whose payload exceeds the cap) and accepts the terminal control
/// frames, so the test can observe the exact ack routing.
struct DenyingSink {
    oversize_only: bool,
    frames: mpsc::Sender<PushEnvelope>,
}

impl PushSink for DenyingSink {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        let envelope: PushEnvelope = rmp_serde::from_slice(&frame).unwrap();
        if envelope.push == PushKind::Event
            && (!self.oversize_only || envelope.data.as_deref().is_some_and(|d| d.len() > 4))
        {
            return Err(PushRejected);
        }
        self.frames.try_send(envelope).map_err(|_| PushRejected)
    }
}

async fn db_fixture() -> Arc<ShamirDb> {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let mut seed = Batch::new();
    seed.insert("seed", insert("users").row(doc! { "_id" => "seed" }));
    db.execute_as(Actor::System, "test_db", &seed.build())
        .await
        .unwrap();
    db
}

async fn wait_ready(observed: &mut mpsc::Receiver<PushEnvelope>, codec: BodyCodec) -> PushEnvelope {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = observed.recv().await.expect("subscription stream");
            if frame.push == PushKind::Event {
                // Snapshot events precede Ready on the same channel; assert
                // the codec of every one of them instead of skipping blindly.
                let snapshot = decode_snapshot(frame.data.as_deref().unwrap(), codec);
                assert_eq!(snapshot.table, "users");
                assert_eq!(snapshot.op, "put");
                assert_eq!(snapshot.key, QueryValue::Str("seed".into()));
                assert!(snapshot.value.is_some(), "snapshot rows carry their value");
                assert_eq!(snapshot.commit_version, 0);
                continue;
            }
            break frame;
        }
    })
    .await
    .expect("ready deadline")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reactive_batch_success_payloads_stay_per_codec() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let db = db_fixture().await;
        let registry = Arc::new(SubscriptionRegistry::with_cap(4));
        registry.try_reserve().unwrap();
        registry.reserve_pending(1);
        let (frames, mut observed) = mpsc::channel(16);
        let mut sub = Batch::new();
        sub.query("r", Query::from("users"));
        let deliver = DeliverMode::Batch(SubBatchOp {
            batch: sub.build(),
            bind: Default::default(),
        });
        let mut bridge = Box::pin(bridge_task(
            1,
            db.clone(),
            "test_db".to_owned(),
            vec![SourceBuilder::table("users").build()],
            deliver,
            Actor::System,
            Arc::new(AcceptingSink(frames)),
            None,
            true,
            BatchLimits::default(),
            registry.clone(),
            codec,
        ));
        let ready = tokio::select! {
            biased;
            () = &mut bridge => panic!("reactive bridge terminated before ready"),
            frame = wait_ready(&mut observed, codec) => frame,
        };
        assert_eq!(ready.push, PushKind::Ready);
        assert_eq!(ready.sub, 1);
        let mut live = Batch::new();
        live.insert("live", insert("users").row(doc! { "_id" => "live" }));
        db.execute_as(Actor::System, "test_db", &live.build())
            .await
            .unwrap();
        let event = tokio::select! {
            biased;
            () = &mut bridge => panic!("reactive bridge terminated before live delivery"),
            frame = tokio::time::timeout(Duration::from_secs(5), observed.recv()) => {
                frame.expect("live deadline").expect("live event")
            }
        };
        assert_eq!(event.push, PushKind::Event);
        assert_eq!(event.sub, 1);
        assert_eq!(event.seq, ready.seq + 1);
        // Decode strictly with the SUBSCRIBER's codec: cross-codec bytes fail
        // this decode, so a cache or routing mix-up breaks the test.
        let response: shamir_query_types::batch::BatchResponse = match codec {
            BodyCodec::Named => rmp_serde::from_slice(event.data.as_deref().unwrap()).unwrap(),
            BodyCodec::Numeric => wire_decode(event.data.as_deref().unwrap()).unwrap(),
        };
        let result = response.results.get("r").expect("reactive result");
        assert!(
            result
                .records
                .iter()
                .any(|record| record.as_value().get("_id") == Some(&QueryValue::Str("live".into()))),
            "reactive batch must route the live row"
        );
        drop(bridge);
        let mut released = false;
        for _ in 0..10_000 {
            if registry.count() == 0 {
                released = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(released, "dropped bridge must release its slot");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reactive_batch_failure_is_visible_and_per_codec() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let db = db_fixture().await;
        let registry = Arc::new(SubscriptionRegistry::with_cap(4));
        registry.try_reserve().unwrap();
        registry.reserve_pending(1);
        let (frames, mut observed) = mpsc::channel(8);
        // A reactive select over a missing table must surface the failure in
        // the delivered payload -- never as an empty successful response.
        let mut sub = Batch::new();
        sub.query("bad", Query::from("reactive_missing_table"));
        let deliver = DeliverMode::Batch(SubBatchOp {
            batch: sub.build(),
            bind: Default::default(),
        });
        let mut bridge = Box::pin(bridge_task(
            1,
            db.clone(),
            "test_db".to_owned(),
            vec![SourceBuilder::table("users").build()],
            deliver,
            Actor::System,
            Arc::new(AcceptingSink(frames)),
            None,
            // The initial snapshot + Ready give the test a deterministic
            // attachment point: without them the live write can commit before
            // the bridge attaches its journal receivers and the change is
            // silently lost (live-only bridges have no replay cursor).
            true,
            BatchLimits::default(),
            registry.clone(),
            codec,
        ));
        let ready = tokio::select! {
            biased;
            () = &mut bridge => panic!("reactive bridge terminated before ready"),
            frame = wait_ready(&mut observed, codec) => frame,
        };
        assert_eq!(ready.push, PushKind::Ready);
        let mut live = Batch::new();
        live.insert("live", insert("users").row(doc! { "_id" => "live" }));
        db.execute_as(Actor::System, "test_db", &live.build())
            .await
            .unwrap();
        let event = tokio::select! {
            biased;
            () = &mut bridge => panic!("reactive bridge terminated before the failure delivery"),
            frame = tokio::time::timeout(Duration::from_secs(5), observed.recv()) => {
                frame.expect("failure delivery deadline").expect("failure event")
            }
        };
        assert_eq!(event.push, PushKind::Event);
        assert_eq!(event.sub, 1);
        let bytes = event.data.as_deref().unwrap();
        let batch: Option<shamir_query_types::batch::BatchResponse> = match codec {
            BodyCodec::Named => rmp_serde::from_slice(bytes).ok(),
            BodyCodec::Numeric => wire_decode(bytes).ok(),
        };
        if let Some(response) = batch {
            match response.results.get("bad") {
                // A failed reactive read must never be swallowed as an
                // empty, error-free success result.
                Some(result) if result.records.is_empty() => {
                    panic!("reactive failure was swallowed as an empty success: {result:?}");
                }
                Some(_) => panic!("reactive failure must not deliver records"),
                None => panic!("reactive result alias missing from the failure payload"),
            }
        }
        let payload = decode_payload(bytes, codec);
        let QueryValue::Map(fields) = &payload else {
            panic!("failure payload must be a map, got {payload:?}");
        };
        match fields.get("error") {
            Some(QueryValue::Str(message)) => {
                assert!(!message.is_empty(), "the failure reason must be present");
            }
            other => panic!("missing top-level error in the failure payload: {other:?}"),
        }
        drop(bridge);
        let mut released = false;
        for _ in 0..10_000 {
            if registry.count() == 0 {
                released = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(released, "dropped bridge must release its slot");
    }
}

// A denied or oversize ack must be routed as SlowConsumer, then Closed, and
// must release the subscription slot for BOTH codecs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_and_oversize_acks_close_and_release_per_codec() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        for oversize_only in [false, true] {
            let db = db_fixture().await;
            let registry = Arc::new(SubscriptionRegistry::with_cap(4));
            registry.try_reserve().unwrap();
            registry.reserve_pending(1);
            let (frames, mut observed) = mpsc::channel(8);
            let mut bridge = Box::pin(bridge_task(
                1,
                db.clone(),
                "test_db".to_owned(),
                vec![SourceBuilder::table("users").build()],
                DeliverMode::Records,
                Actor::System,
                Arc::new(DenyingSink {
                    oversize_only,
                    frames,
                }),
                None,
                true,
                BatchLimits::default(),
                registry.clone(),
                codec,
            ));
            let mut seqs = Vec::new();
            // Fuse: once the bridge future has completed it must never be
            // polled again (a completed async fn panics on resume), so the
            // loop switches to plain awaited receives after the first
            // completion observation.
            let mut bridge_done = false;
            loop {
                let frame = if bridge_done {
                    tokio::time::timeout(Duration::from_secs(10), observed.recv())
                        .await
                        .expect("terminal ack deadline")
                        .expect("terminal ack")
                } else {
                    tokio::select! {
                        frame = tokio::time::timeout(Duration::from_secs(10), observed.recv()) => {
                            frame.expect("terminal ack deadline").expect("terminal ack")
                        }
                        () = &mut bridge => {
                            bridge_done = true;
                            // The bridge pushes Closed BEFORE completing, so
                            // the terminal frame is already queued here.
                            tokio::time::timeout(Duration::from_secs(10), observed.recv())
                                .await
                                .expect("terminal ack deadline")
                                .expect("terminal ack")
                        }
                    }
                };
                let done = frame.push == PushKind::Closed;
                assert_ne!(
                    frame.push,
                    PushKind::Event,
                    "a denied event must never be accepted"
                );
                assert_eq!(frame.sub, 1);
                seqs.push((frame.push, frame.seq));
                if done {
                    break;
                }
            }
            assert!(
                seqs.contains(&(PushKind::SlowConsumer, 0)),
                "the denied/oversize ack must be routed as SlowConsumer: {seqs:?}"
            );
            assert_eq!(
                seqs.last(),
                Some(&(PushKind::Closed, 1)),
                "an activated bridge must close after a denied ack: {seqs:?}"
            );
            // The fused loop above may already have driven the bridge future
            // to completion (a completed async fn panics if polled again);
            // only await it when the loop never observed completion.
            if !bridge_done {
                bridge.await;
            }
            let mut released = false;
            for _ in 0..10_000 {
                if registry.count() == 0 {
                    released = true;
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(
                released,
                "denied/oversize ack must release the subscription slot"
            );
        }
    }
}
