//! Regression tests for the type-level authorization seam (#1199) —
//! [`Authorized`]/[`AccessGate`] in `authorized.rs`.
//!
//! These tests prove the enforcement mechanism actually blocks an
//! unauthorized call (not just that the types compile): a denying
//! [`AccessGate`] stops [`Authorized::authorize`] from ever minting a
//! token, and — because [`execute_batch`] takes `Authorized<'_>` by value,
//! not a raw `&BatchRequest` + `Actor` pair — there is no `Authorized`
//! value left to hand it. A permissive gate, by contrast, mints a token
//! that `execute_batch` genuinely executes against.

use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::write;
use shamir_query_types::batch::{BatchOp, QueryEntry, SubBatchOp};
use shamir_query_types::read::{FieldId, OpSlot};

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{
    execute_batch, AccessGate, Authorized, BatchError, BatchResolver, TableResolver,
};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use shamir_storage::error::DbResult;
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};
use shamir_types::types::common::new_map;

/// Every awaited call in this module is bounded, so a regression that parks
/// a call can never hang the suite.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Test dictionary scope for the fluent `Query` builder: every read in this
/// module is a bare table scan with no textual field paths, so an empty
/// (fixed-id) dictionary suffices — it exists only so `try_query` has a
/// scope to lower against.
fn scope() -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("name", FieldId::new(1).unwrap()).unwrap();
    Rc::new(dict)
}

// ============================================================================
// Test gates
// ============================================================================

/// Denies every `(actor, path, action)` triple.
struct DenyGate;

#[async_trait::async_trait]
impl AccessGate for DenyGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        Err(AccessError {
            actor: actor.clone(),
            path: path.to_string(),
            action,
        })
    }
}

/// Allows every `(actor, path, action)` triple.
struct AllowGate;

#[async_trait::async_trait]
impl AccessGate for AllowGate {
    async fn check(
        &self,
        _actor: &Actor,
        _path: &ResourcePath,
        _action: Action,
    ) -> Result<(), AccessError> {
        Ok(())
    }
}

/// Allows every `(actor, path, action)` triple except one: `self.action` on
/// a `Table` path. Used to prove the read-refusal parity rule (a table READ
/// denial is masked as `unknown_table`; other table actions are not).
struct DenyTableGate {
    action: Action,
}

#[async_trait::async_trait]
impl AccessGate for DenyTableGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        if action == self.action && matches!(path, ResourcePath::Table { .. }) {
            return Err(AccessError {
                actor: actor.clone(),
                path: path.to_string(),
                action,
            });
        }
        Ok(())
    }
}

/// Allows every triple except one: the DATABASE resource. Used to prove a
/// repository-visibility (database) denial is NOT folded into the table
/// refusal — it keeps `access_denied` and the gate's own diagnostic.
struct DenyDatabaseGate;

#[async_trait::async_trait]
impl AccessGate for DenyDatabaseGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        if matches!(path, ResourcePath::Database { .. }) {
            return Err(AccessError {
                actor: actor.clone(),
                path: path.to_string(),
                action,
            });
        }
        Ok(())
    }
}

/// Allows every triple, but records what it saw — used to prove
/// `Authorized::authorize`'s recursive walk (via `collect_required_access`)
/// still reaches nested `Batch`/`ForEach` bodies after the per-op
/// authorization loop moved out of `shamir-db` and into this seam.
#[derive(Default)]
struct RecordingGate {
    seen: Mutex<Vec<(Actor, ResourcePath, Action)>>,
}

#[async_trait::async_trait]
impl AccessGate for RecordingGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        self.seen
            .lock()
            .unwrap()
            .push((actor.clone(), path.clone(), action));
        Ok(())
    }
}

// ============================================================================
// Minimal resolver (only needed for the one test that actually executes)
// ============================================================================

struct TestResolver {
    db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for TestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table("default", &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TestResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound("repo 'default' not found".into())
            })
    }
}

async fn setup_resolver() -> TestResolver {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    TestResolver { db }
}

// ============================================================================
// Tests
// ============================================================================

/// A denying gate stops `Authorized::authorize` from minting a token —
/// there is nothing left to pass to `execute_batch`.
#[tokio::test]
async fn deny_gate_blocks_authorization() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("q1", Query::from("users").with_scope(scope()))
        .unwrap();
    let req = b.build();

    let err = Authorized::authorize(&req, Actor::User(7), "test", &DenyGate)
        .await
        .unwrap_err();
    match err {
        BatchError::QueryError { code, .. } => {
            assert_eq!(code.as_deref(), Some("access_denied"));
        }
        other => panic!("expected QueryError{{code: access_denied}}, got {other:?}"),
    }
}

