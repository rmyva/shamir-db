use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use num_bigint::BigInt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::Query;
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::{FieldId, IdPath, OpSlot, QueryRecord};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use smallvec::smallvec;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::test_repo_scope;
use crate::query::batch::{BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

/// Current row count for `table`, via its persisted `RecordCounter` — the
/// same counter every insert/delete already maintains, so this needs no
/// extra query machinery.
pub(super) async fn row_count(table: &TableManager) -> u64 {
    table.counter().get().await.unwrap()
}

/// The `resolve_repo()` call ordinal (1-based), counted from the moment the
/// DELETE op begins (see [`RaceInjectingResolver::reset_counter`] — tests
/// reset the counter right before issuing the delete, so this ordinal is
/// stable regardless of how many `resolve_repo` calls any earlier seed
/// inserts made), at which `discover_action_refs`
/// (`fk_actions.rs::plan_cascade`) fires.
///
/// Per the delete arm's call sequence (`query_runner.rs`'s `BatchOp::Delete`
/// `None =>` arm):
///
/// 1. the arm's own `resolve_repo` (resolves `repo` up front),
/// 2. `implicit_tx_isolation_for_fk_parent`'s `resolve_repo`,
/// 3. `check_fk_restrict` → `discover_restrict_refs`'s `resolve_repo` —
///    this call precedes `check_fk_restrict`'s OWN row-level scan
///    (`child_has_reference`'s `list_stream_tx`), which runs with NO
///    further `resolve_repo` call in between,
/// 4. `plan_cascade` → `discover_action_refs`'s `resolve_repo` — this
///    only runs AFTER `check_fk_restrict` (including its scan) has
///    FULLY returned.
///
/// So ordinal 4 is exactly the after-scan, before-commit window: the SSI
/// `TableScan` predicate is already recorded (from call #3's
/// `check_fk_restrict`), and the delete has not yet staged or committed.
///
/// F-35 (on_update path): the implicit UPDATE arm has the SAME ordinal-4
/// shape — its `resolve_repo` sequence is (1) the arm's own, (2)
/// `implicit_tx_isolation_for_fk_parent`'s, (3)
/// `require_footprint_if_fk_child`'s (the UPDATE arm calls it inside the
/// retry closure, before `plan_fk_on_update`), (4) `plan_fk_on_update` →
/// `discover_on_update_refs`'s. So the same `4` lands the writer at the
/// UPDATE arm's FK-discovery `resolve_repo`, which is AFTER the implicit
/// tx has begun (so the writer's commit lands inside the parent's open
/// Serializable window) and BEFORE `plan_fk_on_update`'s own
/// `list_stream_tx` child scans record their predicate — the SSI conflict
/// is then detected at the parent's commit (the parent's snapshot predates
/// the writer's commit), exactly the race F-35 closes for `on_update`.
const INJECT_AT_RESOLVE_REPO_CALL: usize = 4;

/// Resolver that wraps a real `RepoInstance`-backed `DbInstance`, injects a
/// shared `ValidatorRegistry` (so FK metadata is visible to
/// `collect_fk_refs()`), and fires a caller-supplied concurrent writer batch
/// to FULL commitment on one specific `resolve_repo()` call ordinal.
pub(super) struct RaceInjectingResolver {
    db: DbInstance,
    repo: String,
    registry: Arc<ValidatorRegistry>,
    resolve_repo_calls: AtomicUsize,
    pub(super) inject_at: usize,
    /// The concurrent writer batch to run when `inject_at` is reached.
    /// `Mutex` only so the closure captured inside `resolve_repo` (an
    /// `&self` method) can take it out exactly once (idempotent — a second
    /// hit past `inject_at`, e.g. from a retry, is a no-op).
    pub(super) writer: tokio::sync::Mutex<Option<InjectedWriter>>,
}

impl RaceInjectingResolver {
    /// Zero the call counter. Tests call this immediately BEFORE issuing the
    /// delete op under test, so `inject_at`'s ordinal counts only
    /// `resolve_repo` calls made by the DELETE itself — independent of how
    /// many calls any earlier seed-data inserts made.
    pub(super) fn reset_counter(&self) {
        self.resolve_repo_calls.store(0, Ordering::SeqCst);
    }
}

pub(super) struct InjectedWriter {
    pub(super) req: shamir_query_types::batch::BatchRequest,
    /// Field IDs to publish after the outer scan but before executing the
    /// writer, allowing numeric records to model first-touch fields without
    /// lowering them through a dictionary scope.
    pub(super) fields_to_intern: Vec<(String, u64)>,
    /// Independent resolver for the writer batch — see module doc: the
    /// writer's own `resolve_repo`/`resolve` calls must not perturb the
    /// outer delete's call-counting.
    pub(super) resolver: TxTestResolver,
}

/// Minimal resolver for the injected concurrent writer — resolves against
/// the SAME live repo (so its commit is really visible to the outer tx) but
/// keeps its own independent (uncounted) call stream.
pub(super) struct TxTestResolver {
    pub(super) repo: crate::repo::RepoInstance,
}

#[async_trait::async_trait]
impl TableResolver for TxTestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> shamir_storage::error::DbResult<TableManager> {
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TxTestResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

#[async_trait::async_trait]
impl TableResolver for RaceInjectingResolver {
    async fn resolve(&self, table_ref: &TableRef) -> shamir_storage::error::DbResult<TableManager> {
        let mut table = self.db.get_table(&self.repo, &table_ref.table).await?;
        table.set_validator_registry(Arc::clone(&self.registry));
        Ok(table)
    }
}

#[async_trait::async_trait]
impl BatchResolver for RaceInjectingResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        let n = self.resolve_repo_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.inject_at {
            // Take the writer exactly once — idempotent under retry.
            let taken = self.writer.lock().await.take();
            if let Some(InjectedWriter {
                req,
                resolver,
                fields_to_intern,
            }) = taken
            {
                if !fields_to_intern.is_empty() {
                    let table = self.db.get_table(&self.repo, "child").await.unwrap();
                    let interner = table.interner().get().await.unwrap();
                    for (name, id) in fields_to_intern {
                        interner.touch_with_id(&name, id).unwrap();
                    }
                    table.interner().persist().await.unwrap();
                }
                let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
                    .await
                    .expect("injected concurrent writer batch executes");
                // The writer is a plain autocommit insert — no `transaction`
                // block (that field is only populated for `.transactional()`
                // batches), so success is simply `Ok`. Assert the insert
                // actually happened (non-empty affected/records).
                assert!(
                    !resp.results.is_empty(),
                    "injected writer batch must have run and produced a result"
                );
            }
        }
        self.db
            .get_repo(&self.repo)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound(format!("repo '{}' not found", self.repo))
            })
    }
}

