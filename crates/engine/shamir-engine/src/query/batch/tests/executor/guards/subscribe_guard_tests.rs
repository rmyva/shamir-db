//! Tests for subscription feature-gate rejections (Etap 2, Live Subscriptions v1.1).

use std::rc::Rc;
use std::time::Duration;

use shamir_query_builder::batch::subscribe::{SourceBuilder, Subscribe};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::LocalFieldDictionary;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::TableRef;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{
    execute_batch_unchecked as execute_batch, AccessGate, Authorized, BatchError, BatchResolver,
    TableResolver,
};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use shamir_storage::error::DbResult;
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};
use shamir_types::core::interner::TouchInd;

/// Every awaited call in this module is bounded, so a regression that parks
/// a call can never hang the suite.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

struct TestResolver {
    db: DbInstance,
    repo: String,
}

#[async_trait::async_trait]
impl TableResolver for TestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        // A source naming its repo resolves there; an unnamed one is the default.
        let repo = if table_ref.repo.is_empty() {
            self.repo.as_str()
        } else {
            table_ref.repo.as_str()
        };
        self.db.get_table(repo, &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TestResolver {
    async fn resolve_repo(&self, repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        // Back repo lookups with the real in-memory repos: the source
        // classification consults the catalogue (`resolve_repo`) to tell an
        // absent TABLE from an absent PARENT. An unnamed repo is the default.
        let name = if repo_name.is_empty() {
            self.repo.as_str()
        } else {
            repo_name
        };
        self.db
            .get_repo(name)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound(format!("Repository '{name}' not found"))
            })
    }
}

async fn setup_resolver() -> TestResolver {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users"), TableConfig::new("orders")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    TestResolver {
        db,
        repo: "default".to_string(),
    }
}

/// Catalogue preflight reports every source present except `absent_items`;
/// this also permits a second-repository source to reach availability checks.
struct CatalogueGate;

#[async_trait::async_trait]
impl AccessGate for CatalogueGate {
    fn table_probe_supported(&self) -> bool {
        true
    }

    async fn check(
        &self,
        _actor: &Actor,
        _path: &ResourcePath,
        _action: Action,
    ) -> Result<(), AccessError> {
        Ok(())
    }

    async fn table_read_exists(
        &self,
        _db_name: &str,
        _repo_name: &str,
        table_name: &str,
    ) -> Result<Option<bool>, AccessError> {
        Ok(Some(table_name != "absent_items"))
    }
}

/// Closed-source gate: available source, but actor cannot read it.
struct ClosedSourceGate;

#[async_trait::async_trait]
impl AccessGate for ClosedSourceGate {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        if action == Action::Read
            && matches!(path, ResourcePath::Table { table, .. } if table == "closed_items")
        {
            return Err(AccessError {
                actor: actor.clone(),
                path: path.to_string(),
                action,
            });
        }
        Ok(())
    }
}

