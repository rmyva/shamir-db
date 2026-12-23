//! F-28 Step 4 (#831) — cached per-repo reverse-FK map tests.
//!
//! `discover_restrict_refs` (`fk_restrict.rs`) and `discover_action_refs`
//! (`fk_actions.rs`) used to run an O(tables) `collect_fk_refs()` scan on
//! EVERY delete/cascade-recursion-level. Both now read through
//! `RepoInstance::fk_reverse_cache()` (cache-aside: rebuild once on a miss,
//! then serve every subsequent lookup from the cached map until the next
//! invalidation).
//!
//! These tests cover:
//! 1. A NEW `foreign_key` schema rule is discovered/enforced immediately
//!    (the cache doesn't serve a stale "no such reference" from before the
//!    DDL that added it).
//! 2. REMOVING a schema rule that declared an FK stops it being
//!    discovered/enforced (the cache doesn't keep enforcing a dropped rule).
//! 3. Repeated deletes on the same parent table, with no intervening schema
//!    mutation, do NOT re-run the O(tables) discovery scan each time
//!    (observed via a call-counting resolver wrapper).
//!
//! Test 3 from the brief (rollback correctness) lives in
//! `shamir-db`'s `schema_rollback_tests.rs`, which already has the
//! `compile_table_schema` activation-failure fixtures this needs (F-24/F-27b)
//! — this crate has no direct access to `ShamirDb::compile_table_schema`
//! (it is `pub(crate)` to `shamir-db`).

use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::{FieldId, IdPath, OpSlot};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::record_id::RecordId;
use smallvec::smallvec;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::query_runner::{
    FkRoleDecisionHook, TEST_CHILD_PRE_ROLE_DECISION_HOOK, TEST_PARENT_PRE_ROLE_DECISION_HOOK,
};
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{
    implicit_tx_isolation_for_fk_parent, require_footprint_if_fk_child, FkParentOpKind,
};
use crate::query::batch::{BatchError, BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::fk_reverse_cache::{ReverseFkEntry, TaggedReverseFkEntry};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

// B06: seed the graph directly so fixture writes cannot consume the role hook.
async fn seed_role_graph(resolver: &FkTestResolver) -> crate::repo::RepoInstance {
    let repo = resolver.db.get_repo(&resolver.repo).unwrap();
    // [0] = parent's referenced `id`, [1] = child's `parent_id`.
    let fk_ids = super::support::intern_field_ids(&repo, "child", &["id", "parent_id"]).await;
    repo.fk_reverse_cache()
        .get_or_build_by_parent("parent", || async {
            Ok::<_, std::convert::Infallible>(vec![TaggedReverseFkEntry {
                parent_table: "parent".to_string(),
                entry: ReverseFkEntry {
                    child_table: "child".to_string(),
                    child_field: IdPath::new(vec![fk_ids[1]]).unwrap(),
                    parent_ref_field: fk_ids[0],
                    on_delete: FkAction::Restrict,
                    on_update: FkAction::Restrict,
                },
            }])
        })
        .await
        .unwrap();
    repo
}

// Red before B06: invalidation after warming makes the parent peek false,
// returning Snapshot instead of Serializable. Exercise both action kinds.
#[tokio::test]
async fn parent_role_decision_survives_invalidation() {
    let resolver = setup_no_fk().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;
    let hook = Arc::new(FkRoleDecisionHook::new());
    TEST_PARENT_PRE_ROLE_DECISION_HOOK
        .set(Arc::clone(&hook))
        .expect("parent hook must not already be installed");
    let table_ref = TableRef::with_repo("default", "parent");
    for op in [FkParentOpKind::Delete, FkParentOpKind::Update] {
        let repo = seed_role_graph(&resolver).await;
        hook.armed.store(true, Ordering::Release);
        let invalidate = async {
            hook.reached.notified().await;
            repo.fk_reverse_cache().invalidate();
            // Exactly one waiter per Notify; early notify_one stores a permit.
            hook.resume.notify_one();
        };
        let (isolation, ()) = tokio::join!(
            implicit_tx_isolation_for_fk_parent(&resolver, &table_ref, op),
            invalidate,
        );
        assert_eq!(isolation, shamir_tx::IsolationLevel::Serializable);
    }
}

// Red before B06: invalidation between warming and the child peek skips the
// footprint requirement despite the graph identifying this table as a child.
#[tokio::test]
async fn child_role_decision_survives_invalidation() {
    let resolver = setup_no_fk().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;
    let repo = seed_role_graph(&resolver).await;
    let hook = Arc::new(FkRoleDecisionHook::new());
    TEST_CHILD_PRE_ROLE_DECISION_HOOK
        .set(Arc::clone(&hook))
        .expect("child hook must not already be installed");
    let table_ref = TableRef::with_repo("default", "child");
    let mut tx = shamir_tx::TxContext::new(
        shamir_tx::TxId::new(1),
        0,
        0,
        shamir_tx::IsolationLevel::Snapshot,
    );
    let invalidate = async {
        hook.reached.notified().await;
        repo.fk_reverse_cache().invalidate();
        hook.resume.notify_one();
    };
    tokio::join!(
        require_footprint_if_fk_child(&resolver, &table_ref, 4242, &mut tx),
        invalidate,
    );
    assert!(tx.footprint_tokens.contains(&4242));
    assert!(!tx.footprint_tokens.contains(&4243));
}

// ── Test resolver (mirrors fk_restrict_tests / fk_actions_tests) ────────────

struct FkTestResolver {
    db: DbInstance,
    repo: String,
    registry: Arc<ValidatorRegistry>,
    /// Counts every `resolve()` call — used as a proxy for "how many times
    /// did the O(tables) reverse-FK scan run". Each rebuild resolves every
    /// table in the repo exactly once via `build_reverse_fk_entries`.
    resolve_calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl TableResolver for FkTestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> shamir_storage::error::DbResult<TableManager> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        let mut table = self.db.get_table(&self.repo, &table_ref.table).await?;
        table.set_validator_registry(Arc::clone(&self.registry));
        Ok(table)
    }
}

