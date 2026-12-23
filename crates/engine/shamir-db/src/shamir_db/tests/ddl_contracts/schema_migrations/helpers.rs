use shamir_query_types::read::OpSlot;
use std::time::Duration;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableManager;
use crate::query::batch::BatchError;
use crate::shamir_db::system_store::{
    DatabaseIdentity, FormatEpoch, SchemaMigrationContext, SystemStoreConfig,
};
use crate::types::value::{InnerValue, QueryValue};
use crate::ShamirDb;
use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::{
    application_schema_plan, application_schema_status, apply_application_schema_migration,
    SchemaMigration,
};
use shamir_query_builder::{filter, write};
use shamir_query_types::admin::types::schema_migration::canonical::{
    canonical_body_checksum_with, MigrationDictionaries, PinnedFieldDictionary,
};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationApplyRequest, SchemaMigrationBody, SchemaMigrationOp,
    SchemaMigrationPlanRequest, SchemaMigrationPredecessor, SchemaMigrationStatusRequest,
    SchemaMigrationSubmission, SchemaMigrationTarget,
};
use shamir_query_types::read::FieldId;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::types::record_id::RecordId;
use std::rc::Rc;

/// The database owner used by the persisted journal regressions: holds
/// `Read` and `Manage` on the database and its store resource (the §5.2
/// preflight). Database-level admin DDL (create/rename/drop) needs the root
/// principal and is run through `execute` (`Actor::System`) instead.
pub(super) const OWNER: Actor = Actor::User(7);

/// The journal needs a persistent system store; the directory must outlive the db.
pub(super) async fn persistent_db() -> (tempfile::TempDir, crate::ShamirDb) {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::ShamirDb::init(crate::shamir_db::system_store::SystemStoreConfig::Fjall(
        dir.path().join("system"),
    ))
    .await
    .unwrap();
    (dir, db)
}

pub(super) fn context() -> SchemaMigrationContext {
    SchemaMigrationContext::new(crate::access::Actor::System, FormatEpoch::Known(7))
}

pub(super) fn body(id: &str, ordinal: u64) -> SchemaMigrationBody {
    SchemaMigration::new(id, ordinal, format!("migration {ordinal}"))
        .op(ddl::create_table(format!("items_{ordinal}")).build())
        .expect("typed create-table operation is admitted")
        .build()
        .expect("test migration body is valid")
}

/// Per-repo pins carrying the field ids the fixtures' named migration-body
/// fields map to: the fixture interner assigns id 1 to the first interned
/// spelling, and every field-path fixture (`apply_execution_tests`,
/// `resume_crash_tests`, `plan_tests::mini_dict`) names only `name` — so
/// pinning `1 -> "name"` lets the canonical form resolve each id-addressed
/// path back to its semantic spelling.
pub(super) fn dictionaries(body: &SchemaMigrationBody) -> MigrationDictionaries {
    let mut dictionaries = MigrationDictionaries::new();
    let mut repos: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for operation in &body.operations {
        if let Some(repo) = migration_op_repo(operation) {
            repos.insert(repo);
        }
    }
    for repo in repos {
        let pinned = PinnedFieldDictionary::from_pairs([(
            FieldId::new(1).expect("nonzero fixture field id"),
            "name",
        )])
        .expect("fixture pinned dictionary pairs are valid");
        dictionaries.pin(repo, pinned);
    }
    dictionaries
}

fn migration_op_repo(operation: &SchemaMigrationOp) -> Option<&str> {
    match operation {
        SchemaMigrationOp::CreateTable(op) => Some(&op.repo),
        SchemaMigrationOp::CreateIndex(op) => Some(&op.repo),
        SchemaMigrationOp::SetTableSchema(op) => Some(&op.repo),
        SchemaMigrationOp::AddSchemaRule(op) => Some(&op.repo),
        SchemaMigrationOp::RemoveSchemaRule(op) => Some(&op.repo),
        _ => None,
    }
}

pub(super) fn checksum(body: &SchemaMigrationBody) -> [u8; 32] {
    canonical_body_checksum_with(body, &dictionaries(body))
        .expect("test migration body canonicalizes")
}

/// The `QueryValue` view of a reply checksum: an array of byte integers.
pub(super) fn checksum_value(checksum: [u8; 32]) -> QueryValue {
    QueryValue::List(
        checksum
            .iter()
            .map(|byte| QueryValue::Int(i64::from(*byte)))
            .collect(),
    )
}