/// Touch `fields` into `table`'s interner (idempotent) and build a
/// dictionary scope for lowering textual doc/filter keys to FK1 field IDs.
/// Returns the scope plus the touched IDs in the same order as `fields`
/// (mirrors `barriers/support.rs::make_scope`).
pub(super) async fn make_scope(
    resolver: &RaceInjectingResolver,
    table: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, Vec<FieldId>) {
    let db = &resolver.db;
    let repo = &resolver.repo;
    let tbl = db.get_table(repo, table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut pairs = Vec::with_capacity(fields.len());
    let mut ids = Vec::with_capacity(fields.len());
    for name in fields {
        let id = match interner.touch_ind(*name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        let fid = FieldId::new(id).expect("nonzero field id");
        pairs.push((*name, fid));
        ids.push(fid);
    }
    tbl.interner().persist().await.unwrap();
    let dict = LocalFieldDictionary::from_pairs(pairs).unwrap();
    let scope: Rc<dyn FieldResolver> = Rc::new(dict);
    (scope, ids)
}

/// Lookup-only interner probe: assert that none of `names` has EVER been
/// interned in the repo's (table-shared) interner, and return the smallest
/// field id guaranteed still unused (`max_published_id() + 1`).
///
/// Read-only by design — `get_ind`/`max_published_id` never intern, so this
/// preserves a "never-interned" precondition instead of destroying it (which
/// `make_scope`'s `touch_ind` would).
pub(super) async fn assert_never_interned_and_first_unused_id(
    repo: &crate::repo::RepoInstance,
    table: &str,
    names: &[&str],
) -> u64 {
    let tbl = repo.get_table(table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    for name in names {
        assert!(
            interner.get_ind(*name).is_none(),
            "precondition violated: '{name}' is already interned in the repo \
             interner — the never-interned scenario under test is void"
        );
    }
    interner.max_published_id() + 1
}

/// Read one row value out of a numeric result record by FK1 field ID.
fn record_field_value(record: &QueryRecord, field: FieldId) -> Option<QueryValue> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&field).map(|v| dval_to_qv(field, v)),
        QueryRecord::IdBytes(bytes) => match wire_decode::<DVal>(bytes.as_ref()) {
            Ok(DVal::Map(map)) => map.get(&field).map(|v| dval_to_qv(field, v)),
            Ok(other) => panic!(
                "unexpected decoded IdBytes row for field id {}: {other:?}",
                field.get()
            ),
            Err(e) => panic!(
                "failed to decode IdBytes record for field id {}: {e}",
                field.get()
            ),
        },
        other => panic!(
            "unexpected result record shape for field id {}: {other:?}",
            field.get()
        ),
    }
}