/// The DB-visibility check runs even for a batch with ZERO data ops (no
/// `(Action, ResourcePath)` pairs for `collect_required_access` to find) —
/// proving authorization isn't skipped just because the per-op loop has
/// nothing to iterate.
#[tokio::test]
async fn deny_gate_blocks_even_an_empty_batch() {
    let mut b = Batch::new();
    b.id(1);
    let req = b.build(); // no queries at all

    let err = Authorized::authorize(&req, Actor::User(1), "test", &DenyGate)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        BatchError::QueryError { code, .. } if code.as_deref() == Some("access_denied")
    ));
}

/// A permissive gate mints a real token, and `execute_batch` genuinely
/// executes against it — contrasted with `deny_gate_blocks_authorization`
/// to prove the two gates produce genuinely different observable outcomes,
/// not just different names.
#[tokio::test]
async fn allow_gate_authorizes_and_execute_batch_runs() {
    let resolver = setup_resolver().await;

    let mut b = Batch::new();
    b.id(1);
    b.try_query("q1", Query::from("users").with_scope(scope()))
        .unwrap();
    let req = b.build();

    let auth = Authorized::authorize(&req, Actor::System, "test", &AllowGate)
        .await
        .unwrap();
    let resp = execute_batch(auth, &resolver, None, None)
        .await
        .expect("execute_batch must run once a token is minted");
    assert!(resp.results.contains_key(&OpSlot(0)));
}

/// `collect_required_access`'s recursive walk into nested `Batch` bodies
/// (the #660-class fix) still runs from INSIDE `Authorized::authorize`
/// after the per-op loop moved here from `shamir-db`'s `execute_as` (#1199)
/// — a table only reachable through a nested `BatchOp::Batch` must still
/// reach the gate.
#[tokio::test]
async fn authorize_recurses_into_nested_batch_ops() {
    let mut inner_b = Batch::new();
    inner_b.id(2);
    inner_b
        .try_query("inner_read", Query::from("orders").with_scope(scope()))
        .unwrap();
    let inner_req = inner_b.build();

    let sub_entry = QueryEntry {
        op: BatchOp::Batch(SubBatchOp {
            batch: inner_req,
            bind: new_map(),
        }),
        return_result: true,
        abort_on_skip: false,
        after: Vec::new(),
        when: None,
    };

    let mut outer_b = Batch::new();
    outer_b.id(1);
    outer_b
        .try_query("outer_read", Query::from("users").with_scope(scope()))
        .unwrap();
    let mut outer_req = outer_b.build();
    // The sub-batch is the second declared op of the outer request.
    outer_req.queries.insert(OpSlot(1), sub_entry);

    let gate = RecordingGate::default();
    Authorized::authorize(&outer_req, Actor::User(3), "test", &gate)
        .await
        .unwrap();

    let seen = gate.seen.lock().unwrap();
    assert!(
        seen.iter().any(|(_, path, _)| matches!(
            path,
            ResourcePath::Table { table, .. } if table == "orders"
        )),
        "nested Batch body's inner op must reach the gate; saw: {seen:?}"
    );
    assert!(
        seen.iter().any(|(_, path, _)| matches!(
            path,
            ResourcePath::Table { table, .. } if table == "users"
        )),
        "outer op must also reach the gate; saw: {seen:?}"
    );
}

