use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::BoundedJournalRead;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::filter::eq;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, SubscriptionData,
};
use shamir_query_types::subscription_wire::{PushKind, SubscriptionPush};
use shamir_tx::{ChangelogEvent, JournalRead};
use tokio::sync::{broadcast, mpsc, Notify};

use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::journal_drain::JournalDrain;
use crate::subscriptions::journal_source::JournalSource;
use crate::subscriptions::push::try_push_event;
use crate::subscriptions::registry::SubscriptionRegistry;
use crate::subscriptions::tests::payload::payload_numeric_tests::op_str;

// Controllable source, not an ordering implementation: each response and expected
// range start is supplied by the test. Engine hooks are cfg(test)/pub(crate) in
// shamir-engine and cannot be reached from this server crate's test build.
struct Source {
    pages: Mutex<VecDeque<(u64, Result<BoundedJournalRead, String>)>>,
    reads: AtomicUsize,
    waits: AtomicUsize,
    entered: Notify,
    idle: Notify,
    release: Notify,
    park_progress: bool,
}

impl Source {
    fn new(pages: Vec<(u64, BoundedJournalRead)>) -> Self {
        Self {
            pages: Mutex::new(
                pages
                    .into_iter()
                    .map(|(from, page)| (from, Ok(page)))
                    .collect(),
            ),
            reads: AtomicUsize::new(0),
            waits: AtomicUsize::new(0),
            entered: Notify::new(),
            idle: Notify::new(),
            release: Notify::new(),
            park_progress: false,
        }
    }
}

impl JournalSource for Source {
    fn on_idle(&self) {
        self.idle.notify_one();
    }

    async fn read(&self, _repo: &str, from: u64) -> Result<BoundedJournalRead, String> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        // Test-only scripting lock; dropped before any suspension.
        let (expected, page) = self
            .pages
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected read");
        assert_eq!(
            from, expected,
            "cursor must reflect completely accepted history",
        );
        page
    }

    /// cancel-safe: yes — single-consumer notifies; dropping only abandons observation.
    async fn progress(&self, _repo: &str, target: u64) -> Result<(), String> {
        assert_eq!(target, 11);
        self.waits.fetch_add(1, Ordering::Relaxed);
        self.entered.notify_one();
        if self.park_progress {
            self.release.notified().await;
        }
        Ok(())
    }
}

fn event(version: u64) -> ChangelogEvent {
    ChangelogEvent {
        repo: "main".to_owned(),
        commit_version: version,
        tx_id: version,
        actor: Actor::System,
        timestamp_ns: 0,
        changes: Vec::new(),
        table_incarnations: Vec::new(),
    }
}

fn page(versions: &[u64], bound: u64, w: u64, confirmed: bool) -> BoundedJournalRead {
    BoundedJournalRead {
        read: JournalRead {
            events: versions.iter().copied().map(event).collect(),
            gap_at: None,
        },
        sampled_w: w,
        bound,
        confirmed,
    }
}

// Red with broadcast-order delivery: B is sent first and A disappears.
#[tokio::test]
async fn reversed_hints_and_lag_recover_exact_journal_set() {
    for capacity in [1, 16] {
        let source = Source::new(vec![
            (10, page(&[10, 11], 11, 11, true)),
            (12, page(&[], 11, 11, true)),
        ]);
        let (tx, rx) = broadcast::channel(capacity);
        tx.send(Arc::new(event(11))).unwrap();
        tx.send(Arc::new(event(10))).unwrap();
        let repos = vec!["main".to_owned()];
        let mut states = vec![JournalDrain::new(9)];
        let (out, mut observed) = mpsc::channel(16);
        JournalDrain::run(
            &source,
            &repos,
            &mut [rx],
            &mut states,
            true,
            |_, event| {
                out.try_send(event.commit_version).unwrap();
                std::future::ready(true)
            },
            |_, _| async { panic!("lag is not a journal gap") },
        )
        .await
        .unwrap();
        assert_eq!(observed.try_recv().unwrap(), 10);
        assert_eq!(observed.try_recv().unwrap(), 11);
        assert!(observed.try_recv().is_err());
        assert_eq!(states[0].cursor, 11);
    }
}