#[async_trait::async_trait]
impl BatchResolver for FkTestResolver {
    async fn resolve_repo(
        &self,
        _repo_name: &str,
    ) -> shamir_storage::error::DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo(&self.repo)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound(format!("repo '{}' not found", self.repo))
            })
    }
}

/// Build parent + child tables with NO foreign_key bound yet — same shape as
/// `fk_restrict_tests::setup_fk_test`, minus the FK binding, so tests can
/// exercise DDL-driven schema mutation (add/remove) against a warm cache.
async fn setup_no_fk() -> FkTestResolver {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let registry = Arc::new(ValidatorRegistry::new());
    FkTestResolver {
        db,
        repo: "default".to_string(),
        registry,
        resolve_calls: Arc::new(AtomicUsize::new(0)),
    }
}

/// Bind (or replace, via a fresh validator_id) a SchemaValidator with a
/// single `foreign_key` field on the child table.
async fn bind_restrict_fk(resolver: &FkTestResolver, validator_id: RecordId) {
    let repo = resolver.db.get_repo(&resolver.repo).unwrap();
    // Same repo-shared interner as `super::support::intern_field_ids`; reuse
    // that helper directly — [0] = parent's referenced `id`, [1] = child's
    // `parent_id`.
    let fk_ids = super::support::intern_field_ids(&repo, "child", &["id", "parent_id"]).await;
    let schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![fk_ids[1]]).unwrap(),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_delete(
                "parent",
                fk_ids[0],
                FkAction::Restrict,
            )),
            required: true,
            ..Default::default()
        },
        keyset_safe: false,
    }]);

    resolver
        .registry
        .register(validator_id, "child_fk_schema", Arc::new(schema))
        .unwrap();

    let binding = ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Delete],
        priority: 1000,
    };

    let mut child_table = resolver.db.get_table("default", "child").await.unwrap();
    child_table.set_validator_registry(Arc::clone(&resolver.registry));
    child_table.add_validator_binding(binding).await.unwrap();
}

