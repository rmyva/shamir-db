//! End-to-end tests for `ShamirDb::execute`.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::filter::eq;
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::write::{delete, doc, insert, update, Doc, UpdateReturnMode};
use shamir_query_builder::Query;
use shamir_query_types::read::{OpSlot, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;

#[path = "../ddl_contracts/schema_migrations/function_family/migration_execute_tests.rs"]
mod migration_execute_tests;

use crate::shamir_db::dict_scope::{field_scope, RepoScope};

/// Resolver + wire scope for the fixture repo (FK1 numeric wire).
async fn repo_scope(shamir: &ShamirDb) -> RepoScope {
    field_scope(
        shamir,
        "testdb",
        "main",
        &["name", "age", "status", "tier", "user", "amount", "city"],
    )
    .await
}

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::ShamirDb;

/// Two-field test row (keeps seed batches under the layout line budget).
fn doc2<A, B>(k1: &str, v1: A, k2: &str, v2: B) -> Doc
where
    A: Into<shamir_query_types::filter::FilterValue>,
    B: Into<shamir_query_types::filter::FilterValue>,
{
    doc().set(k1, v1).unwrap().set(k2, v2).unwrap()
}

/// Admin/DDL success replies are now `QueryRecord::Result(DVal::Array(values
/// in declaration order), None)` — keys are dropped on the numeric wire.
fn admin_dvals(rec: &QueryRecord) -> &[DVal] {
    match rec {
        QueryRecord::Result(DVal::Array(values), None) => values,
        other => panic!("expected admin result array, got {other:?}"),
    }
}

fn admin_bool(vals: &[DVal], idx: usize) -> Option<bool> {
    match vals.get(idx) {
        Some(DVal::Bool(b)) => Some(*b),
        other => panic!("expected bool at slot {idx}, got {other:?}"),
    }
}

fn admin_str(vals: &[DVal], idx: usize) -> Option<&str> {
    match vals.get(idx) {
        Some(DVal::String(s)) => Some(s),
        other => panic!("expected string at slot {idx}, got {other:?}"),
    }
}

fn dval_str(value: &DVal) -> Option<&str> {
    match value {
        DVal::String(s) => Some(s),
        _ => None,
    }
}

/// Read a string field off a numeric row carrier: DML output rows are
/// ID-keyed `Full` DVal maps, projections are output-column-slot maps keyed
/// by the projected column order.
fn row_str<'a>(
    rec: &'a QueryRecord,
    resolver: &dyn FieldResolver,
    name: &str,
    slot: u64,
) -> Option<&'a str> {
    match rec {
        QueryRecord::Full(DVal::Map(fields), _) => {
            let id = resolver.field(name).ok()?;
            fields.get(&id).and_then(dval_str)
        }
        QueryRecord::Projection(values, _) => values.get(&OutputSlot(slot)).and_then(dval_str),
        _ => None,
    }
}