/// [`checksum`] against an explicit dictionary set (see
/// [`dictionaries_with_fields`]).
pub(super) fn checksum_with(
    body: &SchemaMigrationBody,
    dictionaries: &MigrationDictionaries,
) -> [u8; 32] {
    canonical_body_checksum_with(body, dictionaries).expect("test migration body canonicalizes")
}

/// Like [`dictionaries`], but PRE-REGISTERS the given field spellings
/// (resolved through the fixture's scope dictionary) in the pinned
/// dictionary of `repo`: a body built with a named-field DDL op (e.g.
/// `create_index(..).field("name")`) carries an id-addressed field path,
/// and the canonical checksum resolves that id through the pinned
/// dictionary (FK1 §11) — an empty pin refuses with
/// `field id N is missing from the pinned repository dictionary`.
pub(super) fn dictionaries_with_fields(
    body: &SchemaMigrationBody,
    repo: &str,
    resolver: &dyn shamir_query_builder::dict::FieldResolver,
    fields: &[&str],
) -> MigrationDictionaries {
    let mut dictionaries = dictionaries(body);
    let mut pinned = PinnedFieldDictionary::new();
    for name in fields {
        let id = resolver
            .field(name)
            .expect("fixture field resolves through the scope dictionary");
        pinned
            .insert(id, name)
            .expect("fixture dictionary pin succeeds");
    }
    dictionaries.pin(repo, pinned);
    dictionaries
}

pub(super) async fn rows(table: &TableManager) -> Vec<(RecordId, QueryValue)> {
    let interner = table
        .info_store_read_view()
        .interner_read_view()
        .await
        .expect("journal interner is readable");
    let mut stream = Box::pin(table.list_stream(128));
    let mut records = Vec::new();
    while let Some(batch) = stream.next().await {
        for (id, record) in batch.expect("journal scan succeeds") {
            let value = match record {
                crate::engine::table::record_cow::RecordCow::Borrowed(bytes) => interner
                    .record_bytes_to_query_value(&bytes)
                    .expect("journal record materialization succeeds")
                    .expect("journal row is a supported value"),
                crate::engine::table::record_cow::RecordCow::Owned(value) => interner
                    .inner_to_query_value(&value)
                    .expect("journal record materializes"),
            };
            records.push((id, value));
        }
    }
    records
}

pub(super) async fn overwrite_row(table: &TableManager, id: RecordId, value: QueryValue) {
    let interner = table
        .interner_for_test()
        .get()
        .await
        .expect("test table interner is loaded");
    let inner: InnerValue =
        query_value_to_inner(&value, interner).expect("raw fixture value interns");
    table
        .set(id, &inner)
        .await
        .expect("raw fixture write succeeds");
}

/// Run a test body on a roomy thread with its own runtime: the apply runner
/// nests the admin handlers' async frames (function compilation among them)
/// deeper than a debug test thread's default stack allows. Same idea as the
/// server's lifecycle fixtures.
pub(super) fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(body())
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

// ---------------------------------------------------------------------------
// WAL-BACKED DAMAGE SEAMS — used ONLY by the RESTART fixtures.
//
// HAZARD: the plain raw seams above (`overwrite_row` = `TableManager::set`,
// and a direct `TableManager::delete`) write NO durable transaction WAL
// entry, so after a cold restart the recovery floor (seeded from the last
// committed WAL marker / clean checkpoint) cannot see them — and an OLD WAL
// entry can rematerialize the clean row over the damaged bytes. Every seam
// below therefore routes the damage through the system repo's implicit
// batch transaction (`run_implicit_batch_tx`), whose commit folds the
// mutation into ONE durable `WalEntryV2` exactly like
// `journal.rs::commit_transition`, so it replays on reopen. Operations are
// built through `shamir-query-builder` and filter on the UNIQUE
// `record_key` (exactly one physical record); each asserts `affected == 1`.
// ---------------------------------------------------------------------------

const JOURNAL_TABLE: &str = "schema_migration_events";

