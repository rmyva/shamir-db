use std::future::{poll_fn, Future};
use std::rc::Rc;
use std::task::Poll;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::result_size::ResultSize;
use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::{BoxRepoFactory, RepoConfig};
use crate::table::{TableConfig, TableManager};
use crate::tx::commit::TEST_SYNCED_WAL_REPO;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{lit, param, NavStepInput};
use shamir_query_builder::write::{doc, Insert};
use shamir_query_types::batch::{
    BatchResponse, VisibilityPendingReason, VisibilityState, VisibilityWait,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, OpSlot, QueryResult, ScopeTable};
use shamir_query_types::wire::WireFaultCode;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;

const STATUS: VisibilityWait = VisibilityWait::Bounded { timeout_ms: 0 };

struct Resolver(DbInstance);

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.get_table(&table.repo, &table.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, name: &str) -> DbResult<crate::tx::RepoCore> {
        self.0
            .get_repo(name)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound(name.into()))
    }
}

async fn fixture() -> Resolver {
    let configs = ["default", "other"]
        .into_iter()
        .map(|name| {
            RepoConfig::new(name, BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"))
        })
        .collect();
    let resolver = Resolver(DbInstance::with_repos(configs).await.unwrap());
    for name in ["default", "other"] {
        resolver.0.get_table(name, "items").await.unwrap();
    }
    resolver
}

/// Client-side dictionary scope for `repo`: the field spellings in `names`
/// are interned in that repo's own dictionary (FK1 §B: allocation happens
/// against the owning repository) and published into a local builder scope.
async fn scope(repo: &crate::repo::RepoInstance, names: &[&str]) -> Rc<dyn FieldResolver> {
    let table = repo.get_table("items").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in names {
        let key = interner
            .touch_ind(name)
            .unwrap_or_else(|_| panic!("failed to intern field {name:?}"));
        dict.touch(
            name,
            FieldId::new(key.into_key().id()).unwrap_or_else(|| panic!("field {name:?} has id 0")),
        )
        .unwrap_or_else(|_| panic!("failed to publish field {name:?} into the local scope"));
    }
    table.interner().persist().await.unwrap();
    Rc::new(dict)
}

/// Response lookup by numeric op slot (FK1 row 7: `results:{O:QueryResult}`).
fn result(response: &BatchResponse, slot: u64) -> &QueryResult {
    response
        .results
        .get(&OpSlot(slot))
        .unwrap_or_else(|| panic!("response must carry a result for op slot {slot}"))
}

/// Wire scope entry for `name`: the repo's live dictionary-incarnation
/// fence via the public admission path. Without it every batch is refused
/// with `unknown_repo_scope`.
async fn wire_scope(repo: &crate::repo::RepoInstance, name: &str) -> ScopeTable {
    let permit = repo.write_domain().admit().await.unwrap();
    let fence = repo.dictionary_incarnation_admitted(&permit).await.unwrap();
    ScopeTable {
        repo: name.to_string(),
        incarnation: fence.incarnation.to_vec(),
    }
}

async fn write(resolver: &Resolver, repo: &str) -> shamir_query_types::batch::BatchRequest {
    let scope = scope(&resolver.0.get_repo(repo).unwrap(), &["n"]).await;
    let mut batch = Batch::new();
    batch.scopes([wire_scope(&resolver.0.get_repo(repo).unwrap(), repo).await]);
    batch
        .try_insert(
            "written",
            Insert::with_repo(repo, "items").row(doc().set("n", 1).unwrap()),
            scope.as_ref(),
        )
        .expect("field 'n' must lower through the repo scope");
    batch.build()
}

// Red before VIS-4b: non-tx Bounded was rejected; suppressed aliases vanished.
#[tokio::test(start_paused = true)]
async fn implicit_pending_suppressed_multi_repo_and_dependent_read() {
    let resolver = fixture().await;
    let repo = resolver.0.get_repo("default").unwrap();
    let scope_default = scope(&repo, &["n"]).await;
    let scope_other = scope(&resolver.0.get_repo("other").unwrap(), &["n"]).await;
    let gate = repo.tx_gate().await.unwrap();
    let lower = gate.assign_next_version_guarded();
    let mut batch = Batch::new();
    batch.visibility_wait(STATUS).return_flagged();
    batch.scopes([
        wire_scope(&repo, "default").await,
        wire_scope(&resolver.0.get_repo("other").unwrap(), "other").await,
    ]);
    let written = batch.op_silent(
        "written",
        // Silent entry: `Insert` has no fallible silent registration, so the
        // op is lowered through the scope first and registered pre-built.
        Insert::with_repo("default", "items")
            .row(doc().set("n", 1).unwrap())
            .build(scope_default.as_ref())
            .expect("field 'n' must lower through the repo scope"),
    );
    let read = batch
        .try_query(
            "dependent",
            Query::with_repo("default", "items").with_scope(Rc::clone(&scope_default)),
        )
        .expect("query must build");
    batch.after(&read, &written);
    let consumer_ref = read
        .first()
        .field(scope_default.as_ref(), [NavStepInput::Key("n".to_owned())])
        .expect("field 'n' must resolve through the producer's scope");
    batch
        .try_query(
            "consumer",
            Query::with_repo("other", "items")
                .with_scope(Rc::clone(&scope_other))
                .where_eq("n", consumer_ref),
        )
        .expect("query must build");
    batch
        .try_insert(
            "independent",
            Insert::with_repo("other", "items").row(doc().set("n", 2).unwrap()),
            scope_other.as_ref(),
        )
        .expect("field 'n' must lower through the repo scope");
    batch
        .try_query(
            "unrelated",
            Query::with_repo("other", "items").with_scope(Rc::clone(&scope_other)),
        )
        .expect("query must build");
    let request = batch.build();
    let written_slot = written.slot();
    let dependent_slot = read.slot();
    let independent_slot = written_slot + 3;
    let task = tokio::spawn(async move {
        execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test").await
    });
    let response = task.await.unwrap().unwrap();
    assert!(response.transaction.is_none());
    let written_result = result(&response, written_slot);
    assert!(written_result.records.is_empty());
    let receipt = written_result.receipt.as_ref().unwrap();
    assert_eq!(receipt.commit_version, Some(2));
    assert_eq!(
        receipt.visibility,
        Some(VisibilityState::Pending {
            visible_through: 0,
            blocking_version: 1,
            reason: VisibilityPendingReason::Timeout,
        }),
    );
    assert!(result(&response, independent_slot)
        .receipt
        .as_ref()
        .unwrap()
        .is_visible());
    assert!(result(&response, independent_slot + 1).stats.is_some());
    for slot in [dependent_slot, dependent_slot + 1] {
        let result = result(&response, slot);
        assert!(result.skipped);
        assert!(result.records.is_empty());
        assert!(result.stats.is_none());
    }
    // Typed alias-local failure: the write committed at version 2 but this
    // read did not run (visibility_dependency_pending, visible_through 0).
    assert_eq!(
        super::super::dependency::failure(result(&response, dependent_slot)),
        Some((2, 0)),
    );
    lower.commit();
    assert_eq!(
        repo.observe_visibility(2, STATUS).await.unwrap(),
        VisibilityState::Visible,
    );
}

// Red before VIS-4b: nested Bounded rejected or TransactionInfo discarded.
#[tokio::test(start_paused = true)]
async fn nested_and_planned_transactional_bodies_retain_receipts() {
    for transactional in [false, true] {
        let resolver = fixture().await;
        let gate = resolver
            .0
            .get_repo("default")
            .unwrap()
            .tx_gate()
            .await
            .unwrap();
        let lower = gate.assign_next_version_guarded();
        let mut body = write(&resolver, "default").await;
        body.transactional = transactional;
        let mut outer = Batch::new();
        outer.visibility_wait(STATUS);
        outer.scopes([wire_scope(&resolver.0.get_repo("default").unwrap(), "default").await]);
        let nested = outer.sub_batch_no_bind("nested", body.clone());
        let looped = outer.for_each("loop", vec![lit(1)], 0, body);
        let request = outer.build();
        let response = tokio::spawn(async move {
            execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test").await
        })
        .await
        .unwrap()
        .unwrap();
        for slot in [nested.slot(), looped.slot()] {
            let pending = super::super::dependency::pending(result(&response, slot)).unwrap();
            assert!(pending.0 > lower.version());
            assert_eq!(pending.1, 0);
        }
        lower.commit();
    }
}

#[tokio::test(start_paused = true)]
async fn explicit_top_level_pending_retains_rows_and_metadata() {
    let resolver = fixture().await;
    let gate = resolver
        .0
        .get_repo("default")
        .unwrap()
        .tx_gate()
        .await
        .unwrap();
    let lower = gate.assign_next_version_guarded();
    let mut request = write(&resolver, "default").await;
    request.transactional = true;
    request.visibility_wait = Some(STATUS);
    let response = tokio::spawn(async move {
        execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test").await
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result(&response, 0).records.len(), 1);
    let receipt = response.transaction.unwrap();
    assert!(receipt.is_committed());
    assert!(!receipt.is_visible());
    assert_eq!(receipt.commit_version, Some(2));
    lower.commit();
}

// Each iteration shares pending positions, but unrelated inner ops still run.
#[tokio::test(start_paused = true)]
async fn foreach_pending_reads_fail_without_dropping_independent_inner_ops() {
    let resolver = fixture().await;
    let repo = resolver.0.get_repo("default").unwrap();
    let scope_default = scope(&repo, &["n"]).await;
    let scope_other = scope(&resolver.0.get_repo("other").unwrap(), &["n"]).await;
    let gate = repo.tx_gate().await.unwrap();
    let lower = gate.assign_next_version_guarded();
    let mut body = Batch::new();
    let read = body
        .try_query(
            "read",
            Query::with_repo("default", "items").with_scope(Rc::clone(&scope_default)),
        )
        .expect("query must build");
    let written = body
        .try_insert(
            "written",
            Insert::with_repo("default", "items").row(doc().set("n", param(0)).unwrap()),
            scope_default.as_ref(),
        )
        .expect("field 'n' must lower through the repo scope");
    body.after(&written, &read);
    body.try_insert(
        "independent",
        Insert::with_repo("other", "items").row(doc().set("n", param(0)).unwrap()),
        scope_other.as_ref(),
    )
    .expect("field 'n' must lower through the repo scope");
    let mut outer = Batch::new();
    outer.visibility_wait(STATUS);
    outer.scopes([
        wire_scope(&repo, "default").await,
        wire_scope(&resolver.0.get_repo("other").unwrap(), "other").await,
    ]);
    // The loop element is bound under binding slot 0 in the child scope.
    let looped = outer.for_each("loop", vec![lit(1), lit(2)], 0, body.build());
    let request = outer.build();
    let read_slot = read.slot();
    let independent_slot = written.slot() + 1;
    let loop_slot = looped.slot();
    let response = tokio::spawn(async move {
        execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test").await
    })
    .await
    .unwrap()
    .unwrap();
    let QueryResultValue::Loop(iterations) = result(&response, loop_slot).value.as_ref().unwrap()
    else {
        panic!("expected typed loop iterations");
    };
    assert_eq!(iterations.len(), 2);
    let second = iterations[1].get(&OpSlot(read_slot)).unwrap();
    assert!(second.skipped);
    assert_eq!(super::super::dependency::failure(second), Some((2, 0)),);
    for iteration in iterations {
        let independent = iteration.get(&OpSlot(independent_slot)).unwrap();
        assert_eq!(
            independent.receipt.as_ref().unwrap().visibility,
            Some(VisibilityState::Visible),
        );
    }
    lower.commit();
}

// Red before VIS-4b: a known durability warning became a query error.
#[tokio::test(start_paused = true)]
async fn implicit_durability_warning_keeps_pending_receipt() {
    let resolver = fixture().await;
    let repo = resolver.0.get_repo("default").unwrap();
    TEST_SYNCED_WAL_REPO.set(repo.name().to_owned()).unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let lower = gate.assign_next_version_guarded();
    repo.repo_wal().await.unwrap().arm_fail_next_sync_for_test();
    let mut request = write(&resolver, "default").await;
    request.visibility_wait = Some(STATUS);
    let response = tokio::spawn(async move {
        execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test").await
    })
    .await
    .unwrap()
    .unwrap();
    let receipt = result(&response, 0).receipt.as_ref().unwrap();
    assert!(receipt.is_committed());
    // Strict durability oracle: the published-but-unflushed commit keeps a
    // TYPED receipt fault (never free text) whose code is a DISTINCT,
    // design-conformant durability fault — NOT the generic `Internal` —
    // and the durable disposition is exact — committed, not yet visible,
    // published version retained.
    // `TransactionInfo::committed_with_error` carries the registered
    // `WireFaultCode::WalDurability` fault; the mapping-level
    // `wal_durability` oracle lives in `commit_error_code_tests.rs`. Do
    // not weaken this typed-fault + disposition pair into a bare
    // "some error" check.
    assert_eq!(
        receipt.error.as_ref().unwrap().code,
        WireFaultCode::WalDurability,
        "a failed synced flush must surface the registered durability \
         WireFault code"
    );
    assert!(!receipt.is_visible());
    assert_eq!(receipt.commit_version, Some(2));
    lower.commit();
}

#[tokio::test(start_paused = true)]
async fn strict_implicit_waits_until_lower_settles() {
    let resolver = fixture().await;
    let gate = resolver
        .0
        .get_repo("default")
        .unwrap()
        .tx_gate()
        .await
        .unwrap();
    let lower = gate.assign_next_version_guarded();
    let request = write(&resolver, "default").await;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let signal = gate.clone();
    let task = tokio::spawn(async move {
        let mut future = Box::pin(execute_batch_unchecked(
            &request,
            &resolver,
            None,
            None,
            Actor::System,
            "test",
        ));
        let mut sender = Some(sender);
        poll_fn(|cx| {
            let result = future.as_mut().poll(cx);
            if signal.completion().waiter_count() == 1 {
                assert!(matches!(result, Poll::Pending));
                if let Some(sender) = sender.take() {
                    sender.send(()).unwrap();
                }
            }
            result
        })
        .await
    });
    receiver.await.unwrap();
    assert!(!task.is_finished());
    lower.commit();
    let response = task.await.unwrap().unwrap();
    assert!(result(&response, 0).receipt.as_ref().unwrap().is_visible());
}

struct BoundedResolver(Resolver);

impl BoundedResolver {
    fn db(&self) -> &DbInstance {
        let Resolver(db) = &self.0;
        db
    }
}

#[async_trait::async_trait]
impl TableResolver for BoundedResolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.resolve(table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for BoundedResolver {
    async fn resolve_repo(&self, name: &str) -> DbResult<crate::tx::RepoCore> {
        let mut core = self.0.resolve_repo(name).await?;
        core.horizon.set_commit_visibility_wait(STATUS);
        Ok(core)
    }
}

#[tokio::test]
async fn repository_bounded_default_preflights_call_before_prior_write() {
    let resolver = BoundedResolver(fixture().await);
    let gate = resolver
        .db()
        .get_repo("default")
        .unwrap()
        .tx_gate()
        .await
        .unwrap();
    let scope = scope(&resolver.db().get_repo("default").unwrap(), &["n"]).await;
    let mut batch = Batch::new();
    let written = batch
        .try_insert(
            "written",
            Insert::with_repo("default", "items").row(doc().set("n", 1).unwrap()),
            scope.as_ref(),
        )
        .expect("field 'n' must lower through the repo scope");
    let call = batch.call_in_repo("call", "unavailable", "default", Vec::<i32>::new());
    batch.after(&call, &written);
    let error =
        execute_batch_unchecked(&batch.build(), &resolver, None, None, Actor::System, "test")
            .await
            .unwrap_err();
    assert_eq!(error.code(), Some("validation"));
    assert_eq!(gate.version_allocation_high_water_mark(), 0);
}

#[tokio::test]
async fn receipt_preflight_reuses_root_classification_and_matches_fallback() {
    let resolver = BoundedResolver(fixture().await);
    let mut batch = Batch::new();
    batch.call_in_repo("call", "unavailable", "default", Vec::<i32>::new());
    let mut request = batch.build();
    request.transactional = true;
    let metadata = shamir_query_types::batch::RequestMetadata::collect(&request.queries, "test");
    let cached = super::super::policy::validate(&request, &resolver, Some(&metadata))
        .await
        .unwrap_err();
    let fallback = super::super::policy::validate(&request, &resolver, None)
        .await
        .unwrap_err();
    assert_eq!(cached.code(), fallback.code());
    assert_eq!(cached.code(), Some("validation"));

    // For a non-transactional request the root early return depends on the
    // write classification, so a deliberately different cache proves the root
    // path consumes it. Production metadata always comes from this request.
    request.transactional = false;
    let genuine = shamir_query_types::batch::RequestMetadata::collect(&request.queries, "test");
    assert!(
        super::super::policy::validate(&request, &resolver, Some(&genuine))
            .await
            .is_err()
    );
    let mut different =
        shamir_query_types::batch::RequestMetadata::collect(&request.queries, "test");
    *different.writes.get_mut(&OpSlot(0)).unwrap() = false;
    assert!(
        super::super::policy::validate(&request, &resolver, Some(&different))
            .await
            .is_ok()
    );
}

struct BoundedDefaultResolver(Resolver);

impl BoundedDefaultResolver {
    fn db(&self) -> &DbInstance {
        let Resolver(db) = &self.0;
        db
    }
}

#[async_trait::async_trait]
impl TableResolver for BoundedDefaultResolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.resolve(table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for BoundedDefaultResolver {
    async fn resolve_repo(&self, name: &str) -> DbResult<crate::tx::RepoCore> {
        let mut repo = self.0.resolve_repo(name).await?;
        if name == "default" {
            repo.horizon.set_commit_visibility_wait(STATUS);
        }
        Ok(repo)
    }
}

// The Call sits in an unbounded repository; only a write two bodies deeper
// touches the bounded one, so the preflight must see the grandchild's repository.
#[tokio::test]
async fn nested_preflight_sees_bounded_repository_of_deeper_body() {
    let resolver = BoundedDefaultResolver(fixture().await);
    let scope = scope(&resolver.db().get_repo("default").unwrap(), &["n"]).await;
    let mut innermost = Batch::new();
    innermost
        .try_insert(
            "deep",
            Insert::with_repo("default", "items").row(doc().set("n", 1).unwrap()),
            scope.as_ref(),
        )
        .expect("field 'n' must lower through the repo scope");
    let mut middle = Batch::new();
    middle.call_in_repo("call", "unavailable", "other", Vec::<i32>::new());
    middle.sub_batch_no_bind("inner", innermost.build());
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("middle", middle.build());
    let request = outer.build();
    let error = super::super::policy::validate(&request, &resolver, None)
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("validation"));
}

#[test]
fn receipt_accounting_includes_metadata_and_nested_envelope_key() {
    let plain = crate::query::read::QueryResult::default();
    let receipt = shamir_query_types::batch::TransactionInfo::committed(1, 0, 2, true)
        .with_visibility(VisibilityState::Pending {
            visible_through: 0,
            blocking_version: 1,
            reason: VisibilityPendingReason::Timeout,
        });
    let result = crate::query::read::QueryResult {
        receipt: Some(receipt.clone()),
        ..plain.clone()
    };
    let size = ResultSize::result(&result);
    assert_eq!(
        size - ResultSize::result(&plain),
        super::super::accounting::receipt_size(&receipt),
    );
    let mut aliases = new_map();
    aliases.insert(OpSlot(0), result);
    let with = ResultSize::assembled(&aliases);
    aliases.insert(OpSlot(0), plain);
    let without = ResultSize::assembled(&aliases);
    assert_eq!(with - without, 16 + 7);
}

#[tokio::test]
async fn strict_implicit_visible_receipt_preserves_rows() {
    let resolver = fixture().await;
    let response = execute_batch_unchecked(
        &write(&resolver, "default").await,
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    let result = result(&response, 0);
    assert_eq!(result.records.len(), 1);
    assert!(result.receipt.as_ref().unwrap().is_visible());
}