/// Convert a numeric row scalar back into a `QueryValue` for assertions.
fn dval_to_qv(field: FieldId, value: &DVal) -> QueryValue {
    match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(b) => QueryValue::Bool(*b),
        DVal::Int(i) => QueryValue::Int(*i),
        DVal::Float(f) => QueryValue::F64(*f),
        DVal::String(s) => QueryValue::Str(s.clone()),
        DVal::Uint(u) => QueryValue::Big(BigInt::from(*u)),
        other => panic!(
            "unexpected row scalar for field id {}: {other:?}",
            field.get()
        ),
    }
}

/// Intern exact field names in the repo-shared interner (idempotent touch)
/// and return their published [`FieldId`]s in the same order — for building
/// typed `IdPath` / `ForeignKeyRef` fixtures.
pub(super) async fn intern_field_ids(
    repo: &crate::repo::RepoInstance,
    table: &str,
    names: &[&str],
) -> Vec<FieldId> {
    let tbl = repo.get_table(table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        let id = match interner.touch_ind(*name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        ids.push(FieldId::new(id).expect("nonzero field id"));
    }
    tbl.interner().persist().await.unwrap();
    ids
}

/// Build a parent/child test environment with a bound FK (`on_delete` per
/// `action`) — mirrors `fk_restrict_tests.rs::setup_fk_test` exactly, plus
/// the race-injection scaffolding.
pub(super) async fn setup_race_test(
    action: FkAction,
) -> (RaceInjectingResolver, crate::repo::RepoInstance) {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let repo = db.get_repo("default").unwrap();

    let registry = Arc::new(ValidatorRegistry::new());
    // [0] = parent's referenced `id`, [1] = child's `parent_id`.
    let fk_ids = intern_field_ids(&repo, "child", &["id", "parent_id"]).await;
    let child_schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![fk_ids[1]]).unwrap(),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_delete("parent", fk_ids[0], action)),
            required: true,
            ..Default::default()
        },
        keyset_safe: false,
    }]);
    let validator_id = RecordId::from_ts(9101);
    registry
        .register(validator_id, "race_child_fk_schema", Arc::new(child_schema))
        .unwrap();
    let binding = ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Delete],
        priority: 1000,
    };
    let mut child_table = db.get_table("default", "child").await.unwrap();
    child_table.set_validator_registry(Arc::clone(&registry));
    child_table.add_validator_binding(binding).await.unwrap();

    let resolver = RaceInjectingResolver {
        db,
        repo: "default".to_string(),
        registry,
        resolve_repo_calls: AtomicUsize::new(0),
        inject_at: INJECT_AT_RESOLVE_REPO_CALL,
        writer: tokio::sync::Mutex::new(None),
    };
    (resolver, repo)
}