/// A resolver carrying `fields` (lowered through the journal table's interner)
/// plus, when `patch` is a map, every patch key. Journal-seam builders must
/// lower their textual keys through this dictionary — the numeric wire has no
/// scope-free path.
async fn journal_dict(
    table: &TableManager,
    fields: &[&str],
    patch: Option<&QueryValue>,
) -> Rc<LocalFieldDictionary> {
    let interner = table
        .interner_for_test()
        .get()
        .await
        .expect("journal interner is loaded");
    let mut dict = LocalFieldDictionary::new();
    let mut keys: Vec<&str> = fields.to_vec();
    if let Some(QueryValue::Map(map)) = patch {
        for key in map.keys() {
            // Only textual spellings not already in `fields` need touching.
            if !fields.iter().any(|f| f == &key.as_str()) {
                // SAFETY of the borrow: `map` outlives this function's Rc only
                // through the touched ids, so re-borrow as &str locally.
                let key_ref: &str = key.as_str();
                keys.push(key_ref);
            }
        }
    }
    for key in &keys {
        let interned = interner
            .get_ind(key)
            .unwrap_or_else(|| panic!("journal interner missing {key:?}"));
        dict.touch(key, FieldId::new(interned.id()).expect("nonzero field id"))
            .expect("journal dictionary touch");
    }
    Rc::new(dict)
}

async fn journal_key_filter(
    table: &TableManager,
    record_key: &str,
) -> shamir_query_types::filter::Filter {
    let dict = journal_dict(table, &["record_key"], None).await;
    filter::eq(&*dict, "record_key", record_key.to_string()).expect("journal eq builds")
}

/// A journal row by record kind (`"control"` / `"event"`) and database
/// identity: (record id, unique `record_key`, full envelope). The ordinary
/// reader (`rows`) is the same view the journal's own partition reader uses.
pub(super) async fn find_journal_row(
    db: &ShamirDb,
    identity: &DatabaseIdentity,
    record_type: &str,
) -> (RecordId, String, QueryValue) {
    let table = journal_table(db).await;
    rows(&table)
        .await
        .into_iter()
        .find_map(|(id, row)| {
            let routed = row.get("record_type").and_then(QueryValue::as_str) == Some(record_type)
                && row.get("database_identity").and_then(QueryValue::as_str)
                    == Some(identity.to_string().as_str());
            routed.then(|| {
                let key = row
                    .get("record_key")
                    .and_then(QueryValue::as_str)
                    .unwrap_or_else(|| panic!("journal {record_type} row carries its record_key"))
                    .to_string();
                (id, key, row)
            })
        })
        .unwrap_or_else(|| panic!("a persisted {record_type} row of {identity} exists"))
}

/// WAL-backed UPDATE of one journal row, addressed by its UNIQUE
/// `record_key`. `patch` is the partial set-map of `execute_update_tx`
/// (merge-patch onto the stored record). Asserts exactly one row changed.
pub(super) async fn wal_patch_journal_row(db: &ShamirDb, record_key: &str, patch: QueryValue) {
    let table = journal_table(db).await;
    let patch_doc = {
        let mut doc = write::doc();
        if let QueryValue::Map(map) = &patch {
            for (key, value) in map {
                doc = doc
                    .set(key.clone(), value.clone())
                    .expect("literal journal patch field");
            }
        } else {
            panic!("journal patch must be a QueryValue::Map");
        }
        doc
    };
    let dict = journal_dict(&table, &["record_key"], Some(&patch)).await;
    let filter = journal_key_filter(&table, record_key).await;
    let op = write::update(JOURNAL_TABLE)
        .where_(filter)
        .set(patch_doc)
        .scoped(dict)
        .build()
        .expect("typed journal row update operation");
    let result = db
        .system_store()
        .update_via_implicit_tx(&table, &op)
        .await
        .expect("WAL-backed journal row update commits through the implicit tx");
    assert_eq!(
        result.affected, 1,
        "the unique-key update must hit exactly one row (key {record_key})"
    );
}

/// WAL-backed physical DELETE of one journal row, addressed by its UNIQUE
/// `record_key`. The store's `delete_via_implicit_tx` is not visible to the
/// tests, so the same production path is spelled out here (mirroring
/// `SystemStore::delete_via_implicit_tx` / the `query_runner` Delete arm).
pub(super) async fn wal_delete_journal_row(db: &ShamirDb, record_key: &str) {
    let table = journal_table(db).await;
    let filter = journal_key_filter(&table, record_key).await;
    let op = write::delete(JOURNAL_TABLE)
        .where_(filter)
        .build()
        .expect("typed journal row delete operation");
    let repo = db.system_store().system_repo().expect("system repo");
    let owned = (table.clone(), op);
    let result = repo
        .run_implicit_batch_tx(Actor::System, "test_journal_row_delete", move |tx| {
            Box::pin(async move {
                let (table, op) = owned;
                let refs = shamir_types::types::common::new_map();
                let ctx = table.info_store_read_view().filter_context(&refs).await?;
                table
                    .execute_delete_tx(&op, &ctx, tx, None, &Actor::System, 0u64)
                    .await
            })
        })
        .await
        .expect("WAL-backed journal row delete commits through the implicit tx");
    assert_eq!(
        result.affected, 1,
        "the unique-key delete must hit exactly one row (key {record_key})"
    );
}