async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");

    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("orders"));

    db.add_repo(repo_config).await.unwrap();
    shamir
}
// ============================================================================
// Basic single operations
// ============================================================================
#[tokio::test]
async fn test_execute_single_insert() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "ins",
        insert("users")
            .row(doc().set("name", "Alice").unwrap().set("age", 30).unwrap())
            .row(doc().set("name", "Bob").unwrap().set("age", 25).unwrap())
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.try_build().unwrap();

    let resp = shamir.execute("testdb", &req).await.unwrap();

    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2);
}
#[tokio::test]
async fn test_execute_single_read() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Seed
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "s",
        insert("users")
            .row(doc().set("name", "Alice").unwrap())
            .row(doc().set("name", "Bob").unwrap())
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let seed = b.try_build().unwrap();
    shamir.execute("testdb", &seed).await.unwrap();

    // Read
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_query("users", Query::from("users"))
        .expect("query build");
    let req = b.try_build().unwrap();
    let resp = shamir.execute("testdb", &req).await.unwrap();

    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2);
}
// ============================================================================
// Full CRUD pipeline in one batch
// ============================================================================
#[tokio::test]
async fn test_execute_crud_pipeline() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // 1. Insert users
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "ins",
        insert("users")
            .row(doc2("name", "Alice", "status", "active"))
            .row(doc2("name", "Bob", "status", "inactive"))
            .row(doc2("name", "Carol", "status", "active"))
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let q1 = b.try_build().unwrap();
    shamir.execute("testdb", &q1).await.unwrap();

    // 2. Update: activate Bob
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_update(
        "upd",
        update("users")
            .scoped(Rc::clone(&scope.resolver))
            .where_(eq(scope.resolver.as_ref(), "name", "Bob").unwrap())
            .set(doc().set("status", "active").unwrap())
            .returning(UpdateReturnMode::Changed),
    )
    .unwrap();
    let q2 = b.try_build().unwrap();
    let resp = shamir.execute("testdb", &q2).await.unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    assert_eq!(
        row_str(
            &resp.results[&OpSlot(0)].records[0],
            scope.resolver.as_ref(),
            "status",
            0,
        ),
        Some("active")
    );

    // 3. Delete Carol + read remaining
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_delete(
        "del",
        delete("users").where_(eq(scope.resolver.as_ref(), "name", "Carol").unwrap()),
    )
    .unwrap();
    b.try_query("remaining", Query::from("users"))
        .expect("query build");
    let q3 = b.try_build().unwrap();
    let resp = shamir.execute("testdb", &q3).await.unwrap();

    assert_eq!(resp.results[&OpSlot(1)].records.len(), 2);
}
// ============================================================================
// RETURNING-симметрия (Phase E.5 #245): DELETE с returning возвращает
// удалённые строки; INSERT с projection возвращает только выбранные поля.
// ============================================================================
#[tokio::test]
async fn test_execute_delete_returning_returns_deleted_rows() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Seed three users.
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "ins",
        insert("users")
            .row(doc2("name", "Alice", "status", "active"))
            .row(doc2("name", "Bob", "status", "active"))
            .row(doc2("name", "Carol", "status", "inactive"))
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let q1 = b.try_build().unwrap();
    shamir.execute("testdb", &q1).await.unwrap();

    // Delete active users with RETURNING — wire-roundtrip through the batch
    // executor, msgpack codec, and QueryRecord::Inserted deserialiser.
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_delete(
        "del",
        delete("users")
            .where_(eq(scope.resolver.as_ref(), "status", "active").unwrap())
            .returning(),
    )
    .unwrap();
    let q2 = b.try_build().unwrap();
    let resp = shamir.execute("testdb", &q2).await.unwrap();

    // `QueryResult` does not surface `affected` (that's a WriteResult-only
    // field); the wire-roundtrip result is observable through records.
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2);

    // Each returned row carries the deleted record's fields.
    let names: Vec<Option<&str>> = resp.results[&OpSlot(0)]
        .records
        .iter()
        .map(|r| row_str(r, scope.resolver.as_ref(), "name", 0))
        .collect();
    assert!(names.contains(&Some("Alice")), "names={:?}", names);
    assert!(names.contains(&Some("Bob")), "names={:?}", names);
}
#[tokio::test]
async fn test_execute_insert_returning_fields_projects() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "ins",
        insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("age", 30)
                    .unwrap()
                    .set("city", "NYC")
                    .unwrap(),
            )
            .returning_fields(scope.resolver.as_ref(), ["name", "city"])
            .unwrap()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.try_build().unwrap();
    let resp = shamir.execute("testdb", &req).await.unwrap();

    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    let rec = &resp.results[&OpSlot(0)].records[0];
    // Projection kept name + city in output-column order (slot 0, slot 1);
    // the age column is dropped.
    assert_eq!(
        row_str(rec, scope.resolver.as_ref(), "name", 0),
        Some("Alice")
    );
    assert_eq!(
        row_str(rec, scope.resolver.as_ref(), "city", 1),
        Some("NYC")
    );
    assert!(
        row_str(rec, scope.resolver.as_ref(), "age", 2).is_none(),
        "projection dropped age"
    );
}
// ============================================================================
// Multi-table batch with $query dependency
// ============================================================================
#[tokio::test]
async fn test_execute_multi_table_with_dependency() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Seed users and orders
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "s1",
        insert("users")
            .row(doc2("name", "Alice", "tier", "vip"))
            .row(doc2("name", "Bob", "tier", "basic"))
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.op_silent(
        "s2",
        insert("orders")
            .row(doc2("user", "Alice", "amount", 100))
            .row(doc().set("user", "Bob").unwrap().set("amount", 50).unwrap())
            .row(doc2("user", "Alice", "amount", 200))
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let seed = b.try_build().unwrap();
    shamir.execute("testdb", &seed).await.unwrap();

    // Query: find VIP users, then find their orders
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    let vips = b
        .try_query(
            "vips",
            Query::from("users")
                .with_scope(Rc::clone(&scope.resolver))
                .where_eq("tier", "vip"),
        )
        .expect("query build");
    b.try_query(
        "vip_orders",
        Query::from("orders")
            .with_scope(Rc::clone(&scope.resolver))
            .where_eq(
                "user",
                vips.first()
                    .field(
                        scope.resolver.as_ref(),
                        [NavStepInput::Key("name".to_string())],
                    )
                    .unwrap(),
            ),
    )
    .expect("query build");
    let req = b.try_build().unwrap();

    let resp = shamir.execute("testdb", &req).await.unwrap();

    // Stage 1: vips -> Alice
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    // Stage 2: vip_orders -> Alice's orders (2)
    assert_eq!(resp.results[&OpSlot(1)].records.len(), 2);
    assert_eq!(resp.execution_plan.len(), 2);
}
// ============================================================================
// Error: unknown database
// ============================================================================
#[tokio::test]
async fn test_execute_unknown_db() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.try_query("r", Query::from("users")).expect("query build");
    let req = b.try_build().unwrap();

    let err = shamir.execute("nonexistent", &req).await.unwrap_err();
    match err {
        crate::query::batch::BatchError::QueryError { code, message, .. } => {
            assert_eq!(
                code.as_deref(),
                Some("unknown_db"),
                "missing database must carry the typed unknown_db code: {message}"
            );
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}
// ============================================================================
// CreateRepo via the wire/execute path persists the repo to the catalogue
// ============================================================================

/// Re-open the system store, retrying briefly while the previous session's
/// store still holds the redb file lock (the MemBuffer-wrapped store releases
/// the lock a few ms after the owning `ShamirDb` is dropped). Mirrors the
/// helper in `system_metadata_tests`.
async fn reinit_with_retry(sys_path: std::path::PathBuf) -> ShamirDb {
    use crate::shamir_db::SystemStoreConfig;
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone())).await {
            Ok(shamir) => return shamir,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
    ShamirDb::init(SystemStoreConfig::Fjall(sys_path))
        .await
        .expect("system store still locked after retries")
}