// ============================================================================
// 1. End-to-end race closure — RESTRICT.
//
// A genuinely concurrent writer inserts a NEW child reference between the
// RESTRICT gate's scan (which found no reference and recorded the SSI
// predicate) and the parent delete's commit. The invariant under test:
// NEVER "delete succeeds AND a dangling/orphaned reference exists after
// both commit" — either the delete aborts with a coded conflict (the child
// row now correctly outlives an existing parent... but since the delete
// itself never observed it, it must self-abort) or it correctly sees the
// new reference and rejects with fk_restrict. Both are acceptable; only the
// silent-corruption outcome is not.
// ============================================================================

/// Build a parent/child test environment with a bound FK shaped
/// `on_delete = NoAction, on_update = action` — the F-35 shape that used to
/// slip past the UPDATE-path isolation upgrade. Mirrors `setup_race_test`
/// exactly except:
/// - the FK is declared via `ForeignKeyRef::with_on_update` (so `on_delete`
///   stays `NoAction`, isolating the UPDATE-path role flag from the
///   DELETE-path one), and
/// - the child field is `nullable` so `on_update = SetNull` is exercisable
///   (SET NULL rejects a non-nullable field at plan time, before any scan).
pub(super) async fn setup_race_test_on_update(
    action: FkAction,
) -> (RaceInjectingResolver, crate::repo::RepoInstance) {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let repo = db.get_repo("default").unwrap();

    let registry = Arc::new(ValidatorRegistry::new());
    // [0] = parent's referenced `id`, [1] = child's `parent_id`.
    let fk_ids = intern_field_ids(&repo, "child", &["id", "parent_id"]).await;
    let child_schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![fk_ids[1]]).unwrap(),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_update("parent", fk_ids[0], action)),
            nullable: true,
            ..Default::default()
        },
        keyset_safe: false,
    }]);
    let validator_id = RecordId::from_ts(9101);
    registry
        .register(validator_id, "race_child_fk_schema", Arc::new(child_schema))
        .unwrap();
    let binding = ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Delete],
        priority: 1000,
    };
    let mut child_table = db.get_table("default", "child").await.unwrap();
    child_table.set_validator_registry(Arc::clone(&registry));
    child_table.add_validator_binding(binding).await.unwrap();

    let resolver = RaceInjectingResolver {
        db,
        repo: "default".to_string(),
        registry,
        resolve_repo_calls: AtomicUsize::new(0),
        inject_at: INJECT_AT_RESOLVE_REPO_CALL,
        writer: tokio::sync::Mutex::new(None),
    };
    (resolver, repo)
}

