//! Exact snapshot/journal cut regressions; all interleavings use an explicit hook.

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use shamir_collections::THasher;
use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
use shamir_connect::server::conn_services::{ConnectionServices, PushRejected, PushSink};
use shamir_db::access::{Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::filter::eq;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::{BatchLimits, BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::{QueryRecord, QueryResult};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::preflight::BodyCodec;
use tokio::sync::{mpsc, Notify};

use crate::db_handler::subscribe_handler::activate_subscriptions;
use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::deliver_cache::{deliver_cache_evict_up_to, deliver_cache_get};
use crate::subscriptions::payload::hex_encode;
use crate::subscriptions::registry::SubscriptionRegistry;

/// (table, hex of the record's 16-byte RecordId) for every row a helper
/// write committed — the journal payload key form for that record.
type WrittenKeys = std::collections::BTreeMap<(String, String), String>;

/// Record id of the alias's inserted row (`"user"` → table `"users"`).
fn table_of_alias(alias: &str) -> &'static str {
    match alias {
        "user" => "users",
        "other" => "other",
        _ => panic!("unknown write alias {alias}"),
    }
}

pub(crate) struct Hook {
    pub(crate) stage: u8,
    pub(crate) cut: AtomicU64,
    pub(crate) entered: Notify,
    pub(crate) release: Notify,
}

impl Hook {
    pub(crate) fn new(stage: u8) -> Self {
        Self {
            stage,
            cut: AtomicU64::new(0),
            entered: Notify::new(),
            release: Notify::new(),
        }
    }
}

tokio::task_local! {
    pub(crate) static HOOK: Arc<Hook>;
}

// Task-local, so unrelated bridges and parallel tests cannot consume the hook.
// cancel-safe: yes — terminal cancellation abandons only test observation.
pub(crate) async fn pause(stage: u8, cut: u64) {
    let hook = HOOK.try_with(Arc::clone).ok();
    if let Some(hook) = hook {
        if hook.stage == stage {
            hook.cut.store(cut, Ordering::Release);
            hook.entered.notify_one();
            hook.release.notified().await;
        }
    }
}

struct Sink(mpsc::Sender<PushEnvelope>);

impl PushSink for Sink {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        self.0
            .try_send(rmp_serde::from_slice(&frame).unwrap())
            .map_err(|_| PushRejected)
    }
}

#[derive(Debug, serde::Deserialize)]
struct Row {
    table: String,
    op: String,
    key: QueryValue,
    // Numeric payloads encode fields in DECLARATION order; this struct must
    // mirror the payload structs (`EventData` / `SnapshotEvent`: `value`
    // before `commit_version`) or the numeric decode shifts every field.
    value: Option<QueryValue>,
    commit_version: u64,
}

#[derive(Debug, serde::Deserialize)]
struct KeysRow {
    table: String,
    op: String,
    key: QueryValue,
    commit_version: u64,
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

fn row(frame: &PushEnvelope) -> Row {
    assert_eq!(frame.push, PushKind::Event);
    let bytes = frame.data.as_deref().unwrap();
    let mut row: Row = rmp_serde::from_slice(bytes).unwrap();
    row.key = decode_storage_key(bytes, &row.key);
    row
}

fn assert_payload(
    frame: &PushEnvelope,
    codec: BodyCodec,
    deliver: &DeliverMode,
    version: u64,
    expected_key: &str,
) {
    match deliver {
        DeliverMode::Records => {
            let mut row: Row = match codec {
                BodyCodec::Named => rmp_serde::from_slice(frame.data.as_deref().unwrap()).unwrap(),
                BodyCodec::Numeric => wire_decode(frame.data.as_deref().unwrap()).unwrap(),
            };
            row.key = decode_storage_key(frame.data.as_deref().unwrap(), &row.key);
            assert_eq!(row.table, "users");
            assert_eq!(row.commit_version, version);
            // The history frame replays the seed journal change: the key is
            // the hex of that record's 16-byte RecordId, captured from the
            // write response the test itself performed.
            assert_eq!(row.key, QueryValue::Str(expected_key.to_owned()));
            assert_eq!(
                row.value.unwrap().get("_id"),
                Some(&QueryValue::Str("seed".into()))
            );
        }
        DeliverMode::Keys => {
            let mut row: KeysRow = match codec {
                BodyCodec::Named => rmp_serde::from_slice(frame.data.as_deref().unwrap()).unwrap(),
                BodyCodec::Numeric => wire_decode(frame.data.as_deref().unwrap()).unwrap(),
            };
            row.key = decode_storage_key(frame.data.as_deref().unwrap(), &row.key);
            assert_eq!(row.table, "users");
            assert_eq!(row.op, "put");
            // Same journal-key form: exact hex of the seed record's id.
            assert_eq!(row.key, QueryValue::Str(expected_key.to_owned()));
            assert_eq!(row.commit_version, version);
        }
        _ => panic!("cache codec test only exercises Records and Keys"),
    }
}

async fn database_named(name: &str) -> Arc<ShamirDb> {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db(name).await.expect("create_db");
    let config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("other"));
    db.add_repo(name, config).await.unwrap();
    for path in [
        ResourcePath::database(name),
        ResourcePath::store(name, "main"),
        ResourcePath::table(name, "main", "users"),
        ResourcePath::table(name, "main", "other"),
    ] {
        db.set_resource_meta(&path, &ResourceMeta::open())
            .await
            .unwrap();
    }
    db
}

