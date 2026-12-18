//! Error handling and validation tests for the batch executor.

use std::rc::Rc;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::query::Query;
use shamir_query_builder::val;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::FieldId;
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{
    execute_batch_unchecked as execute_batch, AccessGate, Authorized, BatchError, BatchResolver,
    TableResolver,
};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use shamir_storage::error::{DbError, DbResult};

use super::super::common::{setup_resolver, TestResolver};

/// Every awaited call in this module is bounded, so a regression that parks
/// a call can never hang the suite.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

// ── dictionary scope ─────────────────────────────────────────────────

/// Interner-backed dictionary for the `users` table: touches every spelling
/// the test writes or navigates (`name`, and `id` for the qref nav steps)
/// so the built records carry the REAL `FieldId`s the table's interner
/// assigned, matching the ids the seeded rows are stored under.
async fn users_scope(resolver: &TestResolver) -> Rc<dyn FieldResolver> {
    let table = resolver
        .db
        .get_table(&resolver.repo, "users")
        .await
        .unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["name", "id"] {
        let key = interner
            .touch_ind(name)
            .expect("interner touch succeeds")
            .into_key();
        dict.touch(
            name,
            FieldId::new(key.id()).expect("interner ids are nonzero"),
        )
        .expect("valid field id");
    }
    table
        .interner()
        .persist()
        .await
        .expect("interner persist succeeds");
    Rc::new(dict)
}

// ============================================================================
// Circular dependency error
// ============================================================================

#[tokio::test]
async fn test_circular_dependency_error() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;

    // a depends on b, b depends on a
    let mut b = Batch::new();
    b.id(1);
    // We need to build numeric op-slot refs manually because Handle is
    // returned per registration and we'd need both slots before either is
    // registered. Use raw qref since it's a circular dep that can't be
    // expressed via `after`/`Handle`. Declared order fixes the slots:
    // "a" → slot 0, "b" → slot 1; `[0].id` navigation mirrors the old
    // `qref(alias, "[0].id")` shape.
    let ref_to_b = val::qref(
        1,
        &scope,
        [
            val::NavStepInput::Index(0),
            val::NavStepInput::Key("id".to_string()),
        ],
    )
    .expect("field must resolve");
    b.try_query(
        "a",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("id", ref_to_b),
    )
    .unwrap();
    let ref_to_a = val::qref(
        0,
        &scope,
        [
            val::NavStepInput::Index(0),
            val::NavStepInput::Key("id".to_string()),
        ],
    )
    .expect("field must resolve");
    b.try_query(
        "b",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("id", ref_to_a),
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        crate::query::batch::BatchError::CircularDependency { .. }
    ));
}

// ============================================================================
// Pre-validation: unknown table fails before execution
// ============================================================================

#[tokio::test]
async fn test_unknown_table_fails_early() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "good",
        write::insert("users").row(doc().set("name", "Alice").unwrap()),
        &scope,
    )
    .unwrap();
    b.try_query("bad", Query::from("nonexistent_table"))
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap_err();
    // Should fail with table not found error BEFORE any execution
    assert!(matches!(
        err,
        crate::query::batch::BatchError::QueryError { .. }
    ));
}

// ============================================================================
// Parity: an ABSENT table and an EXISTING-but-CLOSED table answer the SAME
// refusal (no existence oracle)
// ============================================================================

/// Repo `default` holding exactly one table, `items` — the "exists but is
/// closed" side of the pair.
struct ItemsResolver {
    db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for ItemsResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table(&table_ref.repo, &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for ItemsResolver {
    async fn resolve_repo(&self, repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo(repo_name)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{repo_name}' not found")))
    }
}

async fn setup_items_resolver() -> ItemsResolver {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("items")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    ItemsResolver { db }
}

/// Allows everything except a TABLE `Read` — the closed table of the pair.
struct ClosedTableGate;

#[async_trait::async_trait]
impl AccessGate for ClosedTableGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        if action == Action::Read && matches!(path, ResourcePath::Table { .. }) {
            return Err(AccessError {
                actor: actor.clone(),
                path: path.to_string(),
                action,
            });
        }
        Ok(())
    }
}

/// The pair sends the SAME request shape (same id, same alias, one read);
/// only the table NAME differs, and that name must not survive anywhere in
/// the refusal.
fn single_read_batch(alias: &str, table: &str) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    b.try_query(alias, Query::with_repo("default", table))
        .unwrap();
    // Name-only placeholder scope: the engine's FK1 §A slot lookup matches the
    // request scope table by repo name; the fence is validated at the
    // shamir-db admission boundary. Required so the refusal under test stays
    // `unknown_table` instead of `unknown_repo_scope`.
    b.scopes([shamir_query_types::read::ScopeTable {
        repo: "default".to_string(),
        incarnation: Vec::new(),
    }]);
    b.build()
}