// Red with one-shot backfill or short-page exhaustion, and with frame-only cursors.
#[tokio::test]
async fn short_filtered_sparse_pages_continue_until_confirmed_empty() {
    let source = Source::new(vec![
        (2, page(&[2], 20, 20, true)),
        (3, page(&[7], 20, 20, true)),
        (8, page(&[19], 20, 20, true)),
        (20, page(&[], 20, 20, true)),
    ]);
    let (_tx, rx) = broadcast::channel(4);
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(1)];
    let (out, mut observed) = mpsc::channel(4);
    JournalDrain::run(
        &source,
        &repos,
        &mut [rx],
        &mut states,
        true,
        |_, event| {
            if event.commit_version == 19 {
                out.try_send(19).unwrap();
            }
            std::future::ready(true)
        },
        |_, _| async { panic!("unexpected gap") },
    )
    .await
    .unwrap();
    assert_eq!(observed.try_recv().unwrap(), 19);
    assert!(observed.try_recv().is_err());
    assert_eq!(states[0].cursor, 20);
    assert_eq!(source.reads.load(Ordering::Relaxed), 4);
}

// Red when the final hint is consumed and timeout returns to hint-only waiting.
#[tokio::test(start_paused = true)]
async fn confirmation_timeout_retries_without_another_commit() {
    let source = Source::new(vec![
        (10, page(&[10], 10, 11, false)),
        (11, page(&[], 10, 11, false)),
        (11, page(&[11], 11, 11, true)),
        (12, page(&[], 11, 11, true)),
    ]);
    let (_tx, rx) = broadcast::channel(4);
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(9)];
    let (out, mut observed) = mpsc::channel(4);
    JournalDrain::run(
        &source,
        &repos,
        &mut [rx],
        &mut states,
        true,
        |_, event| {
            out.try_send(event.commit_version).unwrap();
            std::future::ready(true)
        },
        |_, _| async { panic!("unexpected gap") },
    )
    .await
    .unwrap();
    assert_eq!(observed.try_recv().unwrap(), 10);
    assert_eq!(observed.try_recv().unwrap(), 11);
    assert!(observed.try_recv().is_err());
    assert_eq!(states[0].cursor, 11);
}

// Red when unresolved A's abort (no payload hint) cannot release B's delivery.
#[tokio::test]
async fn unresolved_prefix_parks_then_abort_progress_releases_without_hint() {
    let mut source = Source::new(vec![
        (10, page(&[], 9, 9, true)),
        (10, page(&[], 9, 9, true)),
        (10, page(&[11], 11, 11, true)),
        (12, page(&[], 11, 11, true)),
    ]);
    source.park_progress = true;
    let (tx, rx) = broadcast::channel(4);
    tx.send(Arc::new(event(11))).unwrap();
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(9)];
    let (out, mut observed) = mpsc::channel(4);
    let mut receivers = [rx];
    let drain = JournalDrain::run(
        &source,
        &repos,
        &mut receivers,
        &mut states,
        true,
        |_, event| {
            out.try_send(event.commit_version).unwrap();
            std::future::ready(true)
        },
        |_, _| async { panic!("unresolved prefix is not a gap") },
    );
    tokio::pin!(drain);
    tokio::select! {
        result = &mut drain => panic!("premature completion: {result:?}"),
        () = source.entered.notified() => {}
    }
    assert!(observed.try_recv().is_err());
    source.release.notify_one();
    drain.await.unwrap();
    assert_eq!(observed.try_recv().unwrap(), 11);
    assert!(observed.try_recv().is_err());
    assert_eq!(source.waits.load(Ordering::Relaxed), 1);
}

