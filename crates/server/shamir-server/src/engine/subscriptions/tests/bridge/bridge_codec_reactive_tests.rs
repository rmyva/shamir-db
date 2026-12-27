//! Reactive (Batch) deliver success and error payloads, plus denied/oversize
//! ack handling, for the tagged numeric `SubscriptionData` wire. Each oracle
//! fails if a failure is silently swallowed or if a rejected ack leaks the
//! subscription slot.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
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
use shamir_query_types::batch::{BatchLimits, BatchResponse, SubBatchOp};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::subscription_wire::{
    decode_subscription_data, ReactiveError, SubscriptionData,
};
use shamir_query_types::subscription_wire::{PushKind, SubscriptionPush};
use shamir_query_types::wire::WireFaultCode;

use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::registry::SubscriptionRegistry;
use crate::subscriptions::tests::payload::payload_numeric_tests::op_str;

#[derive(Debug)]
struct SnapshotRow {
    table: String,
    op: String,
    key: QueryValue,
    value: Option<QueryValue>,
    commit_version: u64,
}

fn decode_snapshot(bytes: &[u8]) -> SnapshotRow {
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::Records(record) => SnapshotRow {
            table: record.table,
            op: op_str(record.op),
            key: super::bridge_snapshot_cut_tests::dval_to_qv(&record.key),
            value: record
                .value
                .as_ref()
                .map(super::bridge_snapshot_cut_tests::dval_to_qv),
            commit_version: record.commit_version,
        },
        other => panic!("snapshot payload must be the tagged Records variant: {other:?}"),
    }
}

struct AcceptingSink(mpsc::Sender<SubscriptionPush>);

impl PushSink for AcceptingSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = shamir_query_types::subscription_wire::decode_push(&frame).unwrap();
        let tx = &self.0;
        let mut retained = Some(envelope);
        Ok(Box::new(move || {
            let envelope = retained.take().ok_or(PushRejected)?;
            match tx.try_send(envelope) {
                Ok(()) => Ok(()),
                Err(err) => {
                    retained = Some(err.into_inner());
                    Err(PushRejected)
                }
            }
        }))
    }
}

/// Rejects frames matching a predicate (denied: every Event; oversize: every
/// Event whose payload exceeds the cap) and accepts the terminal control
/// frames, so the test can observe the exact ack routing.
struct DenyingSink {
    oversize_only: bool,
    frames: mpsc::Sender<SubscriptionPush>,
}

impl PushSink for DenyingSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = shamir_query_types::subscription_wire::decode_push(&frame).unwrap();
        let oversize_only = &self.oversize_only;
        let frames = &self.frames;
        let mut retained = Some(envelope);
        Ok(Box::new(move || {
            let envelope = retained.take().ok_or(PushRejected)?;
            if envelope.kind == PushKind::Event
                && (!oversize_only || envelope.data.as_deref().is_some_and(|d| d.len() > 4))
            {
                retained = Some(envelope);
                return Err(PushRejected);
            }
            match frames.try_send(envelope) {
                Ok(()) => Ok(()),
                Err(err) => {
                    retained = Some(err.into_inner());
                    Err(PushRejected)
                }
            }
        }))
    }
}

async fn db_fixture() -> (Arc<ShamirDb>, Vec<u8>) {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let (resolver, scope) =
        super::bridge_snapshot_cut_tests::sub_scope(db.as_ref(), "test_db", &["_id"]).await;
    let mut seed = Batch::new();
    seed.scopes([scope]);
    seed.try_insert(
        "seed",
        insert("users").row(doc! { "_id" => "seed" }),
        resolver.as_ref(),
    )
    .expect("insert builder");
    let response = db
        .execute_as(Actor::System, "test_db", &seed.build())
        .await
        .unwrap();
    let seed_id = match response.results[&OpSlot(0)].records.first() {
        Some(QueryRecord::Full(_, Some(id))) => id.as_bytes().to_vec(),
        Some(QueryRecord::Inserted(record)) => record
            .id
            .as_ref()
            .expect("seed insert reports its record id")
            .as_bytes()
            .to_vec(),
        other => panic!("seed insert returned no inserted record: {other:?}"),
    };
    (db, seed_id)
}

