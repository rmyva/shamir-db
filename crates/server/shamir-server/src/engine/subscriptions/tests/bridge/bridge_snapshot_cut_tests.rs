//! Exact snapshot/journal cut regressions; all interleavings use explicit hooks.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use futures_util::FutureExt;
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::access::{Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::filter::eq;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::{BatchLimits, BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::QueryRecord;
use shamir_query_types::read::{OpSlot, ScopeTable};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionPush,
};
use shamir_query_types::write::DVal;
use tokio::sync::{mpsc, Notify};

use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::registry::SubscriptionRegistry;
use crate::subscriptions::tests::payload::payload_numeric_tests::op_str;

/// (table, record storage-key bytes) for every row a helper write committed —
/// the shared snapshot and journal payload key form for that record.
pub(super) type WrittenKeys = std::collections::BTreeMap<(String, String), Vec<u8>>;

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

pub(super) struct Sink(pub(super) mpsc::Sender<SubscriptionPush>);

impl PushSink for Sink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).unwrap();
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

#[derive(Debug)]
pub(super) struct Row {
    pub(super) table: String,
    pub(super) op: String,
    pub(super) key: QueryValue,
    pub(super) value: Option<QueryValue>,
    pub(super) commit_version: u64,
}

#[derive(Debug)]
pub(super) struct KeysRow {
    pub(super) table: String,
    pub(super) op: String,
    pub(super) key: QueryValue,
    pub(super) commit_version: u64,
}

pub(super) fn row(frame: &SubscriptionPush) -> Row {
    assert_eq!(frame.kind, PushKind::Event);
    let bytes = frame.data.as_deref().unwrap();
    numeric_row(bytes)
}

#[rustfmt::skip]
fn numeric_row(bytes: &[u8]) -> Row {
    let SubscriptionData::Records(record) = decode_subscription_data(bytes).unwrap() else {
        panic!("numeric records payload must be the tagged Records variant");
    };
    Row {
        table: record.table,
        op: op_str(record.op),
        key: dval_to_qv(&record.key),
        value: record.value.as_ref().map(dval_to_qv),
        commit_version: record.commit_version,
    }
}

#[rustfmt::skip]
fn numeric_keys_row(bytes: &[u8]) -> KeysRow {
    let SubscriptionData::Keys(record) = decode_subscription_data(bytes).unwrap() else {
        panic!("numeric keys payload must be the tagged Keys variant");
    };
    KeysRow {
        table: record.table,
        op: op_str(record.op),
        key: dval_to_qv(&record.key),
        commit_version: record.commit_version,
    }
}

pub(super) fn assert_payload(
    frame: &SubscriptionPush,
    deliver: &DeliverMode,
    version: u64,
    expected_key_bytes: &[u8],
) {
    let bytes = frame.data.as_deref().unwrap();
    match deliver {
        DeliverMode::Records => {
            let row = numeric_row(bytes);
            assert_eq!(row.table, "users");
            assert_eq!(row.commit_version, version);
            // The history frame replays the seed journal change: the key is
            // the seed record's actual 16-byte storage key as binary.
            assert_eq!(row.key, QueryValue::Bin(expected_key_bytes.to_vec()));
            assert_eq!(
                row.value.unwrap().get("_id"),
                Some(&QueryValue::Str("seed".into()))
            );
        }
        DeliverMode::Keys => {
            let row = numeric_keys_row(bytes);
            assert_eq!(row.table, "users");
            assert_eq!(row.op, "put");
            // Same storage-key identity: the seed record's 16-byte id bytes.
            assert_eq!(row.key, QueryValue::Bin(expected_key_bytes.to_vec()));
            assert_eq!(row.commit_version, version);
        }
        _ => panic!("cache test only exercises Records and Keys"),
    }
}

/// Numeric `DVal` → named `QueryValue` for the shared row oracles. Field-id
/// map keys fold through the canonical `_id` = 1 mapping (the only key these
/// payloads carry); everything else keeps its named scalar form.
pub(super) fn dval_to_qv(value: &DVal) -> QueryValue {
    match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Uint(v) => QueryValue::Int(*v as i64),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(items.iter().map(dval_to_qv).collect()),
        DVal::Map(map) => {
            let mut out = shamir_db::types::common::new_map();
            for (id, item) in map {
                let name = if id.get() == 1 {
                    "_id".to_string()
                } else {
                    format!("f{}", id.get())
                };
                out.insert(name, dval_to_qv(item));
            }
            QueryValue::Map(out)
        }
        _ => QueryValue::Null,
    }
}