/// WAL-backed DELETE + re-INSERT of one journal row inside ONE implicit
/// transaction, with the new envelope carried as-is (`row_without_key`).
/// Needed where merge-patch semantics cannot express the damage — a
/// MISSING `record_key` field cannot be produced by an update (a partial
/// set-map only adds/replaces fields), so the row is atomically replaced.
/// `commit_tx` emits ONE durable WAL entry for the whole pair, so the
/// key-less replacement replays on reopen exactly as committed.
pub(super) async fn wal_replace_journal_row_without_key(
    db: &ShamirDb,
    record_key: &str,
    row_without_key: QueryValue,
) {
    let table = journal_table(db).await;
    let filter = journal_key_filter(&table, record_key).await;
    let delete = write::delete(JOURNAL_TABLE)
        .where_(filter)
        .build()
        .expect("typed journal row delete operation");
    let row_doc = {
        let mut doc = write::doc();
        if let QueryValue::Map(map) = &row_without_key {
            for (key, value) in map {
                doc = doc
                    .set(key.clone(), value.clone())
                    .expect("literal journal replacement field");
            }
        } else {
            panic!("journal replacement row must be a QueryValue::Map");
        }
        doc
    };
    let dict = journal_dict(&table, &[], Some(&row_without_key)).await;
    let insert = write::insert(JOURNAL_TABLE)
        .row(row_doc)
        .build(&*dict)
        .expect("typed journal row insert operation");
    let repo = db.system_store().system_repo().expect("system repo");
    let owned = (table.clone(), delete, insert);
    let result = repo
        .run_implicit_batch_tx(Actor::System, "test_journal_row_replace", move |tx| {
            Box::pin(async move {
                let (table, delete, insert) = owned;
                let refs = shamir_types::types::common::new_map();
                let ctx = table.info_store_read_view().filter_context(&refs).await?;
                let deleted = table
                    .execute_delete_tx(&delete, &ctx, tx, None, &Actor::System, 0u64)
                    .await?;
                assert_eq!(
                    deleted.affected, 1,
                    "the unique-key delete leg must hit exactly one row"
                );
                let inserted = table
                    .execute_insert_tx(&insert, tx, false, None, &Actor::System, 0u64)
                    .await?;
                assert_eq!(
                    inserted.affected, 1,
                    "the replacement insert leg must affect exactly one row"
                );
                Ok(crate::query::write::WriteResult {
                    affected: 1,
                    records: Vec::new(),
                    execution_time_us: 0,
                })
            })
        })
        .await
        .expect("WAL-backed journal row replace commits through the implicit tx");
    assert_eq!(result.affected, 1, "the replace transaction commits once");
}

// ---------------------------------------------------------------------------
// Shared helpers of the persisted journal regressions (isolation, control
// integrity, lifecycle refusals). Tight `pub(super)` visibility: reachable
// only inside `schema_migrations`.
// ---------------------------------------------------------------------------