async fn wait_ready(
    observed: &mut mpsc::Receiver<SubscriptionPush>,
    seed_key_bytes: &[u8],
) -> SubscriptionPush {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = observed.recv().await.expect("subscription stream");
            if frame.kind == PushKind::Event {
                // Snapshot events precede Ready on the same channel; assert
                // every one of them instead of skipping blindly.
                let snapshot = decode_snapshot(frame.data.as_deref().unwrap());
                assert_eq!(snapshot.table, "users");
                assert_eq!(snapshot.op, "put");
                assert_eq!(snapshot.key, QueryValue::Bin(seed_key_bytes.to_vec()));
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
async fn reactive_batch_success_payload_is_numeric_tagged() {
    let (db, seed_id) = db_fixture().await;
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(16);
    let mut sub = Batch::new();
    sub.query("r", Query::from("users").build().expect("reactive query"));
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
    ));
    let ready = tokio::select! {
        biased;
        () = &mut bridge => panic!("reactive bridge terminated before ready"),
        frame = wait_ready(&mut observed, &seed_id) => frame,
    };
    assert_eq!(ready.kind, PushKind::Ready);
    assert_eq!(ready.sub, 1);
    let (live_resolver, live_scope) =
        super::bridge_snapshot_cut_tests::sub_scope(db.as_ref(), "test_db", &["_id"]).await;
    let mut live = Batch::new();
    live.scopes([live_scope]);
    live.try_insert(
        "live",
        insert("users").row(doc! { "_id" => "live" }),
        live_resolver.as_ref(),
    )
    .expect("insert builder");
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
    assert_eq!(event.kind, PushKind::Event);
    assert_eq!(event.sub, 1);
    assert_eq!(event.seq, ready.seq + 1);
    let data = decode_subscription_data(event.data.as_deref().unwrap()).unwrap();
    let response: BatchResponse = match data {
        SubscriptionData::ReactiveSuccess(response) => *response,
        other => panic!("reactive success must be the tagged ReactiveSuccess variant: {other:?}"),
    };
    let result = response.results.get(&OpSlot(0)).expect("reactive result");
    assert!(
        result.records.iter().any(|record| match record {
            // Numeric rows arrive as tag-22 `Full` carriers (`DVal` map
            // keyed by `FieldId`); `as_value` is `Null` for them. The
            // fixture interns `_id` first, so it is canonical `FieldId` 1.
            QueryRecord::Full(dval, _) => {
                super::bridge_snapshot_cut_tests::dval_to_qv(dval).get("_id")
                    == Some(&QueryValue::Str("live".into()))
            }
            _ => false,
        }),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reactive_batch_failure_is_tagged_numeric() {
    let (db, seed_id) = db_fixture().await;
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(8);
    // A reactive select over a missing table must surface the failure in
    // the delivered payload -- never as an empty successful response.
    let mut sub = Batch::new();
    sub.query(
        "bad",
        Query::from("reactive_missing_table")
            .build()
            .expect("reactive query"),
    );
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
    ));
    let ready = tokio::select! {
        biased;
        () = &mut bridge => panic!("reactive bridge terminated before ready"),
        frame = wait_ready(&mut observed, &seed_id) => frame,
    };
    assert_eq!(ready.kind, PushKind::Ready);
    let (live_resolver, live_scope) =
        super::bridge_snapshot_cut_tests::sub_scope(db.as_ref(), "test_db", &["_id"]).await;
    let mut live = Batch::new();
    live.scopes([live_scope]);
    live.try_insert(
        "live",
        insert("users").row(doc! { "_id" => "live" }),
        live_resolver.as_ref(),
    )
    .expect("insert builder");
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
    assert_eq!(event.kind, PushKind::Event);
    assert_eq!(event.sub, 1);
    let bytes = event.data.as_deref().unwrap();
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::ReactiveError(ReactiveError { error }) => {
            // Reactive engine failures carry only the fixed safe typed fault
            // code `Internal` -- the prose stays off the wire.
            assert_eq!(
                error.code,
                WireFaultCode::Internal,
                "the failure must carry the typed safe fault code"
            );
        }
        SubscriptionData::ReactiveSuccess(response) => {
            panic!("reactive failure was swallowed as a successful response: {response:?}")
        }
        other => panic!("failure must be the tagged ReactiveError variant: {other:?}"),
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

// A denied or oversize ack must be routed as SlowConsumer, then Closed, and
// must release the subscription slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_and_oversize_acks_close_and_release() {
    for oversize_only in [false, true] {
        let (db, _seed_id) = db_fixture().await;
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
            let done = frame.kind == PushKind::Closed;
            assert_ne!(
                frame.kind,
                PushKind::Event,
                "a denied event must never be accepted"
            );
            assert_eq!(frame.sub, 1);
            seqs.push((frame.kind, frame.seq));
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