/// Build a parent/child race-test environment for the never-interned-FK-field
/// test (`fk_race_closure_delete_tests.rs` test 5) ONLY.
///
/// Unlike [`setup_race_test`]/[`setup_race_test_on_update`] (which
/// `intern_field_ids` the child's `parent_id` and would therefore void the
/// never-interned precondition), this helper:
///
/// - pre-interns ONLY the parent's own fields ("id", "name") — so the test's
///   later parent-scope `make_scope` call reuses those ids instead of
///   consuming fresh ones — and
/// - never publishes "parent_id" (or "label") into the repo-shared interner,
/// - then derives `base = max_published_id() + 1` and uses EXACTLY
///   `FieldId(base)` both as the child schema's `IdPath` and as the FK
///   candidate id returned to the caller. The writer's `fields_to_intern`
///   callback later publishes "parent_id" at that same id (post-scan
///   ordinal), so schema path and writer-exposed id are provably one and the
///   same.
///
/// Returns `(resolver, repo, fk_field_id)` where `fk_field_id` is the
/// candidate `FieldId(base)` shared by schema and writer.
pub(super) async fn setup_race_test_never_interned(
    action: FkAction,
) -> (RaceInjectingResolver, crate::repo::RepoInstance, FieldId) {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let repo = db.get_repo("default").unwrap();

    let registry = Arc::new(ValidatorRegistry::new());
    // Pre-intern ONLY the parent's own fields on the repo-shared interner:
    // [0] = parent's referenced `id` (its ACTUAL interned id, used as the FK
    // ref field), [1] = "name". Child's "parent_id"/"label" stay unpublished.
    let parent_ids = intern_field_ids(&repo, "parent", &["id", "name"]).await;
    // Lookup-only: first id guaranteed still unused — the FK candidate id.
    let child_table = repo.get_table("child").await.unwrap();
    let interner = child_table.interner().get().await.unwrap();
    let base = interner.max_published_id() + 1;
    let fk_field_id = FieldId::new(base).expect("nonzero field id");
    let child_schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![fk_field_id]).unwrap(),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_delete(
                "parent",
                parent_ids[0],
                action,
            )),
            required: true,
            ..Default::default()
        },
        keyset_safe: false,
    }]);
    let validator_id = RecordId::from_ts(9101);
    registry
        .register(validator_id, "race_child_fk_schema", Arc::new(child_schema))
        .unwrap();
    let binding = ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Delete],
        priority: 1000,
    };
    let mut child_table = db.get_table("default", "child").await.unwrap();
    child_table.set_validator_registry(Arc::clone(&registry));
    child_table.add_validator_binding(binding).await.unwrap();

    let resolver = RaceInjectingResolver {
        db,
        repo: "default".to_string(),
        registry,
        resolve_repo_calls: AtomicUsize::new(0),
        inject_at: INJECT_AT_RESOLVE_REPO_CALL,
        writer: tokio::sync::Mutex::new(None),
    };
    (resolver, repo, fk_field_id)
}

/// Read the first row's `field` as `i64` from `table` via a read query
/// through the race resolver. By the time tests call this the injected
/// writer has already been consumed, so the resolver's `resolve_repo` hook
/// is a pure no-op observer. Needed because an UPDATE CASCADE re-keys
/// (doesn't delete) the child, so `row_count` alone cannot distinguish a
/// correctly cascaded child from an orphaned one.
pub(super) async fn read_first_i64(
    resolver: &RaceInjectingResolver,
    table: &str,
    field: &str,
) -> Option<i64> {
    let (scope, ids) = make_scope(resolver, table, &[field]).await;
    let wire_scope = test_repo_scope(
        &resolver.db.get_repo(&resolver.repo).expect("fixture repo"),
        "main",
    )
    .await;
    let mut b = Batch::new();
    b.id(9998);
    b.try_query("q", Query::from(table).with_scope(Rc::clone(&scope)))
        .unwrap();
    let req = {
        b.scopes([wire_scope]);
        b.build()
    };
    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    resp.results[&OpSlot(0)]
        .records
        .first()
        .and_then(|r| match record_field_value(r, ids[0]) {
            Some(QueryValue::Int(i)) => Some(i),
            Some(QueryValue::Null) | None => None,
            other => panic!("unexpected first-row value for {field}: {other:?}"),
        })
}

/// Seed the single parent row `{id, name:"Alice"}` (plain autocommit insert).
pub(super) async fn seed_parent(
    resolver: &RaceInjectingResolver,
    scope: &dyn FieldResolver,
    id: i64,
) {
    let wire_scope = test_repo_scope(
        &resolver.db.get_repo(&resolver.repo).expect("fixture repo"),
        "main",
    )
    .await;
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", id).unwrap().set("name", "Alice").unwrap()),
        scope,
    )
    .unwrap();
    execute_batch(
        &{
            b.scopes([wire_scope]);
            b.build()
        },
        resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
}