/// Read-refusal parity: a denied TABLE `Read` answers the ONE fixed table
/// refusal — `unknown_table` with the text `"table is unavailable"` — the
/// SAME refusal every read path answers for an ABSENT table, so an
/// unauthorized caller cannot tell a closed table from a missing one.
///
/// WITHOUT the mapping the denial carries `access_denied` (and the gate's
/// own diagnostic naming the table), which — because the table ACL is open
/// by default for a name with no catalogue record — can only ever be
/// observed for a table that exists: that difference IS the oracle.
#[tokio::test]
async fn denied_table_read_reports_unknown_table() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("q1", Query::from("users").with_scope(scope()))
        .unwrap();
    let req = b.build();

    let err = tokio::time::timeout(
        CALL_TIMEOUT,
        Authorized::authorize(
            &req,
            Actor::User(7),
            "test",
            &DenyTableGate {
                action: Action::Read,
            },
        ),
    )
    .await
    .expect("authorization must be bounded by CALL_TIMEOUT")
    .unwrap_err();
    match err {
        BatchError::QueryError {
            alias,
            message,
            code,
        } => {
            assert_eq!(code.as_deref(), Some("unknown_table"));
            assert_eq!(alias, "");
            assert_eq!(message, "table is unavailable");
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}

/// A DATABASE (repo-visibility) denial runs before any table is resolved,
/// so it discloses nothing about a table and keeps `access_denied` with the
/// gate's own diagnostic — it is NOT the fixed table refusal.
#[tokio::test]
async fn denied_database_read_keeps_access_denied() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("q1", Query::from("users").with_scope(scope()))
        .unwrap();
    let req = b.build();

    let err = tokio::time::timeout(
        CALL_TIMEOUT,
        Authorized::authorize(&req, Actor::User(7), "test", &DenyDatabaseGate),
    )
    .await
    .expect("authorization must be bounded by CALL_TIMEOUT")
    .unwrap_err();
    assert_eq!(err.code(), Some("access_denied"));
    match err {
        BatchError::QueryError { message, .. } => {
            assert_ne!(
                message, "table is unavailable",
                "a database-level denial must not reuse the table refusal"
            );
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}

/// The masking is READ-only: a denied table WRITE keeps `access_denied`
/// (writes/DDL are not existence-masked by this rule).
#[tokio::test]
async fn denied_table_write_keeps_access_denied() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "i1",
        write::insert("users").row(write::doc().set("name", "Alice").unwrap()),
        scope().as_ref(),
    )
    .unwrap();
    let req = b.build();

    let err = Authorized::authorize(
        &req,
        Actor::User(7),
        "test",
        &DenyTableGate {
            action: Action::Create,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), Some("access_denied"));
}

/// Permits table CREATE while denying table READ. Used for the #2196 rule:
/// an insert with `on_conflict` returns the EXISTING row's contents, so its
/// request must require BOTH `Create` and `Read` — a gate that grants
/// Create alone must NOT mint a token, while the same request stays
/// authorized (Create-only) when it carries no `on_conflict`.
struct AllowCreateDenyReadGate;

#[async_trait::async_trait]
impl AccessGate for AllowCreateDenyReadGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        if matches!(path, ResourcePath::Table { .. }) && action == Action::Read {
            return Err(AccessError {
                actor: actor.clone(),
                path: path.to_string(),
                action,
            });
        }
        Ok(())
    }
}

/// #2196: an `on_conflict` insert under a gate that permits Create but
/// denies Read must be REFUSED — the existing-row contents the op can
/// return are a Read, so authorization requires both actions.
#[tokio::test]
async fn on_conflict_insert_requires_read_beyond_create() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "i1",
        write::insert("users")
            .row(write::doc().set("name", "Alice").unwrap())
            .on_conflict_select(scope().as_ref(), ["name"])
            .unwrap(),
        scope().as_ref(),
    )
    .unwrap();
    let req = b.build();

    let err = Authorized::authorize(&req, Actor::User(7), "test", &AllowCreateDenyReadGate)
        .await
        .unwrap_err();
    // The table-Read denial answers the fixed table refusal (read-refusal
    // parity) — the point is that it is denied AT ALL under a Create-allowing
    // gate, which pre-#2196 would have minted a token.
    assert_eq!(err.code(), Some("unknown_table"));
}

/// #2196, the allow side: the SAME `on_conflict` insert clears a gate that
/// permits both Create and Read — the requirement is additive, not a
/// blanket refusal.
#[tokio::test]
async fn on_conflict_insert_authorized_when_create_and_read_allowed() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "i1",
        write::insert("users")
            .row(write::doc().set("name", "Alice").unwrap())
            .on_conflict_select(scope().as_ref(), ["name"])
            .unwrap(),
        scope().as_ref(),
    )
    .unwrap();
    let req = b.build();

    Authorized::authorize(&req, Actor::User(7), "test", &AllowGate)
        .await
        .expect("Create+Read allowed gate must mint a token");
}

/// Plain inserts are UNCHANGED by #2196: without `on_conflict` the same
/// Read-denying / Create-allowing gate still authorizes (Create-only).
#[tokio::test]
async fn plain_insert_ignores_read_denial() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "i1",
        write::insert("users").row(write::doc().set("name", "Alice").unwrap()),
        scope().as_ref(),
    )
    .unwrap();
    let req = b.build();

    Authorized::authorize(&req, Actor::User(7), "test", &AllowCreateDenyReadGate)
        .await
        .expect("plain insert keeps Create-only semantics");
}