// Red when gap permits suffix delivery, or when errors become empty success.
#[tokio::test]
async fn journal_gap_and_read_error_are_terminal_without_suffix() {
    for error in [false, true] {
        let mut first = page(&[11], 11, 11, true);
        first.read.gap_at = Some(10);
        let source = Source::new(vec![(10, first)]);
        if error {
            source.pages.lock().unwrap()[0].1 = Err("failed range".to_owned());
        }
        let (_tx, rx) = broadcast::channel(4);
        let repos = vec!["main".to_owned()];
        let mut states = vec![JournalDrain::new(9)];
        let (out, mut observed) = mpsc::channel(4);
        let result = JournalDrain::run(
            &source,
            &repos,
            &mut [rx],
            &mut states,
            true,
            |_, _| async { panic!("terminal page cannot deliver suffix") },
            |_ri, at| {
                out.try_send(at).unwrap();
                std::future::ready(())
            },
        )
        .await;
        assert!(result.is_err());
        if !error {
            assert_eq!(observed.try_recv().unwrap(), 10);
        }
        assert!(observed.try_recv().is_err());
        assert_eq!(states[0].cursor, 9);
    }
}

struct Sink {
    rejected: Notify,
    frames: mpsc::Sender<SubscriptionPush>,
}

impl PushSink for Sink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).unwrap();
        let rejected = &self.rejected;
        let frames = &self.frames;
        let mut retained = Some(envelope);
        Ok(Box::new(move || {
            let envelope = retained.take().ok_or(PushRejected)?;
            if envelope.kind == PushKind::Event && envelope.seq == 1 {
                rejected.notify_one();
                retained = Some(envelope);
                return Err(PushRejected);
            }
            frames.try_send(envelope).unwrap();
            Ok(())
        }))
    }
}

// Real push retry helper inside the real drain, not an independent cursor model.
#[tokio::test(start_paused = true)]
async fn rejected_second_frame_does_not_advance_event_cursor() {
    let source = Source::new(vec![(10, page(&[10, 11], 11, 11, true))]);
    let (_tx, rx) = broadcast::channel(4);
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(9)];
    let (frames, mut observed) = mpsc::channel(4);
    let sink = Arc::new(Sink {
        rejected: Notify::new(),
        frames,
    });
    let push: Arc<dyn PushSink> = sink.clone();
    let seq = std::sync::atomic::AtomicU64::new(0);
    let result = JournalDrain::run(
        &source,
        &repos,
        &mut [rx],
        &mut states,
        true,
        |_, event| {
            let push = &push;
            let seq = &seq;
            async move {
                assert_eq!(event.commit_version, 10, "later transaction must not run");
                for data in [
                    b"first".as_slice(),
                    b"second".as_slice(),
                    b"third".as_slice(),
                ] {
                    if !try_push_event(push, 1, seq, data).await {
                        return false;
                    }
                }
                true
            }
        },
        |_, _| async { panic!("unexpected gap") },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(states[0].cursor, 9);
    assert_eq!(
        observed.try_recv().unwrap().data.as_deref(),
        Some(b"first".as_slice()),
    );
    assert_eq!(observed.try_recv().unwrap().kind, PushKind::SlowConsumer);
    assert!(observed.try_recv().is_err());
}

// Red with periodic catch-up polling; virtual time cannot trigger a clean read.
#[tokio::test(start_paused = true)]
async fn clean_idle_repo_does_not_read_or_wait_for_progress_again() {
    let source = Source::new(vec![(10, page(&[], 9, 9, true))]);
    let (_tx, rx) = broadcast::channel(4);
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(9)];
    let mut receivers = [rx];
    let drain = JournalDrain::run(
        &source,
        &repos,
        &mut receivers,
        &mut states,
        false,
        |_, _| async { panic!("idle delivery") },
        |_, _| async { panic!("idle gap") },
    );
    tokio::pin!(drain);
    // Drive until the drain reports the clean receiver-only waiting state.
    tokio::select! {
        result = &mut drain => panic!("idle drain terminated: {result:?}"),
        () = source.idle.notified() => {}
    }
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!((&mut drain).now_or_never().is_none());
    assert_eq!(source.reads.load(Ordering::Relaxed), 1);
    assert_eq!(source.waits.load(Ordering::Relaxed), 0);
}

#[derive(Debug)]
struct RecordsEvent {
    table: String,
    op: String,
    key: QueryValue,
    value: Option<QueryValue>,
    commit_version: u64,
}