/// Arm the injected concurrent writer: an autocommit insert of a NEW child
/// row referencing `parent_id`, fired at the after-begin/before-commit seam
/// (see `INJECT_AT_RESOLVE_REPO_CALL`).
pub(super) async fn arm_child_writer(
    resolver: &RaceInjectingResolver,
    repo: &crate::repo::RepoInstance,
    scope: &dyn FieldResolver,
    parent_id: i64,
) {
    let wire_scope = test_repo_scope(repo, "main").await;
    let mut wb = Batch::new();
    wb.id(0_u64);
    wb.try_insert(
        "ins_child_race",
        write::insert("child").row(
            doc()
                .set("parent_id", parent_id)
                .unwrap()
                .set("label", "race")
                .unwrap(),
        ),
        scope,
    )
    .unwrap();
    *resolver.writer.lock().await = Some(InjectedWriter {
        req: {
            wb.scopes([wire_scope.clone()]);
            wb.build()
        },
        fields_to_intern: Vec::new(),
        resolver: TxTestResolver { repo: repo.clone() },
    });
    // Reset the ordinal counter so `INJECT_AT_RESOLVE_REPO_CALL` counts only
    // `resolve_repo` calls made by the delete op below.
    resolver.reset_counter();
}

/// Issue the implicit UPDATE that re-keys the parent's referenced field
/// (`id`) from `from` to `to`, returning the batch response.
pub(super) async fn rekey_parent(
    resolver: &RaceInjectingResolver,
    scope: &Rc<dyn FieldResolver>,
    from: i64,
    to: i64,
) -> Result<crate::query::batch::BatchResponse, crate::query::batch::BatchError> {
    let wire_scope = test_repo_scope(
        &resolver.db.get_repo(&resolver.repo).expect("fixture repo"),
        "main",
    )
    .await;
    let mut b = Batch::new();
    b.id(2);
    b.try_update(
        "upd_parent",
        write::update("parent")
            .where_(filter::eq(scope.as_ref(), "id", from).unwrap())
            .set(doc().set("id", to).unwrap())
            .scoped(Rc::clone(scope)),
    )
    .unwrap();
    execute_batch(
        &{
            b.scopes([wire_scope]);
            b.build()
        },
        resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
}

/// Assert the cache role-flags for an `on_delete = NoAction, on_update != NoAction`
/// FK: the UPDATE-path flag MUST be set (the F-35 Serializable-upgrade decision
/// for the implicit UPDATE arm), and the DELETE-path flag must NOT be (since
/// `on_delete` is `NoAction`).
///
/// This is the AUTHORITATIVE proof the UPDATE arm now upgrades to Serializable.
/// The on_update race tests inject the writer at the UPDATE arm's only
/// `resolve_repo` ordinal (4 = `discover_on_update_refs`), which lands BEFORE
/// `plan_fk_on_update`'s `list_stream_tx` child scan — and that scan reads
/// committed-at-now, so it observes the raced-in child directly (at either
/// isolation). The Serializable upgrade's commit-time conflict therefore isn't
/// the mechanism that catches this particular race shape; the role-flag is what
/// proves the upgrade was wired for the UPDATE path.
pub(super) fn assert_on_update_parent_flagged(repo: &crate::repo::RepoInstance) {
    let cache = repo.fk_reverse_cache();
    assert!(
        cache.is_fk_parent_with_update_action("parent"),
        "on_update != NoAction must flag the parent for the UPDATE-path Serializable upgrade"
    );
    assert!(
        !cache.is_fk_parent_with_delete_action("parent"),
        "on_delete=NoAction must NOT flag the parent for the DELETE-path upgrade"
    );
}