async fn database() -> Arc<ShamirDb> {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("users"))
            .add_table(TableConfig::new("other")),
    )
    .await
    .unwrap();
    // Fresh catalogues are creator-private (0o700), not ResourceMeta::default().
    // Open the ancestors and source tables explicitly for the user-actor tests.
    for path in [
        ResourcePath::database("test_db"),
        ResourcePath::store("test_db", "main"),
        ResourcePath::table("test_db", "main", "users"),
        ResourcePath::table("test_db", "main", "other"),
    ] {
        db.set_resource_meta(&path, &ResourceMeta::open())
            .await
            .unwrap();
    }
    db
}

async fn write_to(db: &ShamirDb, db_name: &str, key: &str, both: bool) -> WrittenKeys {
    let mut batch = Batch::new();
    batch.transactional();
    batch.insert(
        "user",
        insert("users").row(doc! {
            "_id" => key,
            "group" => 7
        }),
    );
    if both {
        batch.insert(
            "other",
            insert("other").row(doc! {
                "_id" => key
            }),
        );
    }
    let response = db
        .execute_as(Actor::System, db_name, &batch.build())
        .await
        .unwrap();
    written_keys(&response, key)
}

/// Collect (table, hex RecordId) for every inserted row in a write response.
fn written_keys(response: &BatchResponse, key: &str) -> WrittenKeys {
    let mut out = WrittenKeys::new();
    for alias in ["user", "other"] {
        let Some(result) = response.results.get(alias) else {
            continue;
        };
        let Some(QueryRecord::Inserted(record)) = result.records.first() else {
            continue;
        };
        let Some(id) = &record.id else {
            continue;
        };
        out.insert(
            (table_of_alias(alias).to_owned(), key.to_owned()),
            hex_encode(id.as_bytes()),
        );
    }
    out
}

fn make_subscribe_batch(deliver: DeliverMode, initial: bool) -> BatchRequest {
    let mut batch = Batch::new();
    batch.subscribe(
        "watch",
        shamir_query_builder::batch::subscribe::Subscribe::table("users").build(),
    );
    let mut request = batch.build();
    if let Some(entry) = request.queries.get_mut("watch") {
        if let BatchOp::Subscribe(op) = &mut entry.op {
            op.deliver = deliver;
            op.initial = initial;
        }
    }
    request
}

async fn write(db: Arc<ShamirDb>, key: &str, both: bool) -> WrittenKeys {
    let mut batch = Batch::new();
    batch.transactional();
    batch.insert(
        "user",
        insert("users").row(doc! {
            "_id" => key,
            "group" => 7
        }),
    );
    if both {
        batch.insert(
            "other",
            insert("other").row(doc! {
                "_id" => key
            }),
        );
    }
    let response = db
        .execute_as(Actor::System, "test_db", &batch.build())
        .await
        .unwrap();
    written_keys(&response, key)
}