/// A repo created through the wire/execute `CreateRepo` op must be persisted
/// to the system-store catalogue and re-attached after a restart -- symmetry
/// with `CreateTable` (which already routed through the persisting
/// `ShamirDb::add_table`).
///
/// The executor only accepts the `in_memory` engine for wire DDL, so the
/// repo's *data* legitimately does not survive a process restart; what must
/// survive is the catalogue *record* (re-attached as a fresh empty repo). The
/// system store itself is disk-backed (redb) so the record is durable across
/// the drop/reinit. Before this fix `CreateRepo` called the in-memory-only
/// `DbInstance::add_repo`, so the record was absent on restart.
#[tokio::test]
async fn create_repo_via_execute_persists_to_catalogue() {
    use crate::shamir_db::SystemStoreConfig;
    use shamir_query_builder::ddl;

    let sys_dir = tempfile::tempdir().unwrap();
    let sys_path = sys_dir.path().join("system.redb");

    // === Session 1: create a repo via the wire/execute CreateRepo op ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("production").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("events_repo")
                .engine("in_memory")
                .tables(["events"]),
        );
        let req = b.try_build().unwrap();
        let resp = shamir.execute("production", &req).await.unwrap();
        // payload order: created_repo, created, existed
        let vals = admin_dvals(&resp.results[&OpSlot(0)].records[0]);
        assert_eq!(admin_str(vals, 0), Some("events_repo"));
        assert_eq!(admin_bool(vals, 1), Some(true));
        assert_eq!(admin_bool(vals, 2), Some(false));

        // Persisted to the catalogue immediately (not just in-memory).
        let repos = shamir.system_store().load_repositories().await.unwrap();
        assert!(
            repos
                .iter()
                .any(|r| r["repo_name"] == "events_repo" && r["db_name"] == "production"),
            "CreateRepo must persist the repo record to the system store"
        );
        // Its inline table is persisted too.
        let tables = shamir.system_store().load_tables().await.unwrap();
        assert!(
            tables.iter().any(|t| t["db_name"] == "production"
                && t["repo_name"] == "events_repo"
                && t["table_name"] == "events"),
            "CreateRepo must persist the inline table catalogue"
        );
        assert!(tables
            .iter()
            .find(|t| t["table_name"] == "events")
            .unwrap()
            .get("store_id")
            .is_some());
    }

    // === Session 2: re-init over the SAME system store ===
    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("production").expect("db restored");
    assert!(
        db.has_repo("events_repo"),
        "repo created via execute must be re-attached from the catalogue after restart"
    );
    assert!(
        db.has_table("events_repo", "events"),
        "the repo's inline table must be restored after restart"
    );
}