/// `(code, alias, message)` of a refusal — the whole observable refusal.
fn refusal(error: &BatchError) -> (Option<String>, String, String) {
    match error {
        BatchError::QueryError {
            alias,
            message,
            code,
        } => (code.clone(), alias.clone(), message.clone()),
        other => panic!("expected a QueryError refusal, got {other:?}"),
    }
}

/// Parity: `items` EXISTS but closed (its Read is denied) and
/// `absent_table` does not exist at all. Both must answer the ONE fixed
/// refusal — identical code, alias and message — and neither may echo the
/// table name or the alias.
///
/// mutant: keeping the two current refusals (`access_denied` + the gate
/// diagnostic for the closed table, `unknown_table` + `"Table '…' in repo
/// '…' not found: …"` for the absent one) makes the messages (and codes)
/// differ, so this test fails on the parent.
#[tokio::test]
async fn absent_and_closed_table_read_refusals_are_identical() {
    let resolver = tokio::time::timeout(CALL_TIMEOUT, setup_items_resolver())
        .await
        .expect("setup must be bounded by CALL_TIMEOUT");

    let closed_req = single_read_batch("items_alias", "items");
    let absent_req = single_read_batch("items_alias", "absent_table");

    let closed = tokio::time::timeout(
        CALL_TIMEOUT,
        Authorized::authorize(&closed_req, Actor::User(7), "default", &ClosedTableGate),
    )
    .await
    .expect("authorization must be bounded by CALL_TIMEOUT")
    .unwrap_err();
    let absent = tokio::time::timeout(
        CALL_TIMEOUT,
        execute_batch(&absent_req, &resolver, None, None, Actor::System, "default"),
    )
    .await
    .expect("execution must be bounded by CALL_TIMEOUT")
    .unwrap_err();

    assert_eq!(
        refusal(&closed),
        refusal(&absent),
        "an absent table and a closed table must answer the identical refusal"
    );
    assert_eq!(
        refusal(&closed),
        (
            Some("unknown_table".to_string()),
            String::new(),
            "table is unavailable".to_string()
        )
    );

    let (_, alias, message) = refusal(&absent);
    assert!(
        !message.contains("items") && !message.contains("absent_table"),
        "the refusal must not echo the table name: {message}"
    );
    assert!(
        !alias.contains("items_alias"),
        "the refusal must not echo the alias: {alias}"
    );
}

/// A missing PARENT (repository) is NOT an absent table: it keeps the
/// pre-parity `code: None` shape so an absent repository never
/// impersonates `unknown_table` (and never becomes an existence oracle for
/// the tables inside it).
#[tokio::test]
async fn absent_repository_is_not_reported_as_unknown_table() {
    let resolver = tokio::time::timeout(CALL_TIMEOUT, setup_items_resolver())
        .await
        .expect("setup must be bounded by CALL_TIMEOUT");
    let wire_scope = shamir_query_types::read::ScopeTable {
        repo: "other_repo".to_string(),
        incarnation: default_repo_scope(&resolver.db).await.incarnation,
    };

    let mut b = Batch::new();
    b.id(1);
    b.try_query("items_alias", Query::with_repo("other_repo", "items"))
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = tokio::time::timeout(
        CALL_TIMEOUT,
        execute_batch(&req, &resolver, None, None, Actor::System, "default"),
    )
    .await
    .expect("execution must be bounded by CALL_TIMEOUT")
    .unwrap_err();

    let (code, alias, message) = refusal(&err);
    assert_eq!(
        code, None,
        "a missing repository must keep the existing shape, not unknown_table"
    );
    // Numeric labels are debug-only: the error carries the op slot rendering.
    assert_eq!(alias, "0", "single-op batch reports slot 0");
    assert_eq!(
        message,
        "Table 'items' in repo 'other_repo' not found: Item not found: Repository 'other_repo' not found"
    );
}

// ============================================================================
// Request ID echoed in response
// ============================================================================

/// The numeric client-provided request id is echoed verbatim by the
/// response (`BatchRequest.id: u64` → `BatchResponse.id: u64`).
///
/// NOTE: the pre-field-id wire API also admitted string request ids
/// (`Batch::id("req-42")` echoed as `QueryValue::Str`). String ids have no
/// representation in the field-id wire API (`BatchRequest.id` is `u64` and
/// `BatchResponse.id` is `u64`; a batch `name` is presentation-only and is
/// never serialized or echoed), so that half of the old test has no
/// migrated equivalent.
#[tokio::test]
async fn test_request_id_echoed() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;

    // Numeric ID
    let mut b = Batch::new();
    b.id(123);
    b.try_query("q", Query::from("users")).unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(resp.id, 123);
}