fn decode_records(bytes: &[u8]) -> RecordsEvent {
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::Records(record) => RecordsEvent {
            table: record.table,
            op: op_str(record.op),
            key: super::bridge_snapshot_cut_tests::dval_to_qv(&record.key),
            value: record
                .value
                .as_ref()
                .map(super::bridge_snapshot_cut_tests::dval_to_qv),
            commit_version: record.commit_version,
        },
        other => panic!("records payload must be the tagged Records variant: {other:?}"),
    }
}

fn keys_commit_version(frame: &SubscriptionPush) -> u64 {
    let bytes = frame.data.as_deref().unwrap();
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::Keys(record) => record.commit_version,
        other => panic!("keys payload must be the tagged Keys variant: {other:?}"),
    }
}

#[derive(Debug)]
struct KeysEvent {
    table: String,
    op: String,
    key: QueryValue,
    commit_version: u64,
}

fn decode_keys(frame: &SubscriptionPush) -> KeysEvent {
    let bytes = frame.data.as_deref().unwrap();
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::Keys(record) => KeysEvent {
            table: record.table,
            op: op_str(record.op),
            key: super::bridge_snapshot_cut_tests::dval_to_qv(&record.key),
            commit_version: record.commit_version,
        },
        other => panic!("keys payload must be the tagged Keys variant: {other:?}"),
    }
}

struct SnapshotSink {
    entered: Notify,
    released: AtomicBool,
    frames: mpsc::Sender<SubscriptionPush>,
}

impl PushSink for SnapshotSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).unwrap();
        let released = &self.released;
        let entered = &self.entered;
        let frames = &self.frames;
        let mut retained = Some(envelope);
        Ok(Box::new(move || {
            let envelope = retained.take().ok_or(PushRejected)?;
            if !released.load(Ordering::Acquire) {
                entered.notify_one();
                retained = Some(envelope);
                return Err(PushRejected);
            }
            frames.try_send(envelope).unwrap();
            Ok(())
        }))
    }
}