/// A repo dropped through the wire/execute `DropRepo` op must be removed from
/// the catalogue and must NOT resurrect after a restart -- symmetry with
/// `CreateRepo`.
#[tokio::test]
async fn drop_repo_via_execute_clears_catalogue() {
    use crate::shamir_db::SystemStoreConfig;
    use shamir_query_builder::ddl;

    let sys_dir = tempfile::tempdir().unwrap();
    let sys_path = sys_dir.path().join("system.redb");

    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("production").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo("cr", ddl::create_repo("scratch_repo").engine("in_memory"));
        let create = b.try_build().unwrap();
        shamir.execute("production", &create).await.unwrap();

        let mut b = Batch::new();
        b.id(2);
        b.try_op("dr", ddl::drop_repo("scratch_repo").hmac("x"))
            .expect("build op");
        let drop_req = b.try_build().expect("batch request encoding");
        let resp = shamir.execute("production", &drop_req).await.unwrap();
        // payload order: dropped_repo, existed
        let vals = admin_dvals(&resp.results[&OpSlot(0)].records[0]);
        assert_eq!(admin_str(vals, 0), Some("scratch_repo"));
        assert_eq!(admin_bool(vals, 1), Some(true));

        let repos = shamir.system_store().load_repositories().await.unwrap();
        assert!(
            !repos.iter().any(|r| r["repo_name"] == "scratch_repo"),
            "DropRepo must remove the repo record from the system store"
        );
    }

    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("production").expect("db restored");
    assert!(
        !db.has_repo("scratch_repo"),
        "dropped repo must not resurrect after restart"
    );
}
// ============================================================================
// Error: unknown repo
// ============================================================================
#[tokio::test]
async fn test_execute_unknown_repo() {
    let shamir = setup_shamir().await;

    // Use a TableRef with a nonexistent repo (array format: ["repo", "table"])
    let mut b = Batch::new();
    b.id(1);
    b.try_query("r", Query::with_repo("nonexistent", "users"))
        .expect("query build");
    let req = b.try_build().unwrap();

    let err = shamir.execute("testdb", &req).await.unwrap_err();
    match err {
        crate::query::batch::BatchError::QueryError { code, message, .. } => {
            assert!(
                code.is_none(),
                "a missing repository keeps the untagged parent shape, never unknown_db: {message}"
            );
            assert!(
                message.contains("Repository 'nonexistent' not found"),
                "missing repository diagnostic must name the repo: {message}"
            );
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}
// ============================================================================
// Path-traversal rejection in CreateRepo / CreateDb (audit fix 1)
// ============================================================================
#[tokio::test]
async fn create_repo_rejects_dotdot_name() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("..").engine("in_memory"));
    let req = b.try_build().unwrap();
    let err = shamir.execute("testdb", &req).await.unwrap_err();
    let msg = format!("{:?}", err);
    assert!(
        msg.contains("disallowed") || msg.contains("'.'") || msg.contains("repo_name"),
        "expected path-traversal rejection, got: {msg}"
    );
}
#[tokio::test]
async fn create_repo_rejects_slash_in_name() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("a/b").engine("in_memory"));
    let req = b.try_build().unwrap();
    let err = shamir.execute("testdb", &req).await.unwrap_err();
    let msg = format!("{:?}", err);
    assert!(
        msg.contains("disallowed") || msg.contains("repo_name"),
        "expected path-traversal rejection, got: {msg}"
    );
}
#[tokio::test]
async fn create_repo_accepts_valid_name() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("my-repo_01").engine("in_memory"));
    let req = b.try_build().unwrap();
    let resp = shamir.execute("testdb", &req).await.unwrap();
    // payload order: created_repo, created, existed
    let vals = admin_dvals(&resp.results[&OpSlot(0)].records[0]);
    assert_eq!(admin_str(vals, 0), Some("my-repo_01"));
    assert_eq!(admin_bool(vals, 1), Some(true));
    assert_eq!(admin_bool(vals, 2), Some(false));
}
#[tokio::test]
async fn create_db_rejects_dotdot_name() {
    use shamir_query_builder::ddl;

    let shamir = ShamirDb::init_memory().await.unwrap();
    let mut b = Batch::new();
    b.id(1);
    b.create_db("cd", ddl::create_db(".."));
    let req = b.try_build().unwrap();
    // Use execute_as with System actor so the unknown-db auth check
    // passes; we need to reach CreateDb validation.
    // Actually, CreateDb is an admin op so we just use execute.
    // The db_name param here is just routing -- the create_db value is
    // the payload. We need a db that exists.
    shamir.create_db("testdb").await.expect("create_db");
    let err = shamir.execute("testdb", &req).await.unwrap_err();
    let msg = format!("{:?}", err);
    assert!(
        msg.contains("disallowed") || msg.contains("'.'") || msg.contains("db_name"),
        "expected path-traversal rejection, got: {msg}"
    );
}
// ============================================================================
// #546 — create-DB / create-repo TOCTOU close
// ============================================================================
//
// `handle_create_db` / `handle_create_repo` used to do exists-check ->
// authorize -> create with no atomicity between the exists-check and the
// create call. Two concurrent `CREATE ... IF NOT EXISTS` calls for the SAME
// name could both observe "does not exist" and both proceed — an
// idempotency/duplicate-create hazard (not a rights bypass: `create_db_as`/
// `add_repo_as` still enforce ACL end-to-end). `db_create_lock` /
// `repo_create_locks` now serialise the whole sequence per name.
//
// Two complementary tests per op:
//
// 1. `..._if_not_exists_is_consistent` fires both calls via `tokio::join!`
//    (the same pattern `test_create_group_concurrent_distinct_ids` in
//    group_tests.rs uses) and asserts the end state is consistent (exactly
//    one "created", one "existed"). NOTE (honesty about what this proves):
//    with `#[tokio::test]`'s default single-threaded runtime and an
//    in-memory system store, neither task's `.await` points actually
//    return `Poll::Pending` before the fix, so `tokio::join!` does NOT
//    reliably force the interleaving that would reproduce the pre-fix
//    double-create — this test passed even with the lock temporarily
//    disabled during development (verified manually; not a suitable RED
//    proof on its own). It is kept because it's still a real regression
//    guard for the END STATE (no duplicate/ghost row), and it's the
//    established pattern for this kind of test in this codebase.
// 2. `..._lock_actually_serialises_holders` is the DETERMINISTIC proof:
//    it manually acquires the exposed `db_create_lock()` /
//    `repo_create_locks()` guard from OUTSIDE `handle_create_db`/
//    `handle_create_repo` (simulating "another create is mid-flight"),
//    spawns a concurrent `execute(...)` call, and asserts that call is
//    still pending after a bounded wait — then releases the guard and
//    confirms the call completes. This proves the lock genuinely brackets
//    the handler's critical section (the actual property the fix
//    provides), independent of whether the in-memory backend happens to
//    yield at the right point. A full `BackfillPauseHook`-style seam
//    (#534/#538) inside the handler itself would give an even tighter
//    reproduction of the ORIGINAL exists-check race, but is a
//    disproportionately large addition for this LOW-severity item — see
//    the task's closing report for the scoped-down follow-up.
#[tokio::test]
async fn concurrent_create_db_if_not_exists_is_consistent() {
    use shamir_query_builder::ddl;

    let shamir = ShamirDb::init_memory().await.unwrap();

    let make_req = || {
        let mut b = Batch::new();
        b.id(1);
        b.create_db("cd", ddl::create_db("racedb").if_not_exists());
        b.try_build().unwrap()
    };
    let req_a = make_req();
    let req_b = make_req();

    // `execute` needs an existing db for the routing db_name param (the
    // CreateDb payload names the NEW db); route through the system db like
    // the existing dotdot test does — any pre-existing db works here since
    // CreateDb's own ACL target is Root, not the routing db.
    shamir.create_db("router").await.expect("create_db");

    let (r1, r2) = tokio::join!(
        shamir.execute("router", &req_a),
        shamir.execute("router", &req_b),
    );

    let resp1 = r1.expect("first create_db (if_not_exists) must succeed");
    let resp2 = r2.expect("second create_db (if_not_exists) must succeed");

    // create_db payload order: created, existed, db
    let v1 = admin_dvals(&resp1.results[&OpSlot(0)].records[0]);
    let v2 = admin_dvals(&resp2.results[&OpSlot(0)].records[0]);
    let created1 = admin_bool(v1, 0);
    let created2 = admin_bool(v2, 0);
    let existed1 = admin_bool(v1, 1);
    let existed2 = admin_bool(v2, 1);

    // Exactly one call must have actually created the database; the other
    // must observe it as already-existing. Both racing to "created" (or
    // both to "existed", which would mean the db was never created) is the
    // TOCTOU bug this test guards against.
    let created_count = [created1, created2]
        .iter()
        .filter(|c| **c == Some(true))
        .count();
    let existed_count = [existed1, existed2]
        .iter()
        .filter(|c| **c == Some(true))
        .count();
    assert_eq!(
        created_count, 1,
        "exactly one concurrent create_db(if_not_exists) call must report created=true \
         (created1={created1:?}, created2={created2:?})"
    );
    assert_eq!(
        existed_count, 1,
        "exactly one concurrent create_db(if_not_exists) call must report existed=true \
         (existed1={existed1:?}, existed2={existed2:?})"
    );

    // The database itself must exist exactly once (no duplicate/ghost state).
    assert!(shamir.has_db("racedb"));
}
#[tokio::test]
async fn concurrent_create_repo_if_not_exists_is_consistent() {
    use shamir_query_builder::ddl;

    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");

    let make_req = || {
        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("racerepo")
                .engine("in_memory")
                .if_not_exists(),
        );
        b.try_build().unwrap()
    };
    let req_a = make_req();
    let req_b = make_req();

    let (r1, r2) = tokio::join!(
        shamir.execute("testdb", &req_a),
        shamir.execute("testdb", &req_b),
    );

    let resp1 = r1.expect("first create_repo (if_not_exists) must succeed");
    let resp2 = r2.expect("second create_repo (if_not_exists) must succeed");

    // create_repo(if_not_exists) payload order: created_repo, created, existed
    let v1 = admin_dvals(&resp1.results[&OpSlot(0)].records[0]);
    let v2 = admin_dvals(&resp2.results[&OpSlot(0)].records[0]);
    let created1 = admin_bool(v1, 1);
    let created2 = admin_bool(v2, 1);
    let existed1 = admin_bool(v1, 2);
    let existed2 = admin_bool(v2, 2);

    let created_count = [created1, created2]
        .iter()
        .filter(|c| **c == Some(true))
        .count();
    let existed_count = [existed1, existed2]
        .iter()
        .filter(|c| **c == Some(true))
        .count();
    assert_eq!(
        created_count, 1,
        "exactly one concurrent create_repo(if_not_exists) call must report created=true \
         (created1={created1:?}, created2={created2:?})"
    );
    assert_eq!(
        existed_count, 1,
        "exactly one concurrent create_repo(if_not_exists) call must report existed=true \
         (existed1={existed1:?}, existed2={existed2:?})"
    );

    // The repo itself must exist exactly once.
    let db = shamir.get_db("testdb").unwrap();
    assert!(db.has_repo("racerepo"));
}