/// Interner-backed dictionary for the REAL `users` table of the default
/// repo: touch/persist the spellings the test filters reference and publish
/// their interner key ids as the [`FieldId`] scope. `never_present` is a
/// guard-only spelling that never matches any record; it is interned in the
/// same real interner so no fake ids are needed.
async fn interner_scope(db: &DbInstance, fields: &[&str]) -> Rc<LocalFieldDictionary> {
    let tbl = db.get_table("default", "users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in fields {
        match interner.touch_ind(name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => {
                dict.touch(
                    name,
                    FieldId::new(k.id()).expect("interner ids are nonzero"),
                )
                .expect("valid field id");
            }
        }
    }
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

fn skipped_nested_source_request(
    scope: &Rc<LocalFieldDictionary>,
    table: &str,
) -> shamir_query_types::batch::BatchRequest {
    let mut child = Batch::new();
    // The nested read names only a table — no field paths — so it binds no
    // dictionary scope; the `when` filter below uses the interner-backed one.
    let source = child
        .try_query("inner_read", Query::from(table))
        .expect("inner read lowered");
    child.when(
        &source,
        filter::is_not_null(scope.as_ref(), "never_present").expect("field resolved"),
    );

    let mut outer = Batch::new();
    outer.id(1);
    outer.sub_batch_no_bind("nested", child.build());
    outer.build()
}

/// Even though the nested read is guarded by a false `when`, source
/// availability preflight must happen before execution decides to skip it.
/// mutant: skipping preflight for the false branch grants the closed source
/// and lets the absent source through instead of producing the same refusal.
#[tokio::test]
async fn absent_and_closed_reads_in_skipped_nested_batch_refuse_identically() {
    let resolver = setup_resolver().await;
    let scope = interner_scope(&resolver.db, &["never_present"]).await;
    let closed_req = skipped_nested_source_request(&scope, "closed_items");
    let absent_req = skipped_nested_source_request(&scope, "absent_items");

    let closed = Authorized::authorize(&closed_req, Actor::User(7), "test", &ClosedSourceGate)
        .await
        .unwrap_err();
    let absent = Authorized::authorize(&absent_req, Actor::User(7), "test", &CatalogueGate)
        .await
        .unwrap_err();

    assert_eq!(
        refusal(&closed),
        refusal(&absent),
        "a skipped nested read must be preflighted before its false condition"
    );
    assert_eq!(
        refusal(&closed),
        (
            Some("unknown_table".to_string()),
            String::new(),
            "table is unavailable".to_string()
        )
    );
}

fn single_source_subscribe(alias: &str, table: &str) -> shamir_query_types::batch::BatchRequest {
    let sub_op = Subscribe::table(TableRef::with_repo("default", table)).build();
    let mut b = Batch::new();
    b.id(1);
    b.subscribe(alias, sub_op);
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

/// Parity pair: a subscription whose source EXISTS but is closed (its Read
/// is denied) and one whose source is ABSENT must answer the SAME fixed
/// `unknown_table` refusal, and hand out NO grant.
///
/// mutant: before parity `Authorized::authorize` never classified
/// subscription sources (they carry no `required_access` entry), so the
/// CLOSED source was GRANTED — a subscription id for a table the actor may
/// not read — while the absent source answered `table_not_found` with the
/// table name echoed. Both halves of this assertion fail on the parent.
#[tokio::test]
async fn absent_and_closed_subscription_sources_refuse_identically() {
    let closed_req = single_source_subscribe("sub1", "closed_items");
    let absent_req = single_source_subscribe("sub1", "absent_items");

    let closed = tokio::time::timeout(
        CALL_TIMEOUT,
        Authorized::authorize(&closed_req, Actor::User(7), "test", &ClosedSourceGate),
    )
    .await
    .expect("authorization must be bounded by CALL_TIMEOUT")
    .unwrap_err();
    let absent = tokio::time::timeout(
        CALL_TIMEOUT,
        Authorized::authorize(&absent_req, Actor::User(7), "test", &CatalogueGate),
    )
    .await
    .expect("authorization must be bounded by CALL_TIMEOUT")
    .unwrap_err();

    assert_eq!(
        refusal(&closed),
        refusal(&absent),
        "an absent source and a closed source must answer the identical refusal"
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
        !message.contains("closed_items") && !message.contains("absent_items"),
        "the refusal must not echo the source table: {message}"
    );
    assert!(
        !alias.contains("sub1"),
        "the refusal must not echo the alias: {alias}"
    );
}

#[tokio::test]
async fn absent_source_precedes_multi_repo_gate() {
    let request = |second_table: &str| {
        let first = SourceBuilder::table(TableRef::with_repo("default", "users")).build();
        let second = SourceBuilder::table(TableRef::with_repo("other_repo", second_table)).build();
        let mut batch = Batch::new();
        batch.id(1);
        batch.subscribe("multi", Subscribe::sources(vec![first, second]).build());
        batch.build()
    };
    let closed_req = request("closed_items");
    let absent_req = request("absent_items");
    let closed = Authorized::authorize(&closed_req, Actor::User(7), "test", &ClosedSourceGate)
        .await
        .unwrap_err();
    let absent = Authorized::authorize(&absent_req, Actor::User(7), "test", &CatalogueGate)
        .await
        .unwrap_err();
    assert_eq!(refusal(&closed), refusal(&absent));
    assert_eq!(
        refusal(&closed),
        (
            Some("unknown_table".into()),
            String::new(),
            "table is unavailable".into()
        )
    );
}

/// A gate that keeps the default probe (`table_probe_supported() == false`) is
/// trusted native-embedding policy: an existing, readable source is authorized
/// by `check` alone instead of being refused as unavailable.
///
/// Mutant: treating the default probe's `None` as an absent source refuses every
/// valid subscription of such a gate unconditionally.
#[tokio::test]
async fn subscription_through_a_gate_without_a_probe_is_authorized_by_check_alone() {
    let request = single_source_subscribe("sub1", "users");
    let authorized =
        Authorized::authorize(&request, Actor::User(7), "test", &ClosedSourceGate).await;
    assert!(
        authorized.is_ok(),
        "a gate without a probe must authorize a readable source: {authorized:?}"
    );
}

#[tokio::test]
async fn subscribe_multi_repo_rejected() {
    let db = DbInstance::with_repos(vec![
        RepoConfig {
            name: "default".to_string(),
            factory: BoxRepoFactory::in_memory(),
            tables: vec![TableConfig::new("users"), TableConfig::new("orders")],
        },
        RepoConfig {
            name: "other_repo".to_string(),
            factory: BoxRepoFactory::in_memory(),
            tables: vec![TableConfig::new("sessions")],
        },
    ])
    .await
    .unwrap();
    let resolver = TestResolver {
        db,
        repo: "default".to_string(),
    };
    let src1 = SourceBuilder::table(TableRef::with_repo("default", "users")).build();
    let src2 = SourceBuilder::table(TableRef::with_repo("other_repo", "sessions")).build();
    let mut batch = Batch::new();
    batch.id(1);
    batch.subscribe("sub1", Subscribe::sources(vec![src1, src2]).build());
    let err = execute_batch(&batch.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap_err();
    match &err {
        BatchError::QueryError { code, .. } => assert_eq!(
            code.as_deref(),
            Some("multi_repo_subscriptions_not_supported")
        ),
        other => panic!("expected QueryError with multi_repo code, got {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_with_filter_accepted() {
    let resolver = setup_resolver().await;
    let scope = interner_scope(&resolver.db, &["name"]).await;

    let src = SourceBuilder::table(TableRef::with_repo("default", "users"))
        .filter(
            filter::eq(
                scope.as_ref(),
                "name",
                FilterValue::String("alice".to_string()),
            )
            .expect("field resolved"),
        )
        .build();
    let sub_op = Subscribe::source(src).build();

    let mut b = Batch::new();
    b.id(1);
    b.subscribe("sub1", sub_op);
    let req = b.build();

    // The engine no longer emits subscribe grants (the server-side activation
    // handler owns the decision — `SubscribeGrant` requires exactly one of
    // `sub`/`error`, neither of which the engine may synthesize).
    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("subscribe must be refused in-engine");
    assert_eq!(err.code(), Some("unsupported_operation"));
}

#[tokio::test]
async fn subscribe_with_initial_accepted() {
    let resolver = setup_resolver().await;

    let sub_op = Subscribe::table(TableRef::with_repo("default", "users"))
        .with_initial()
        .build();

    let mut b = Batch::new();
    b.id(1);
    b.subscribe("sub1", sub_op);
    let req = b.build();

    // The engine no longer emits subscribe grants (the server-side activation
    // handler owns the decision — `SubscribeGrant` requires exactly one of
    // `sub`/`error`, neither of which the engine may synthesize).
    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("subscribe (with initial) must be refused in-engine");
    assert_eq!(err.code(), Some("unsupported_operation"));
}

#[tokio::test]
async fn subscribe_single_repo_no_filter_no_initial_succeeds() {
    let resolver = setup_resolver().await;

    let sub_op = Subscribe::table(TableRef::with_repo("default", "users")).build();

    let mut b = Batch::new();
    b.id(1);
    b.subscribe("sub1", sub_op);
    let req = b.build();

    // The engine no longer emits subscribe grants (the server-side activation
    // handler owns the decision — `SubscribeGrant` requires exactly one of
    // `sub`/`error`, neither of which the engine may synthesize).
    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("simple subscribe must be refused in-engine");
    assert_eq!(err.code(), Some("unsupported_operation"));
}