// The Keys subscriber's snapshot pin is released up front; the Records one
// parks its snapshot delivery until the test releases it, proving the shared
// changefeed cannot reorder one subscriber's snapshot ahead of its Ready.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_handoff_uses_pre_query_cut_and_preserves_ready_order() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", config).await.unwrap();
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
    let seed_response = db
        .execute_as(Actor::System, "test_db", &seed.build())
        .await
        .unwrap();
    let seed_id = match seed_response.results[&OpSlot(0)].records.first() {
        Some(QueryRecord::Full(_, Some(id))) => id.as_bytes().to_vec(),
        Some(QueryRecord::Inserted(record)) => record
            .id
            .as_ref()
            .expect("seed insert reports its record id")
            .as_bytes()
            .to_vec(),
        other => panic!("seed insert returned no inserted record: {other:?}"),
    };
    let cut = db.changelog_visible_floor("test_db", "main").await.unwrap();
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    registry.try_reserve().unwrap();
    registry.reserve_pending(2);
    let (named_frames, mut named_events) = mpsc::channel(16);
    let (numeric_frames, mut numeric_events) = mpsc::channel(16);
    let named_snapshot_sink = Arc::new(SnapshotSink {
        entered: Notify::new(),
        released: AtomicBool::new(false),
        frames: named_frames,
    });
    let mut named = Box::pin(bridge_task(
        1,
        db.clone(),
        "test_db".to_owned(),
        vec![SourceBuilder::table("users").build()],
        DeliverMode::Records,
        Actor::System,
        named_snapshot_sink.clone(),
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
    ));
    let numeric_snapshot_sink = Arc::new(SnapshotSink {
        entered: Notify::new(),
        released: AtomicBool::new(true),
        frames: numeric_frames,
    });
    let mut records = Box::pin(bridge_task(
        2,
        db.clone(),
        "test_db".to_owned(),
        vec![SourceBuilder::table("users").build()],
        DeliverMode::Keys,
        Actor::System,
        numeric_snapshot_sink.clone(),
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
    ));
    // Ordering guard: the Keys bridge starts with `initial`, so its snapshot
    // event precedes Ready on the same channel; never read past it blindly.
    let records_ready = tokio::select! {
        biased;
        () = &mut records => panic!("numeric bridge terminated before ready"),
        frame = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let frame = numeric_events.recv().await.expect("numeric stream");
                if frame.kind == PushKind::Event {
                    let snapshot_keys = decode_keys(&frame);
                    assert_eq!(snapshot_keys.table, "users");
                    // Snapshot rows carry the record's 16-byte storage key.
                    assert_eq!(snapshot_keys.key, QueryValue::Bin(seed_id.clone()));
                    assert_eq!(snapshot_keys.commit_version, 0);
                    continue;
                }
                break frame;
            }
        }) => frame.expect("numeric ready deadline"),
    };
    assert_eq!(records_ready.kind, PushKind::Ready);
    tokio::select! {
        biased;
        () = &mut named => panic!("named bridge terminated before snapshot rejection"),
        () = named_snapshot_sink.entered.notified() => {}
    }
    // The bridge future is not polled during this write, even if paused time
    // advances past its retry deadline. The snapshot has already been read.
    let (write_resolver, write_scope) =
        super::bridge_snapshot_cut_tests::sub_scope(db.as_ref(), "test_db", &["_id"]).await;
    let mut write = Batch::new();
    write.scopes([write_scope]);
    write
        .try_insert(
            "later",
            insert("users").row(doc! { "_id" => "later" }),
            write_resolver.as_ref(),
        )
        .expect("insert builder");
    let write_response = db
        .execute_as(Actor::System, "test_db", &write.build())
        .await
        .unwrap();
    // The journal payload key is the record's actual 16-byte storage key,
    // captured from the write response the test itself performed.
    let later_id = match write_response.results[&OpSlot(0)].records.first() {
        Some(QueryRecord::Full(_, Some(id))) => id.as_bytes().to_vec(),
        Some(QueryRecord::Inserted(record)) => {
            let id = record.id.as_ref().expect("inserted row carries its id");
            id.as_bytes().to_vec()
        }
        other => panic!("later insert returned no inserted record: {other:?}"),
    };
    named_snapshot_sink.released.store(true, Ordering::Release);
    let snapshot = tokio::select! {
        biased;
        () = &mut named => panic!("named bridge terminated before snapshot retry"),
        frame = named_events.recv() => frame.expect("named snapshot event"),
    };
    assert_eq!(snapshot.kind, PushKind::Event);
    let named_ready = tokio::select! {
        biased;
        () = &mut named => panic!("named bridge terminated before ready delivery"),
        frame = named_events.recv() => frame.expect("named ready frame"),
    };
    assert_eq!(named_ready.kind, PushKind::Ready);
    assert_eq!(named_ready.sub, 1);
    assert_eq!(named_ready.seq, 1);
    let live = tokio::select! {
        biased;
        () = &mut named => panic!("named bridge terminated before live delivery"),
        frame = named_events.recv() => frame.expect("named live frame"),
    };
    assert_eq!(live.kind, PushKind::Event);
    let numeric_live = tokio::select! {
        biased;
        () = &mut records => panic!("numeric bridge terminated before live event"),
        frame = numeric_events.recv() => frame.expect("numeric live"),
    };
    assert_eq!(numeric_live.kind, PushKind::Event);
    let numeric_live_keys = decode_keys(&numeric_live);
    assert_eq!(numeric_live_keys.table, "users");
    assert_eq!(numeric_live_keys.op, "put");
    // Journal rows carry the record's 16-byte storage key (captured from the
    // write response above).
    assert_eq!(numeric_live_keys.key, QueryValue::Bin(later_id.clone()));
    assert!(numeric_live_keys.commit_version > cut);

    let named_record = decode_records(snapshot.data.as_deref().unwrap());
    let named_live_record = decode_records(live.data.as_deref().unwrap());
    assert_eq!(named_record.table, "users");
    assert_eq!(named_record.op, "put");
    assert_eq!(named_record.commit_version, 0);
    // Snapshot rows carry the record's 16-byte storage key.
    assert_eq!(named_record.key, QueryValue::Bin(seed_id.clone()));
    assert_eq!(
        named_record.value.unwrap().get("_id"),
        Some(&QueryValue::Str("seed".into()))
    );
    assert_eq!(named_live_record.table, "users");
    assert_eq!(named_live_record.op, "put");
    // Journal rows carry the record's 16-byte storage key.
    assert_eq!(named_live_record.key, QueryValue::Bin(later_id));
    assert!(
        named_live_record.value.is_some(),
        "live record delivery includes the row"
    );
    assert!(named_live_record.commit_version > cut);
    assert_eq!((snapshot.seq, named_ready.seq, live.seq), (0, 1, 2));
    assert_eq!((records_ready.seq, numeric_live.seq), (1, 2));
    drop(named);
    drop(records);
    assert_eq!(registry.count(), 0);
}