/// Live dictionary resolver and scope fence for the fixture repo, built the
/// public write-admission way.
pub(super) async fn sub_scope(
    db: &ShamirDb,
    db_name: &str,
    fields: &[&str],
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::FieldId;
    let database = db.get_db(db_name).expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("nonzero field id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    (
        std::rc::Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

pub(super) async fn database_named(name: &str) -> Arc<ShamirDb> {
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

pub(crate) async fn database() -> Arc<ShamirDb> {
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

pub(super) async fn write_to(db: &ShamirDb, db_name: &str, key: &str, both: bool) -> WrittenKeys {
    let (resolver, scope) = sub_scope(db, db_name, &["_id", "group"]).await;
    let mut batch = Batch::new();
    batch.transactional();
    batch.scopes([scope]);
    batch
        .try_insert(
            "user",
            insert("users").row(doc! {
                "_id" => key,
                "group" => 7
            }),
            resolver.as_ref(),
        )
        .expect("insert builder");
    if both {
        batch
            .try_insert(
                "other",
                insert("other").row(doc! {
                    "_id" => key
                }),
                resolver.as_ref(),
            )
            .expect("insert builder");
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
    for (slot, table) in [(0u64, "users"), (1u64, "other")] {
        let Some(result) = response.results.get(&OpSlot(slot)) else {
            continue;
        };
        let id = match result.records.first() {
            // Numeric DML rows arrive as tag-22 map rows carrying the id;
            // the in-memory producer may still carry `Inserted`.
            Some(QueryRecord::Full(_, Some(id))) => id,
            Some(QueryRecord::Inserted(record)) => match &record.id {
                Some(id) => id,
                None => continue,
            },
            _ => continue,
        };
        out.insert((table.to_owned(), key.to_owned()), id.as_bytes().to_vec());
    }
    out
}

pub(super) fn make_subscribe_batch(deliver: DeliverMode, initial: bool) -> BatchRequest {
    let mut batch = Batch::new();
    batch.subscribe(
        "watch",
        shamir_query_builder::batch::subscribe::Subscribe::table("users").build(),
    );
    let mut request = batch.build();
    if let Some(entry) = request.queries.get_mut(&OpSlot(0)) {
        if let BatchOp::Subscribe(op) = &mut entry.op {
            op.deliver = deliver;
            op.initial = initial;
        }
    }
    request
}

pub(crate) async fn write(db: Arc<ShamirDb>, key: &str, both: bool) -> WrittenKeys {
    // The resolver is a test-local Rc: build the batch inside this block so
    // it is dropped before the await and the future stays Send.
    let request = {
        let (resolver, scope) = sub_scope(db.as_ref(), "test_db", &["_id", "group"]).await;
        let mut batch = Batch::new();
        batch.transactional();
        batch.scopes([scope]);
        batch
            .try_insert(
                "user",
                insert("users").row(doc! {
                    "_id" => key,
                    "group" => 7
                }),
                resolver.as_ref(),
            )
            .expect("insert builder");
        if both {
            batch
                .try_insert(
                    "other",
                    insert("other").row(doc! {
                        "_id" => key
                    }),
                    resolver.as_ref(),
                )
                .expect("insert builder");
        }
        batch.build()
    };
    let response = db
        .execute_as(Actor::System, "test_db", &request)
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
        let ready = frame.kind == PushKind::Ready;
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
        .filter(|f| f.kind == PushKind::Event)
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
        all.iter().position(|f| f.kind == PushKind::Ready),
        Some(if resume || stage == 0 { 4 } else { 2 }),
    );
    let tables: Vec<_> = all
        .iter()
        .filter(|f| f.kind == PushKind::Event)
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
        .filter(|frame| frame.kind == PushKind::Event)
        .map(|frame| {
            let payload = row(frame);
            assert_eq!(payload.op, "put");
            let value = payload.value.expect("Records delivery includes the row");
            let Some(QueryValue::Str(key)) = value.get("_id") else {
                panic!("row must contain its string _id");
            };
            // Snapshot rows (commit_version 0) and journal rows (cv > 0)
            // share one identity: the record's actual 16-byte storage key
            // bytes as binary, captured from the write responses above.
            let expected_key = written
                .get(&(payload.table.clone(), key.clone()))
                .unwrap_or_else(|| panic!("row for a record the test did not write: {key:?}"));
            assert_eq!(payload.key, QueryValue::Bin(expected_key.clone()));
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
            assert_eq!(terminal.kind, PushKind::Closed);
        }
        // The Closed enqueue happens in the bridge's final synchronous poll.
        drop(bridge);
        assert!(observed.try_recv().is_err());
        assert!(gate.active_snapshots_empty());
        assert_eq!(registry.count(), 0);
    }
}

// Compatibility control: snapshot filters and authorization still apply.
#[tokio::test]
async fn snapshot_preserves_actor_filters_and_authorization() {
    let db = database().await;
    write(db.clone(), "allowed", true).await;
    let (resolver, scope) = sub_scope(db.as_ref(), "test_db", &["_id", "group"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch
        .try_insert(
            "row",
            insert("users").row(doc! {
                "_id" => "filtered",
                "group" => 8
            }),
            resolver.as_ref(),
        )
        .expect("insert builder");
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
        vec![SourceBuilder::table("users")
            .filter(eq(resolver.as_ref(), "group", 7).expect("filter"))
            .build()],
        DeliverMode::Records,
        Actor::User(42),
        Arc::new(Sink(frames)),
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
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
    assert_eq!(ready.kind, PushKind::Ready);
    assert_eq!(ready.seq, 1);
    drop(bridge);
    assert_eq!(registry.count(), 0);
}

#[tokio::test]
async fn snapshot_key_is_storage_key_when_id_is_absent_or_non_string() {
    for with_id in [false, true] {
        let db = database().await;
        let fields: &[&str] = if with_id {
            &["_id", "group"]
        } else {
            &["group"]
        };
        let (resolver, scope) = sub_scope(db.as_ref(), "test_db", fields).await;
        let row = if with_id {
            doc! { "_id" => 7, "group" => 7 }
        } else {
            doc! { "group" => 7 }
        };
        let mut batch = Batch::new();
        batch.scopes([scope]);
        batch
            .try_insert("row", insert("users").row(row), resolver.as_ref())
            .expect("insert builder");
        let response = db
            .execute_as(Actor::System, "test_db", &batch.build())
            .await
            .unwrap();
        let record_id = match response.results[&OpSlot(0)].records.first() {
            Some(QueryRecord::Full(_, Some(id))) => id.as_bytes().to_vec(),
            Some(QueryRecord::Inserted(record)) => record
                .id
                .as_ref()
                .expect("insert reports its record id")
                .as_bytes()
                .to_vec(),
            other => panic!("insert must report its record id: {other:?}"),
        };
        let registry = Arc::new(SubscriptionRegistry::new());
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
            Arc::new(Sink(frames)),
            None,
            true,
            BatchLimits::default(),
            registry.clone(),
        ));
        let snapshot = tokio::select! {
            biased;
            frame = observed.recv() => frame.expect("snapshot event"),
            () = &mut bridge => panic!("snapshot bridge exited before event"),
        };
        assert_eq!(snapshot.kind, PushKind::Event);
        assert_eq!(snapshot.seq, 0);
        let bytes = snapshot.data.as_deref().unwrap();
        let SubscriptionData::Records(record) = decode_subscription_data(bytes).unwrap() else {
            panic!("snapshot payload must be the tagged Records variant");
        };
        assert_eq!(record.table, "users");
        assert_eq!(op_str(record.op), "put");
        assert_eq!(record.commit_version, 0);
        // The snapshot key is the actual 16-byte storage key, never a row
        // `_id` field (absent or non-string here).
        assert_eq!(record.key, DVal::Binary(record_id));
        assert_ne!(record.key, DVal::String("7".into()));
        assert_ne!(record.key, DVal::Null);
        let value = record.value.expect("snapshot row carries its value");
        assert!(matches!(value, DVal::Map(_)));
        let ready = tokio::select! {
            biased;
            frame = observed.recv() => frame.expect("ready frame"),
            () = &mut bridge => panic!("snapshot bridge exited before ready"),
        };
        assert_eq!(ready.kind, PushKind::Ready);
        assert_eq!(ready.seq, 1);
        drop(bridge);
        assert_eq!(registry.count(), 0);
    }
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
    assert_eq!(terminal.kind, PushKind::Closed);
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