// stage 0 commits after activation W but before S: old code replays the row.
// stage 1 commits after S but before any read: old code snapshots AND replays it.
// stage 2 commits between targets: old code sees the new row in only target two.
async fn interleaving(stage: u8, resume: bool) {
    let db = database().await;
    let mut written: WrittenKeys = write(db.clone(), "seed", true).await;
    let old = db.changelog_visible_floor("test_db", "main").await.unwrap();
    let gate = db
        .get_db("test_db")
        .unwrap()
        .get_repo("main")
        .unwrap()
        .tx_gate()
        .await
        .unwrap();
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(32);
    let hook = Arc::new(Hook {
        stage,
        cut: AtomicU64::new(0),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let mut bridge = Box::pin(HOOK.scope(
        hook.clone(),
        bridge_task(
            1,
            db.clone(),
            "test_db".to_owned(),
            vec![
                SourceBuilder::table("users").build(),
                SourceBuilder::table("other").build(),
            ],
            DeliverMode::Records,
            Actor::System,
            Arc::new(Sink(frames)),
            resume.then_some(old),
            true,
            BatchLimits::default(),
            registry.clone(),
            BodyCodec::Named,
        ),
    ));
    tokio::select! {
        () = &mut bridge => panic!("bridge exited before hook"),
        () = hook.entered.notified() => {}
    }
    if stage != 0 {
        assert!(
            !gate.active_snapshots_empty(),
            "snapshot must remain pinned"
        );
        assert_eq!(hook.cut.load(Ordering::Acquire), old);
    }
    // Spawn rather than awaiting a committer inline while a lower version may park.
    let writer_db = db.clone();
    let writer = tokio::spawn(async move { write(writer_db, "during", true).await });
    written.extend(writer.await.unwrap());
    let during = db.changelog_visible_floor("test_db", "main").await.unwrap();
    assert!(during > old);
    hook.release.notify_one();
    let mut all = Vec::new();
    loop {
        let frame = tokio::select! {
            biased;
            frame = observed.recv() => frame.unwrap(),
            () = &mut bridge => panic!("bridge exited before Ready"),
        };
        let ready = frame.push == PushKind::Ready;
        all.push(frame);
        if ready {
            break;
        }
    }
    assert!(
        gate.active_snapshots_empty(),
        "successful snapshot releases pin",
    );
    if stage != 0 {
        for _ in 0..2 {
            all.push(tokio::select! {
                biased;
                frame = observed.recv() => frame.unwrap(),
                () = &mut bridge => panic!("bridge exited before live events"),
            });
        }
    }
    // An observable later transaction fences off any replay of <= S.
    written.extend(write(db.clone(), "fence", false).await);
    all.push(tokio::select! {
        biased;
        frame = observed.recv() => frame.unwrap(),
        () = &mut bridge => panic!("bridge exited before fence"),
    });
    let versions: Vec<_> = all
        .iter()
        .filter(|f| f.push == PushKind::Event)
        .map(|f| row(f).commit_version)
        .collect();
    let mut expected = if resume { vec![old, old] } else { Vec::new() };
    expected.extend(if stage == 0 {
        vec![0, 0, 0, 0]
    } else {
        vec![0, 0, during, during]
    });
    let fence = db.changelog_visible_floor("test_db", "main").await.unwrap();
    expected.push(fence);
    assert_eq!(versions, expected);
    assert_eq!(
        all.iter().position(|f| f.push == PushKind::Ready),
        Some(if resume || stage == 0 { 4 } else { 2 }),
    );
    let tables: Vec<_> = all
        .iter()
        .filter(|f| f.push == PushKind::Event)
        .map(|f| row(f).table)
        .collect();
    assert_eq!(
        tables.iter().filter(|t| *t == "other").count(),
        if resume { 3 } else { 2 },
    );
    // Check row identities as well as counts/versions: a repeated seed cannot
    // stand in for the concurrent row, and neither target can read past S.
    let mut identities: Vec<_> = all
        .iter()
        .filter(|frame| frame.push == PushKind::Event)
        .map(|frame| {
            let payload = row(frame);
            assert_eq!(payload.op, "put");
            let value = payload.value.expect("Records delivery includes the row");
            let Some(QueryValue::Str(key)) = value.get("_id") else {
                panic!("row must contain its string _id");
            };
            // Snapshot rows (commit_version 0) carry the record `_id`;
            // journal rows carry the exact hex of that record's 16-byte
            // RecordId, captured from the write responses above.
            let expected_key = if payload.commit_version == 0 {
                QueryValue::Str(key.clone())
            } else {
                let hex = written
                    .get(&(payload.table.clone(), key.clone()))
                    .unwrap_or_else(|| {
                        panic!("journal row for a record the test did not write: {key:?}")
                    });
                QueryValue::Str(hex.clone())
            };
            assert_eq!(payload.key, expected_key);
            (payload.table, key.clone(), payload.commit_version)
        })
        .collect();
    let mut expected_identities = Vec::new();
    for table in ["users", "other"] {
        if resume {
            expected_identities.push((table.to_owned(), "seed".to_owned(), old));
        }
        expected_identities.push((table.to_owned(), "seed".to_owned(), 0));
        expected_identities.push((
            table.to_owned(),
            "during".to_owned(),
            if stage == 0 { 0 } else { during },
        ));
    }
    expected_identities.push(("users".to_owned(), "fence".to_owned(), fence));
    identities.sort();
    expected_identities.sort();
    assert_eq!(identities, expected_identities);
    // Poll once to drain already available work; no wall-clock waiting.
    assert!((&mut bridge).now_or_never().is_none());
    assert!(observed.try_recv().is_err(), "no duplicate suffix");
    drop(bridge);
    assert_eq!(registry.count(), 0);
    assert!(gate.active_snapshots_empty());
}

#[tokio::test]
async fn committed_through_s_is_snapshot_only() {
    interleaving(0, false).await;
}

#[tokio::test]
async fn committed_after_s_is_journal_only() {
    interleaving(1, false).await;
}

#[tokio::test]
async fn two_targets_share_s() {
    interleaving(2, false).await;
}

#[tokio::test]
async fn resume_precedes_snapshot_ready_and_live() {
    interleaving(1, true).await;
}

// Failed activation emits no frame; post-activation self-exits emit Closed.
#[tokio::test]
async fn snapshot_failure_closes_without_ready_and_releases_pin() {
    for missing in [false, true] {
        let db = database().await;
        let gate = db
            .get_db("test_db")
            .unwrap()
            .get_repo("main")
            .unwrap()
            .tx_gate()
            .await
            .unwrap();
        let registry = Arc::new(SubscriptionRegistry::new());
        registry.try_reserve().unwrap();
        registry.reserve_pending(1);
        let (frames, mut observed) = mpsc::channel(8);
        let limits = if missing {
            BatchLimits::default()
        } else {
            BatchLimits {
                max_queries: 0,
                ..BatchLimits::default()
            }
        };
        let mut bridge = Box::pin(bridge_task(
            1,
            db,
            "test_db".to_owned(),
            vec![SourceBuilder::table(if missing { "missing" } else { "users" }).build()],
            DeliverMode::Records,
            Actor::System,
            Arc::new(Sink(frames)),
            None,
            true,
            limits,
            registry.clone(),
            BodyCodec::Named,
        ));
        let terminal = tokio::select! {
            biased;
            frame = observed.recv() => frame,
            () = &mut bridge => observed.try_recv().ok(),
        };
        if missing {
            // An unavailable source fails the activation whole: nothing is
            // pushed, neither `Ready` nor `Closed` for the failed id.
            assert!(terminal.is_none(), "no frame for a failed activation");
        } else {
            let terminal = terminal.expect("a snapshot failure closes the stream");
            assert_eq!(terminal.push, PushKind::Closed);
        }
        // The Closed enqueue happens in the bridge's final synchronous poll.
        drop(bridge);
        assert!(observed.try_recv().is_err());
        assert!(gate.active_snapshots_empty());
        assert_eq!(registry.count(), 0);
    }
}

// Codec-provenance oracle: two concurrent bridges over one journal version,
// one per codec, in either cache fill order. Each subscriber must decode its
// OWN payload from the shared deliver cache; the payloads must differ; and
// eviction between the two orders must not merge the codec entries. Grant,
// ack and live routing are asserted on the handler activation path (which
// production still gates to Named until numeric push is opted in).
async fn bridge_codec_pair(fill_numeric_first: bool, deliver: DeliverMode, db_name: &str) {
    let db = database_named(db_name).await;
    let written = write_to(&db, db_name, "seed", false).await;
    let seed_hex = written
        .get(&("users".to_owned(), "seed".to_owned()))
        .expect("seed insert returned its record id")
        .clone();
    let version = db.changelog_visible_floor(db_name, "main").await.unwrap();
    let db_id = Arc::as_ptr(&db) as u64;
    let mut hasher = THasher::default().build_hasher();
    db_id.hash(&mut hasher);
    db_name.hash(&mut hasher);
    let cache_db_id = hasher.finish();
    let order: Vec<(u64, BodyCodec)> = if fill_numeric_first {
        vec![(1, BodyCodec::Numeric), (2, BodyCodec::Named)]
    } else {
        vec![(1, BodyCodec::Named), (2, BodyCodec::Numeric)]
    };
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    let mut cache_receivers = Vec::new();
    for (id, codec) in order {
        registry.try_reserve().unwrap();
        registry.reserve_pending(id);
        let (frames, mut observed) = mpsc::channel(8);
        let handle = tokio::spawn(bridge_task(
            id,
            Arc::clone(&db),
            db_name.to_owned(),
            vec![SourceBuilder::table("users").build()],
            deliver.clone(),
            Actor::System,
            Arc::new(Sink(frames)),
            Some(version),
            false,
            BatchLimits::default(),
            Arc::clone(&registry),
            codec,
        ));
        let event = tokio::time::timeout(Duration::from_secs(5), observed.recv())
            .await
            .expect("history delivery deadline")
            .expect("history event");
        assert_eq!(event.push, PushKind::Event);
        assert_eq!(event.sub, id);
        assert_eq!(event.seq, 0);
        assert_payload(&event, codec, &deliver, version, &seed_hex);
        let mode = if matches!(deliver, DeliverMode::Records) {
            0
        } else {
            1
        };
        let cached = deliver_cache_get(cache_db_id, "main", version, 0, mode, codec)
            .expect("cache stores the codec-specific payload");
        assert_eq!(cached.as_slice(), event.data.as_deref().unwrap());
        let other_codec = match codec {
            BodyCodec::Named => BodyCodec::Numeric,
            BodyCodec::Numeric => BodyCodec::Named,
        };
        if cache_receivers.is_empty() {
            assert!(
                deliver_cache_get(cache_db_id, "main", version, 0, mode, other_codec).is_none()
            );
        } else {
            let earlier = deliver_cache_get(cache_db_id, "main", version, 0, mode, other_codec)
                .expect("previous subscriber's payload is independently cached");
            assert_ne!(earlier.as_slice(), cached.as_slice());
        }
        cache_receivers.push((handle, observed));
    }
    for (handle, _) in cache_receivers {
        handle.abort();
        assert!(handle.await.unwrap_err().is_cancelled());
    }
    assert_eq!(registry.count(), 0);
    // Evict between the two fill orders so the second order cannot pass by
    // reading the first order's cache leftovers.
    deliver_cache_evict_up_to(u64::MAX);
    let registry = Arc::new(SubscriptionRegistry::with_cap(4));
    let (frames, mut observed) = mpsc::channel(8);
    let conn = ConnectionServices {
        conn_id: 7,
        push: Some(Arc::new(Sink(frames)) as Arc<dyn PushSink>),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    let batch = make_subscribe_batch(deliver.clone(), false);
    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    response.results.insert(
        "watch".to_owned(),
        QueryResult::with_value(QueryValue::Map(new_map())),
    );
    // `activate_subscriptions` returns a FAILURE flag (true = failed) — the
    // same bool `repo_admin/execute.rs` consumes; success must return false.
    assert!(
        !activate_subscriptions(
            &conn,
            &db,
            db_name,
            &batch,
            &mut response,
            Actor::System,
            BodyCodec::Named,
        )
        .await,
        "activation with a push channel must grant the subscription",
    );
    let grant = response.results["watch"]
        .value
        .as_ref()
        .and_then(|value| value.get("sub"))
        .cloned();
    let grant_id = match grant {
        Some(QueryValue::Int(value)) => u64::try_from(value).unwrap(),
        other => panic!("grant acknowledgement missing subscription id: {other:?}"),
    };
    assert_eq!(registry.count(), 1);
    let mut live_row = Batch::new();
    live_row.insert("reactive", insert("users").row(doc! { "_id" => "live" }));
    let live_response = db
        .execute_as(Actor::System, db_name, &live_row.build())
        .await
        .unwrap();
    // The journal key of a live row is the hex of its 16-byte `RecordId`.
    let live_key_hex = match live_response.results["reactive"].records.first() {
        Some(QueryRecord::Inserted(record)) => hex_encode(
            record
                .id
                .as_ref()
                .expect("the live insert reports its record id")
                .as_bytes(),
        ),
        other => panic!("the live insert must report an inserted record: {other:?}"),
    };
    let event = tokio::time::timeout(Duration::from_secs(5), observed.recv())
        .await
        .expect("live delivery deadline")
        .expect("live event after the grant");
    assert_eq!(event.push, PushKind::Event);
    assert_eq!(event.sub, grant_id);
    match deliver {
        DeliverMode::Records => {
            let live = row(&event);
            assert_eq!(live.table, "users");
            assert_eq!(
                live.value.as_ref().and_then(|v| v.get("_id")),
                Some(&QueryValue::Str("live".into()))
            );
            assert!(live.commit_version > version);
        }
        DeliverMode::Keys => {
            let live: KeysRow = rmp_serde::from_slice(event.data.as_deref().unwrap()).unwrap();
            assert_eq!(live.table, "users");
            assert_eq!(live.key, QueryValue::Str(live_key_hex));
            assert!(live.commit_version > version);
        }
        _ => panic!("activation oracle only exercises Records and Keys"),
    }
    // Closing the connection must release the subscription slot (cleanup).
    registry.close_all();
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
        "closed connection must release the subscription slot"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_named_and_numeric_bridges_decode_records_and_keys() {
    bridge_codec_pair(false, DeliverMode::Records, "codec_named_records").await;
    bridge_codec_pair(false, DeliverMode::Keys, "codec_named_keys").await;
    bridge_codec_pair(true, DeliverMode::Records, "codec_numeric_records").await;
    bridge_codec_pair(true, DeliverMode::Keys, "codec_numeric_keys").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_numeric_and_named_bridges_decode_keys_and_records_reverse_order() {
    bridge_codec_pair(true, DeliverMode::Records, "codec_reverse_records").await;
    bridge_codec_pair(true, DeliverMode::Keys, "codec_reverse_keys").await;
}

// Compatibility control: snapshot filters and authorization still apply.
#[tokio::test]
async fn snapshot_preserves_actor_filters_and_authorization() {
    let db = database().await;
    write(db.clone(), "allowed", true).await;
    let mut batch = Batch::new();
    batch.insert(
        "row",
        insert("users").row(doc! {
            "_id" => "filtered",
            "group" => 8
        }),
    );
    db.execute_as(Actor::System, "test_db", &batch.build())
        .await
        .unwrap();
    db.set_resource_meta(
        &ResourcePath::table("test_db", "main", "other"),
        &ResourceMeta {
            owner: Actor::User(999),
            group: None,
            mode: 0o700,
        },
    )
    .await
    .unwrap();
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(8);
    let mut bridge = Box::pin(bridge_task(
        1,
        db,
        "test_db".to_owned(),
        vec![SourceBuilder::table("users").filter(eq("group", 7)).build()],
        DeliverMode::Records,
        Actor::User(42),
        Arc::new(Sink(frames)),
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
        BodyCodec::Named,
    ));
    let snapshot = tokio::select! {
        biased;
        frame = observed.recv() => frame.unwrap(),
        () = &mut bridge => panic!("authorized snapshot terminated"),
    };
    let payload = row(&snapshot);
    assert_eq!(payload.table, "users");
    assert_eq!(payload.commit_version, 0);
    assert_eq!(
        payload.value.unwrap().get("_id"),
        Some(&QueryValue::Str("allowed".into())),
    );
    let ready = tokio::select! {
        biased;
        frame = observed.recv() => frame.unwrap(),
        () = &mut bridge => panic!("authorized snapshot terminated"),
    };
    assert_eq!(ready.push, PushKind::Ready);
    assert_eq!(ready.seq, 1);
    drop(bridge);
    assert_eq!(registry.count(), 0);
}

#[tokio::test]
async fn missing_source_activation_emits_no_frame_or_grant() {
    let db = database().await;
    write(db.clone(), "allowed", true).await;
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(8);
    let bridge = Box::pin(bridge_task(
        1,
        db,
        "test_db".to_owned(),
        vec![
            SourceBuilder::table("users").build(),
            SourceBuilder::table("activation_missing").build(),
        ],
        DeliverMode::Records,
        Actor::User(42),
        Arc::new(Sink(frames)),
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
        BodyCodec::Named,
    ));
    bridge.await;
    assert!(
        observed.try_recv().is_err(),
        "failed activation must emit neither a grant (Ready) nor Closed"
    );
    assert_eq!(registry.count(), 0);
}

#[tokio::test]
async fn snapshot_reauthorizes_reads_as_subscriber() {
    let db = database().await;
    write(db.clone(), "private", false).await;
    let gate = db
        .get_db("test_db")
        .unwrap()
        .get_repo("main")
        .unwrap()
        .tx_gate()
        .await
        .unwrap();
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(8);
    let hook = Arc::new(Hook {
        stage: 1,
        cut: AtomicU64::new(0),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let mut bridge = Box::pin(HOOK.scope(
        hook.clone(),
        bridge_task(
            1,
            db.clone(),
            "test_db".to_owned(),
            vec![SourceBuilder::table("users").build()],
            DeliverMode::Records,
            Actor::User(42),
            Arc::new(Sink(frames)),
            None,
            true,
            BatchLimits::default(),
            registry.clone(),
            BodyCodec::Named,
        ),
    ));
    tokio::select! {
        () = &mut bridge => panic!("bridge exited before snapshot begin"),
        () = hook.entered.notified() => {}
    }
    db.set_resource_meta(
        &ResourcePath::table("test_db", "main", "users"),
        &ResourceMeta {
            owner: Actor::User(999),
            group: None,
            mode: 0o700,
        },
    )
    .await
    .unwrap();
    hook.release.notify_one();
    let terminal = tokio::select! {
        biased;
        frame = observed.recv() => frame.unwrap(),
        () = &mut bridge => observed.try_recv().unwrap(),
    };
    assert_eq!(terminal.push, PushKind::Closed);
    drop(bridge);
    assert!(gate.active_snapshots_empty());
    assert_eq!(registry.count(), 0);
    assert!(observed.try_recv().is_err());
}

#[tokio::test]
async fn cancellation_during_snapshot_releases_pin_and_registry() {
    let db = database().await;
    let gate = db
        .get_db("test_db")
        .unwrap()
        .get_repo("main")
        .unwrap()
        .tx_gate()
        .await
        .unwrap();
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(1);
    let (frames, mut observed) = mpsc::channel(8);
    let hook = Arc::new(Hook {
        stage: 1,
        cut: AtomicU64::new(0),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let mut bridge = Box::pin(HOOK.scope(
        hook.clone(),
        bridge_task(
            1,
            db,
            "test_db".to_owned(),
            vec![SourceBuilder::table("users").build()],
            DeliverMode::Records,
            Actor::System,
            Arc::new(Sink(frames)),
            None,
            true,
            BatchLimits::default(),
            registry.clone(),
            BodyCodec::Named,
        ),
    ));
    tokio::select! {
        () = &mut bridge => panic!("bridge exited before snapshot begin"),
        () = hook.entered.notified() => {}
    }
    assert!(!gate.active_snapshots_empty());
    drop(bridge);
    assert!(gate.active_snapshots_empty());
    assert_eq!(registry.count(), 0);
    assert!(observed.try_recv().is_err());
}