#[tokio::test(start_paused = true)]
async fn subscribers_with_distinct_cursors_are_isolated_from_rejected_sink() {
    let slow_source = Source::new(vec![(10, page(&[10], 11, 11, true))]);
    let fast_source = Source::new(vec![
        (11, page(&[11], 11, 11, true)),
        (12, page(&[], 11, 11, true)),
    ]);
    let (_slow_tx, slow_rx) = broadcast::channel(4);
    let (_fast_tx, fast_rx) = broadcast::channel(4);
    let repos = vec!["main".to_owned()];
    let mut slow_states = vec![JournalDrain::new(9)];
    let mut fast_states = vec![JournalDrain::new(10)];
    let mut slow_receivers = [slow_rx];
    let mut fast_receivers = [fast_rx];
    let (frames, mut slow_frames) = mpsc::channel(4);
    let sink = Arc::new(Sink {
        rejected: Notify::new(),
        frames,
    });
    let push: Arc<dyn PushSink> = sink.clone();
    let seq = std::sync::atomic::AtomicU64::new(1);
    let slow = JournalDrain::run(
        &slow_source,
        &repos,
        &mut slow_receivers,
        &mut slow_states,
        true,
        |_, _| try_push_event(&push, 1, &seq, b"blocked"),
        |_, _| async { panic!("unexpected gap") },
    );
    tokio::pin!(slow);
    tokio::select! {
        result = &mut slow => panic!("slow drain terminated before rejection: {result:?}"),
        () = sink.rejected.notified() => {}
    }
    let (out, mut observed) = mpsc::channel(4);
    JournalDrain::run(
        &fast_source,
        &repos,
        &mut fast_receivers,
        &mut fast_states,
        true,
        |_, event| {
            out.try_send(event.commit_version).unwrap();
            std::future::ready(true)
        },
        |_, _| async { panic!("unexpected gap") },
    )
    .await
    .unwrap();
    assert_eq!(observed.try_recv().unwrap(), 11);
    assert_eq!(fast_states[0].cursor, 11);
    assert!(slow_frames.try_recv().is_err(), "slow sink remains blocked");
    assert!(slow.await.is_err());
    assert_eq!(slow_frames.try_recv().unwrap().kind, PushKind::SlowConsumer);
}

// A's delayed broadcast is released only AFTER both journal events reached
// the observer. The broadcast payload must never become a second delivery.
#[tokio::test]
async fn late_older_broadcast_after_delivery_does_not_duplicate() {
    let source = Source::new(vec![
        (10, page(&[10, 11], 11, 11, true)),
        (12, page(&[], 11, 11, true)),
    ]);
    let (tx, rx) = broadcast::channel(4);
    let repos = vec!["main".to_owned()];
    let mut states = vec![JournalDrain::new(9)];
    let mut receivers = [rx];
    let (out, mut observed) = mpsc::channel(4);
    let drain = JournalDrain::run(
        &source,
        &repos,
        &mut receivers,
        &mut states,
        false,
        |_, event| {
            out.try_send(event.commit_version).unwrap();
            std::future::ready(true)
        },
        |_, _| async { panic!("unexpected gap") },
    );
    tokio::pin!(drain);
    tokio::select! {
        result = &mut drain => panic!("idle drain terminated: {result:?}"),
        () = source.idle.notified() => {}
    }
    assert_eq!(observed.try_recv().unwrap(), 10);
    assert_eq!(observed.try_recv().unwrap(), 11);
    source
        .pages
        .lock()
        .unwrap()
        .push_back((12, Ok(page(&[], 11, 11, true))));
    tx.send(Arc::new(event(10))).unwrap();
    tokio::select! {
        result = &mut drain => panic!("idle drain terminated: {result:?}"),
        () = source.idle.notified() => {}
    }
    assert!(observed.try_recv().is_err());
    assert_eq!(source.reads.load(Ordering::Relaxed), 3);
}