/// Prepare one database for migration traffic: repository `main` plus owner
/// grants on the database and the store resource.
pub(super) async fn prepare_database(db: &ShamirDb, name: &str) {
    db.add_repo(name, RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    let meta = ResourceMeta {
        owner: OWNER,
        group: None,
        mode: 0o700,
    };
    db.set_resource_meta(&ResourcePath::database(name), &meta)
        .await
        .unwrap();
    db.set_resource_meta(&ResourcePath::store(name, "main"), &meta)
        .await
        .unwrap();
}

/// The raw `schema_migration_events` system table, for the persisted-damage
/// seams (`rows` / `overwrite_row` / `TableManager::delete`).
pub(super) async fn journal_table(db: &ShamirDb) -> TableManager {
    db.system_store()
        .system_repo()
        .unwrap()
        .get_table("schema_migration_events")
        .await
        .unwrap()
}

/// Flush the journal table durably, drop the engine and REOPEN the store.
pub(super) async fn flush_and_reopen(
    dir: &std::path::Path,
    db: ShamirDb,
    table: TableManager,
) -> ShamirDb {
    db.system_store()
        .flush_system_repo_durable(&table)
        .await
        .expect("the journal rows flush durably before the restart");
    drop(table);
    drop(db);
    init_waiting_for_locks(dir.join("system")).await
}

/// Reopen the persistent system store after a cold restart: a just-dropped
/// engine can hold its fjall lock until the background handles finish
/// (`FjallError: Locked`, seen on Windows), so retry ONLY that error under a
/// bounded deadline; every other error fails at once. Never a bare reopen.
/// Result-returning variant: a startup that is EXPECTED to fail closed
/// (unattributable journal row) observes the typed error through
/// [`try_init_waiting_for_locks`].
pub(super) async fn init_waiting_for_locks(system_path: std::path::PathBuf) -> ShamirDb {
    try_init_waiting_for_locks(system_path)
        .await
        .unwrap_or_else(|error| panic!("reopen the system store: {error}"))
}

/// Like [`init_waiting_for_locks`], but returns the open error instead of
/// panicking: the bounded Locked-only retry still applies, and every other
/// error is surfaced to the caller untouched (typed journal failures keep
/// their code, no message matching).
pub(super) async fn try_init_waiting_for_locks(
    system_path: std::path::PathBuf,
) -> Result<ShamirDb, crate::DbError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        match tokio::time::timeout(
            Duration::from_secs(120),
            ShamirDb::init(SystemStoreConfig::Fjall(system_path.clone())),
        )
        .await
        .expect("reopen attempt timed out")
        {
            Ok(db) => return Ok(db),
            Err(error)
                if error.to_string().contains("Locked")
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn target(identity: &DatabaseIdentity) -> SchemaMigrationTarget {
    SchemaMigrationTarget {
        database_identity: identity.0,
    }
}

pub(super) fn predecessor(
    id: Option<&str>,
    ordinal: u64,
    digest: [u8; 32],
) -> SchemaMigrationPredecessor {
    SchemaMigrationPredecessor {
        migration_id: id.map(str::to_string),
        ordinal,
        checksum: digest,
    }
}

pub(super) fn submission(migration: &SchemaMigrationBody) -> SchemaMigrationSubmission {
    SchemaMigrationSubmission::new(migration, checksum(migration))
}

/// The apply generation a fresh apply must expect, taken from STATUS —
/// never a magic constant in the tests.
pub(super) async fn fence_generation_from_status(
    db: &ShamirDb,
    database: &str,
    identity: &DatabaseIdentity,
) -> u64 {
    let status = run_status(db, database, identity)
        .await
        .unwrap_or_else(|error| panic!("{database} status for the fence generation: {error}"));
    let generation = status
        .get("fence_generation")
        .and_then(QueryValue::as_i64)
        .unwrap_or_else(|| panic!("status reports its fence_generation"));
    u64::try_from(generation)
        .unwrap_or_else(|_| panic!("{database} fence_generation is negative: {generation}"))
}

pub(super) async fn run_status(
    db: &ShamirDb,
    database: &str,
    identity: &DatabaseIdentity,
) -> Result<QueryValue, BatchError> {
    let mut b = Batch::new();
    b.op(
        "status",
        application_schema_status(SchemaMigrationStatusRequest {
            protocol_version: 1,
            target: target(identity),
        }),
    );
    let request = b.try_build().unwrap();
    let response = db.execute(database, &request).await?;
    Ok(reply_value(&response.results[&OpSlot(0)].records[0]))
}

pub(super) async fn run_plan(
    db: &ShamirDb,
    database: &str,
    expected: SchemaMigrationPredecessor,
    migrations: Vec<SchemaMigrationSubmission>,
    identity: &DatabaseIdentity,
) -> Result<QueryValue, BatchError> {
    let mut b = Batch::new();
    b.op(
        "plan",
        application_schema_plan(SchemaMigrationPlanRequest {
            protocol_version: 1,
            target: target(identity),
            expected_predecessor: expected,
            migrations,
        }),
    );
    let request = b.try_build().unwrap();
    let response = db.execute(database, &request).await?;
    Ok(reply_value(&response.results[&OpSlot(0)].records[0]))
}

pub(super) async fn run_apply(
    db: &ShamirDb,
    database: &str,
    expected: SchemaMigrationPredecessor,
    fence_generation: u64,
    migration: SchemaMigrationSubmission,
    identity: &DatabaseIdentity,
) -> Result<QueryValue, BatchError> {
    let mut b = Batch::new();
    b.op(
        "apply",
        apply_application_schema_migration(SchemaMigrationApplyRequest {
            protocol_version: 1,
            target: target(identity),
            expected_predecessor: expected,
            expected_fence_generation: fence_generation,
            migration,
        }),
    );
    let request = b.try_build().unwrap();
    let response = db.execute_as(OWNER, database, &request).await?;
    Ok(reply_value(&response.results[&OpSlot(0)].records[0]))
}

/// Run a single database-level admin op (create/rename/drop db) through the
/// root principal (`db.execute` = `Actor::System`): these ops authorize at
/// `ResourcePath::Root`, which `User(7)` without a root grant cannot.
pub(super) async fn run_admin_op(
    db: &ShamirDb,
    session: &str,
    alias: &str,
    op: shamir_query_types::batch::BatchOp,
) -> Result<QueryValue, BatchError> {
    let mut b = Batch::new();
    b.op(alias, op);
    let request = b.try_build().unwrap();
    let response = db.execute(session, &request).await?;
    Ok(reply_value(&response.results[&OpSlot(0)].records[0]))
}

/// Unwrap the typed reply's numeric one-entry envelope: `TypedReplyDto::
/// serialize` always emits `{reply_type_id: payload}` with an unsigned
/// integer key, which `QueryValue`'s own Deserialize rejects. This
/// newtype's hand-written Deserialize accepts exactly one entry and keeps
/// the payload map (decoded as `QueryValue`); a second entry is refused.
struct TypedReplyEnvelope(QueryValue);

impl<'de> serde::Deserialize<'de> for TypedReplyEnvelope {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = TypedReplyEnvelope;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the one-entry numeric typed reply envelope")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<TypedReplyEnvelope, A::Error> {
                let _reply_type_id: u64 = map
                    .next_key()?
                    .ok_or_else(|| serde::de::Error::custom("empty typed reply envelope"))?;
                let payload: QueryValue = map.next_value()?;
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom(
                        "typed reply envelope must be one-entry",
                    ));
                }
                Ok(TypedReplyEnvelope(payload))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// Project a reply record into its payload `QueryValue` view.
///
/// Admin success rows are numeric: `Result(DVal, None)` — a scalar payload
/// decodes directly, a map payload decodes to a `QueryValue::List` of the
/// declaration-order VALUES (keys are dropped). Typed records serialize
/// through `rmp_serde::to_vec_named` as the numeric one-entry envelope
/// `{reply_type_id: payload}`; the envelope is unwrapped and its payload
/// decoded as `QueryValue`. Genuinely `Direct` rows (plain read rows) keep
/// working.
pub(super) fn reply_value(record: &shamir_query_types::read::QueryRecord) -> QueryValue {
    match record {
        shamir_query_types::read::QueryRecord::Direct(value) => value.clone(),
        shamir_query_types::read::QueryRecord::TypedReply(reply) => {
            let bytes = rmp_serde::to_vec_named(reply).expect("typed reply encodes");
            let TypedReplyEnvelope(payload) = rmp_serde::from_slice::<TypedReplyEnvelope>(&bytes)
                .expect("typed reply payload is a QueryValue map");
            payload
        }
        shamir_query_types::read::QueryRecord::Result(dval, _) => dval_to_query_value(dval),
        other => panic!(
            "schema_migrations helpers expect Direct/TypedReply/Result admin reply rows, got {other:?}"
        ),
    }
}

/// Decode an admin reply `DVal` payload into its `QueryValue` view.
///
/// Scalars map one-to-one; arrays map to `QueryValue::List`. `Map`,
/// `Executable` and `ReflectiveKey` never appear in these admin replies —
/// a hit means the reply shape changed and the assertions must be
/// re-derived, so fail loudly instead of silently returning `Null`.
fn dval_to_query_value(dval: &shamir_query_types::write::DVal) -> QueryValue {
    use shamir_query_types::write::DVal;
    match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::Array(items) => QueryValue::List(items.iter().map(dval_to_query_value).collect()),
        other => panic!("unexpected DVal in a schema_migrations admin reply: {other:?}"),
    }
}

pub(super) fn field<'a>(value: &'a QueryValue, key: &str) -> &'a QueryValue {
    value
        .get(key)
        .unwrap_or_else(|| panic!("field {key} missing"))
}

pub(super) fn str_field<'a>(value: &'a QueryValue, key: &str) -> &'a str {
    field(value, key)
        .as_str()
        .unwrap_or_else(|| panic!("field {key} is not a string"))
}