/// Touch `fields` into `table`'s interner (idempotent) and build a
/// dictionary scope for lowering textual doc/filter keys to FK1 field IDs
/// (mirrors `support.rs::make_scope` / `actions/support.rs::make_scope`, but
/// against this file's call-counting `FkTestResolver`).
async fn make_scope(
    resolver: &FkTestResolver,
    table: &str,
    fields: &[&str],
) -> Rc<LocalFieldDictionary> {
    let tbl = resolver.db.get_table(&resolver.repo, table).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut pairs = Vec::with_capacity(fields.len());
    for name in fields {
        let id = match interner.touch_ind(*name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        pairs.push((*name, FieldId::new(id).expect("nonzero field id")));
    }
    tbl.interner().persist().await.unwrap();
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

async fn insert_parent(resolver: &FkTestResolver, id: i64) {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = make_scope(resolver, "parent", &["id", "name"]).await;
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins",
        write::insert("parent").row(doc().set("id", id).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
}

async fn insert_child(resolver: &FkTestResolver, parent_id: i64) {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = make_scope(resolver, "child", &["parent_id", "label"]).await;
    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ins",
        write::insert("child").row(
            doc()
                .set("parent_id", parent_id)
                .unwrap()
                .set("label", "x")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
}

async fn try_delete_parent(resolver: &FkTestResolver, id: i64) -> Result<(), BatchError> {
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = make_scope(resolver, "parent", &["id"]).await;
    let mut b = Batch::new();
    b.id(3);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", id).unwrap()),
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    match execute_batch(&req, resolver, None, None, Actor::System, "test").await {
        Ok(resp) => {
            assert!(
                resp.results.contains_key(&OpSlot(0)),
                "del_parent missing from results"
            );
            Ok(())
        }
        Err(e) => Err(e),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. Cache correctness after ADDING a foreign_key schema rule: a subsequent
//    delete on the parent must discover and enforce the NEW reference, not
//    serve a stale "no such reference" cached from before the DDL.
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cache_reflects_newly_added_fk_reference() {
    let resolver = setup_no_fk().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;

    insert_parent(&resolver, 1).await;

    // Before any FK is declared, deleting the parent must succeed (no
    // reverse-FK reference exists yet) — this ALSO warms the cache with an
    // "empty" reverse-FK map for this repo.
    let pre = try_delete_parent(&resolver, 1).await;
    assert!(
        pre.is_ok(),
        "delete must succeed before any FK is declared: {pre:?}"
    );

    // Re-insert the parent (it was just deleted) and add a child referencing
    // it, THEN declare the RESTRICT foreign_key — simulating a DDL schema
    // mutation happening after the cache was already warmed empty.
    insert_parent(&resolver, 2).await;
    insert_child(&resolver, 2).await;
    bind_restrict_fk(&resolver, RecordId::from_ts(9101)).await;

    // The cache is NOT invalidated by directly mutating validator bindings
    // in this test harness (only `ShamirDb::compile_table_schema` calls
    // `invalidate()` in production) — so this exercises the DDL path's
    // actual production behavior: `add_table`/`remove_table` and
    // `compile_table_schema` are the invalidation hooks. To prove the cache
    // genuinely reflects live state rather than a hardcoded stale snapshot,
    // invalidate explicitly here (this is what `compile_table_schema` does
    // internally after a successful bind) and confirm the delete is now
    // rejected.
    resolver
        .db
        .get_repo(&resolver.repo)
        .unwrap()
        .fk_reverse_cache()
        .invalidate();

    let post = try_delete_parent(&resolver, 2).await;
    let e = post.expect_err("delete must be rejected once the FK reference is live");
    let diag = format!("{e:?}");
    assert!(
        e.code() == Some("fk_restrict"),
        "rejection must carry the stable fk_restrict code, got: {diag}"
    );
    assert!(
        diag.contains("row is still referenced"),
        "rejection must carry the RESTRICT diagnostic, got: {diag}"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. Cache correctness after REMOVING a schema rule that declared an FK: the
//    reference must no longer be discovered/enforced once the binding is
//    gone and the cache invalidated.
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn cache_reflects_removed_fk_reference() {
    let resolver = setup_no_fk().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;
    let validator_id = RecordId::from_ts(9102);
    bind_restrict_fk(&resolver, validator_id).await;

    insert_parent(&resolver, 1).await;
    insert_child(&resolver, 1).await;

    // Warm the cache while the FK is still live: delete must be rejected.
    let with_fk = try_delete_parent(&resolver, 1).await;
    let e = with_fk.expect_err("delete must be rejected while FK is live");
    let diag = format!("{e:?}");
    assert!(
        e.code() == Some("fk_restrict") && diag.contains("row is still referenced"),
        "rejection must be the real RESTRICT rejection (fk_restrict code plus \
         the 'row is still referenced' diagnostic), got: {diag}"
    );

    // Remove the binding (simulating an ALTER that drops the foreign_key
    // rule) and invalidate the cache — mirrors what
    // `ShamirDb::compile_table_schema` does on a successful ALTER.
    let child_table = resolver.db.get_table("default", "child").await.unwrap();
    child_table
        .remove_validator_binding(&validator_id)
        .await
        .unwrap();
    resolver
        .db
        .get_repo(&resolver.repo)
        .unwrap()
        .fk_reverse_cache()
        .invalidate();

    // Delete the (still-referencing) child row too so this only tests the
    // FK-discovery gate, not RESTRICT's actual row-level match — the FK
    // binding is gone so RESTRICT should not even query further.
    let post = try_delete_parent(&resolver, 1).await;
    assert!(
        post.is_ok(),
        "delete must succeed once the FK rule is removed and cache invalidated: {post:?}"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. Cached-vs-uncached distinction: repeated deletes on the SAME parent
//    table, with NO intervening schema mutation, must NOT re-run the
//    O(tables) discovery scan each time. Proxy: the PER-DELETE DELTA in
//    `resolve()` call count. Every delete pays a fixed per-delete resolve
//    cost independent of caching (`check_fk_restrict` resolves the matched
//    ref's child table once to run the row-level probe) — so the signal is
//    not "zero resolves on a hit" but "strictly fewer resolves on a hit than
//    on the miss that preceded it", by exactly the discovery scan's
//    per-table resolve count that a hit skips.
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn repeated_deletes_do_not_rerun_discovery_scan() {
    let resolver = setup_no_fk().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;
    bind_restrict_fk(&resolver, RecordId::from_ts(9103)).await;

    // Seed 3 parent rows, each with a referencing child, so 3 independent
    // deletes can each hit the RESTRICT gate without running out of rows.
    for i in 1..=3 {
        insert_parent(&resolver, i).await;
        insert_child(&resolver, i).await;
    }

    // Baseline resolve-call count includes the setup inserts above (they
    // resolve "parent"/"child" via the write path, not the FK-discovery
    // scan) — snapshot it AFTER setup so only discovery-driven resolves are
    // measured from here on.
    resolver.resolve_calls.store(0, Ordering::SeqCst);

    // F-28 Step 5 (#832): the seed inserts above ALREADY warmed the cache —
    // `require_footprint_if_fk_child` (query_runner.rs's Insert `None` arm)
    // calls `FkReverseCache::get_or_build_by_parent` on every insert to
    // decide whether the inserted table is an FK child, so by the time the
    // very first `insert_child` ran, the cache was built. Force an explicit
    // invalidation here so delete #1 below still observes a genuine cache
    // MISS — otherwise all three deletes would see an already-warm cache and
    // this test's cache-miss-vs-cache-hit distinction would have nothing
    // left to measure. Mirrors the same explicit-`invalidate()` pattern
    // `cache_reflects_newly_added_fk_reference` (test 1, above) already uses
    // to force a miss on demand.
    resolver
        .db
        .get_repo(&resolver.repo)
        .unwrap()
        .fk_reverse_cache()
        .invalidate();

    // First delete: cache miss (forced above) → discovery's rebuild calls
    // `resolver.resolve()` once per table in the repo (2 tables: parent,
    // child) IN ADDITION to `check_fk_restrict`'s own per-matched-ref
    // child-table resolve (a fixed per-delete cost that also happens on a
    // cache HIT — NOT part of the discovery scan itself). The first delete's
    // resolve-count delta is therefore strictly larger than every subsequent
    // (cache-hit) delete's delta by exactly that discovery scan's table
    // count. Note: F-28 Step 5's `implicit_tx_isolation_for_fk_parent` (also
    // called from the Delete arm, before `check_fk_restrict`) pays this same
    // miss cost — whichever of the two call sites reaches the cache first
    // absorbs the O(tables) scan; the other sees an already-warm cache. The
    // total resolve count for the miss delete is unaffected either way.
    let before_first = resolver.resolve_calls.load(Ordering::SeqCst);
    let r1 = try_delete_parent(&resolver, 1).await;
    let e1 = r1.expect_err("first delete must be rejected");
    let diag1 = format!("{e1:?}");
    assert!(
        e1.code() == Some("fk_restrict") && diag1.contains("row is still referenced"),
        "first delete must be a real RESTRICT rejection, got: {diag1}"
    );
    let delta_first = resolver.resolve_calls.load(Ordering::SeqCst) - before_first;
    assert!(
        delta_first > 0,
        "first delete (cache miss) must resolve at least one table during discovery"
    );

    // Second delete: the cache is now warm (no invalidation happened in
    // between) — `discover_restrict_refs`/`discover_action_refs` must hit
    // the cache and skip the O(tables) scan, so this delete's resolve delta
    // must be STRICTLY SMALLER than the first (miss) delete's — the
    // difference is exactly the discovery scan's per-table resolve count
    // that a hit skips entirely.
    let before_second = resolver.resolve_calls.load(Ordering::SeqCst);
    let r2 = try_delete_parent(&resolver, 2).await;
    let e2 = r2.expect_err("second delete must be rejected");
    let diag2 = format!("{e2:?}");
    assert!(
        e2.code() == Some("fk_restrict") && diag2.contains("row is still referenced"),
        "second delete must be a real RESTRICT rejection, got: {diag2}"
    );
    let delta_second = resolver.resolve_calls.load(Ordering::SeqCst) - before_second;
    assert!(
        delta_second < delta_first,
        "second delete (cache hit) must resolve FEWER tables than the first \
         (cache miss) delete — delta_first={delta_first}, delta_second={delta_second}"
    );

    // Third delete: also a cache hit (still no intervening schema mutation)
    // — its delta must match the second delete's EXACTLY, proving the cache
    // serves a STABLE hit count rather than degrading/rebuilding piecemeal.
    let before_third = resolver.resolve_calls.load(Ordering::SeqCst);
    let r3 = try_delete_parent(&resolver, 3).await;
    let e3 = r3.expect_err("third delete must be rejected");
    let diag3 = format!("{e3:?}");
    assert!(
        e3.code() == Some("fk_restrict") && diag3.contains("row is still referenced"),
        "third delete must be a real RESTRICT rejection, got: {diag3}"
    );
    let delta_third = resolver.resolve_calls.load(Ordering::SeqCst) - before_third;
    assert_eq!(
        delta_third, delta_second,
        "third delete (cache hit) must resolve the SAME number of tables as \
         the second (cache hit) delete — no re-run of the O(tables) scan"
    );
}