// Pending completion for one repo is multiplexed, not awaited inline while
// another repo has safe history to deliver.
#[tokio::test]
async fn progress_wait_does_not_block_another_repository() {
    let mut source = Source::new(vec![
        (10, page(&[], 9, 9, true)),
        (21, page(&[21], 21, 21, true)),
        (10, page(&[], 9, 9, true)),
        (22, page(&[], 21, 21, true)),
        (10, page(&[11], 11, 11, true)),
        (12, page(&[], 11, 11, true)),
    ]);
    source.park_progress = true;
    let (tx_a, rx_a) = broadcast::channel(4);
    let (_tx_b, rx_b) = broadcast::channel(4);
    tx_a.send(Arc::new(event(11))).unwrap();
    let repos = vec!["a".to_owned(), "b".to_owned()];
    let mut states = vec![JournalDrain::new(9), JournalDrain::new(20)];
    let mut receivers = [rx_a, rx_b];
    let (out, mut observed) = mpsc::channel(4);
    let drain = JournalDrain::run(
        &source,
        &repos,
        &mut receivers,
        &mut states,
        true,
        |ri, event| {
            out.try_send((ri, event.commit_version)).unwrap();
            std::future::ready(true)
        },
        |_, _| async { panic!("unexpected gap") },
    );
    tokio::pin!(drain);
    tokio::select! {
        result = &mut drain => panic!("premature completion: {result:?}"),
        () = source.entered.notified() => {}
    }
    assert_eq!(observed.try_recv().unwrap(), (1, 21));
    assert!(observed.try_recv().is_err());
    source.release.notify_one();
    drain.await.unwrap();
    assert_eq!(observed.try_recv().unwrap(), (0, 11));
    assert!(observed.try_recv().is_err());
}

/// A stream that has to end: `a` at version 10, `b` at 22.
struct Ending(Source);

impl JournalSource for Ending {
    fn end_cut(&self, repo: &str) -> impl std::future::Future<Output = Option<u64>> + Send {
        std::future::ready(Some(if repo == "a" { 10 } else { 22 }))
    }

    async fn read(&self, repo: &str, from: u64) -> Result<BoundedJournalRead, String> {
        self.0.read(repo, from).await
    }

    async fn progress(&self, repo: &str, target: u64) -> Result<(), String> {
        self.0.progress(repo, target).await
    }
}

// Red when the first repository to reach its end ends the stream: `b` still has
// a page to deliver.
#[tokio::test]
async fn an_ending_stream_drains_every_repository_to_its_end() {
    let source = Ending(Source::new(vec![
        (10, page(&[10], 10, 10, true)),
        (21, page(&[21], 22, 22, true)),
        (11, page(&[], 10, 10, true)),
        (22, page(&[22], 22, 22, true)),
    ]));
    let (_tx_a, rx_a) = broadcast::channel(4);
    let (_tx_b, rx_b) = broadcast::channel(4);
    let repos = vec!["a".to_owned(), "b".to_owned()];
    let mut states = vec![JournalDrain::new(9), JournalDrain::new(20)];
    let (out, mut observed) = mpsc::channel(4);
    JournalDrain::run(
        &source,
        &repos,
        &mut [rx_a, rx_b],
        &mut states,
        false,
        |ri, event| {
            out.try_send((ri, event.commit_version)).unwrap();
            std::future::ready(true)
        },
        |_, _| async { panic!("unexpected gap") },
    )
    .await
    .unwrap();
    assert_eq!(observed.try_recv().unwrap(), (0, 10));
    assert_eq!(observed.try_recv().unwrap(), (1, 21));
    assert_eq!(observed.try_recv().unwrap(), (1, 22));
}

// Exercises the production target/filter/cache path on real journal pages,
// with 16 independent subscribers. A later matching event is the observable
// fence proving the intervening filtered event was processed, not just delayed.
#[tokio::test]
async fn many_real_bridges_reuse_filters_and_resume_inclusively() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", config).await.unwrap();
    let (resolver, scope) =
        super::bridge_snapshot_cut_tests::sub_scope(db.as_ref(), "test_db", &["_id", "group"])
            .await;
    let registry = Arc::new(SubscriptionRegistry::with_cap(32));
    let mut handles = Vec::new();
    let mut receivers = Vec::new();
    for id in 1..=16 {
        registry.try_reserve().unwrap();
        registry.reserve_pending(id);
        let (frames, mut observed) = mpsc::channel(16);
        let push: Arc<dyn PushSink> = Arc::new(SnapshotSink {
            entered: Notify::new(),
            released: AtomicBool::new(true),
            frames,
        });
        let source = if id % 2 == 0 {
            SourceBuilder::table("users")
                .filter(eq(resolver.as_ref(), "group", 7).expect("filter"))
                .build()
        } else {
            SourceBuilder::table("users").build()
        };
        handles.push(tokio::spawn(bridge_task(
            id,
            db.clone(),
            "test_db".to_owned(),
            vec![source],
            DeliverMode::Keys,
            Actor::System,
            push,
            None,
            true,
            BatchLimits::default(),
            registry.clone(),
        )));
        assert_eq!(observed.recv().await.unwrap().kind, PushKind::Ready);
        receivers.push(observed);
    }
    let mut versions = Vec::new();
    for (key, group) in [("a", 7), ("b", 8), ("c", 7)] {
        let mut write = Batch::new();
        write.scopes([scope.clone()]);
        write
            .try_insert(
                "row",
                insert("users").row(doc! {
                    "_id" => key,
                    "group" => group
                }),
                resolver.as_ref(),
            )
            .expect("insert builder");
        db.execute_as(Actor::System, "test_db", &write.build())
            .await
            .unwrap();
        versions.push(db.changelog_visible_floor("test_db", "main").await.unwrap());
    }
    for (index, receiver) in receivers.iter_mut().enumerate() {
        let expected = if index % 2 == 1 {
            vec![versions[0], versions[2]]
        } else {
            versions.clone()
        };
        for (offset, version) in expected.into_iter().enumerate() {
            let frame = receiver.recv().await.unwrap();
            assert_eq!(frame.kind, PushKind::Event);
            assert_eq!(keys_commit_version(&frame), version);
            assert_eq!(frame.seq, u64::try_from(offset).unwrap() + 1);
        }
    }
    // Both zero (all journal history) and a positive inclusive boundary must
    // replay already-present history without needing another payload hint.
    for (id, from, expected) in [
        (17, 0, versions.as_slice()),
        (18, versions[1], &versions[1..]),
    ] {
        registry.try_reserve().unwrap();
        registry.reserve_pending(id);
        let (frames, mut observed) = mpsc::channel(16);
        let push: Arc<dyn PushSink> = Arc::new(SnapshotSink {
            entered: Notify::new(),
            released: AtomicBool::new(true),
            frames,
        });
        handles.push(tokio::spawn(bridge_task(
            id,
            db.clone(),
            "test_db".to_owned(),
            vec![SourceBuilder::table("users").build()],
            DeliverMode::Keys,
            Actor::System,
            push,
            Some(from),
            false,
            BatchLimits::default(),
            registry.clone(),
        )));
        for version in expected {
            let frame = observed.recv().await.unwrap();
            assert_eq!(keys_commit_version(&frame), *version);
        }
    }
    for handle in handles {
        handle.abort();
        assert!(handle.await.unwrap_err().is_cancelled());
    }
    assert_eq!(registry.count(), 0);
}
