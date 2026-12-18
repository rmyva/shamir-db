//! Extracted from `when_skip_tests.rs`: core `when` execution behavior —
//! true/false evaluation, cascade skipping through DataFlow edges,
//! transaction/sub-batch write skipping, and `after`-edge interaction.
//! Shared fixtures (`users_scope`, `target`) and imports come from the
//! parent module via `use super::*;`.

use super::*;
use crate::query::batch::tests::executor::common::{default_repo_scope, test_repo_scope};
use futures::StreamExt;
use shamir_query_types::batch::{BatchOp, BatchRequest, TransactionStatus};
use shamir_query_types::write::InsertOp;

// ============================================================================
// `when` execution / skip basics
// ============================================================================

// fluent `Insert` has no `IntoBatchOp` conversion, so every op-site
// pre-lowers the builder through the fixture scope into a wire `InsertOp`
// before registration.
fn insert_op(scope: &dyn FieldResolver, name: &str) -> InsertOp {
    write::insert("users")
        .row(doc().set("name", name).unwrap())
        .build(scope)
        .expect("insert lowers in interner-backed test scope")
}

/// A `when` that evaluates to `true` (against the empty synthetic record)
/// executes the op normally: `skipped: false`, real records.
#[tokio::test]
async fn switch_without_cases_executes_default_exactly_once() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;
    let mut batch = Batch::new();
    batch.id(1);
    let cases: Vec<(&str, Filter, BatchOp)> = Vec::new();
    let default_op = insert_op(&scope, "switch-default");
    let handles = batch.switch(cases, ("default", default_op));
    assert_eq!(handles.len(), 1);
    let default = &handles[0];
    let request = {
        batch.scopes([wire_scope.clone()]);
        batch.try_build().unwrap()
    };
    let response = execute_batch(&request, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(!response.results[&OpSlot(default.slot())].skipped);
    let mut read = Batch::new();
    read.id(2);
    let rows = read
        .try_query(
            "rows",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("name", "switch-default"),
        )
        .expect("rows query lowers in interner-backed test scope");
    let response = execute_batch(
        &{
            read.scopes([wire_scope.clone()]);
            read.try_build().unwrap()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    assert_eq!(response.results[&OpSlot(rows.slot())].records.len(), 1);
}

#[tokio::test]
async fn when_true_executes_op_normally() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut b = Batch::new();
    b.id(1);
    let probe = b
        .try_query("probe", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("probe lowers in interner-backed test scope");

    // `Filter::Eq`'s LHS is always a field target (there is no
    // literal-vs-literal `Filter` variant), so the simplest
    // always-`true`-against-the-empty-synthetic-record filter is `IsNull`
    // on a field that can never be present — a synthetic record has no
    // fields at all, so `IsNull` on any field id is always `true`.
    b.when(
        &probe,
        Filter::IsNull {
            field: target(&*scope, "anything"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let result = &resp.results[&OpSlot(probe.slot())];
    assert!(
        !result.skipped,
        "when: IsNull(missing field) on the empty synthetic record must \
         evaluate true and execute the op"
    );
}

/// A `when` that evaluates to `false` skips the op: `skipped: true`, empty
/// records/stats/pagination/value/explain.
#[tokio::test]
async fn when_false_skips_op() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    // Seed one row so a non-skipped read would return something (to make
    // the skip observable, not just "coincidentally empty").
    let mut seed = Batch::new();
    seed.id(1);
    seed.op_silent("seed", insert_op(&scope, "Alice"));
    let seed_req = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let probe = b
        .try_query("probe", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("probe lowers in interner-backed test scope");

    // `IsNotNull` on a field that never exists on the empty synthetic
    // record evaluates false.
    b.when(
        &probe,
        Filter::IsNotNull {
            field: target(&*scope, "anything"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let result = &resp.results[&OpSlot(probe.slot())];
    assert!(
        result.skipped,
        "when: IsNotNull(missing field) must evaluate false and skip the op"
    );
    assert!(result.records.is_empty());
    assert!(result.stats.is_none());
    assert!(result.pagination.is_none());
    assert!(result.value.is_none());
    assert!(result.explain.is_none());
}

// ============================================================================
// Cascade skip through DataFlow edges
// ============================================================================

/// Cascade: `B` depends on `A` via a real `$query` ref (DataFlow edge).
/// `A` is skipped (own `when` false) → `B` is automatically skipped too,
/// without error, even though `B` itself carries no `when`.
#[tokio::test]
async fn cascade_skip_propagates_through_dataflow_edge() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.op_silent(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .build(&scope)
            .expect("seed insert lowers in interner-backed test scope"),
    );
    let seed_req = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let a = b
        .try_query(
            "a",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("status", "active"),
        )
        .expect("a lowers in interner-backed test scope");
    // `b_dep` genuinely references `a`'s result via $query (DataFlow edge),
    // in numeric form: `a`'s op slot + Index(0) + Key(id(name)).
    let b_dep = b
        .try_query(
            "b_dep",
            Query::from("users").with_scope(Rc::clone(&scope)).where_eq(
                "name",
                a.first()
                    .field(&*scope, [NavStepInput::Key("name".to_string())])
                    .expect("reference resolves in test scope"),
            ),
        )
        .expect("b_dep lowers in interner-backed test scope");
    // Force `a` to be skipped.
    b.when(
        &a,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert!(
        resp.results[&OpSlot(a.slot())].skipped,
        "a's own when must skip it"
    );
    assert!(
        resp.results[&OpSlot(b_dep.slot())].skipped,
        "b_dep depends on skipped 'a' via a real $query (DataFlow) ref — \
         it must cascade-skip automatically, not error and not silently \
         see an absent/None value"
    );
}

/// `after`-only (Explicit) dependency on a skipped alias does NOT cascade:
/// the dependent still runs (it has no own `when` and no `DataFlow`/`Both`
/// edge onto the skipped alias) — it simply loses whatever ordering
/// guarantee "after A" was providing.
#[tokio::test]
async fn after_only_dependency_on_skipped_alias_does_not_cascade() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.op_silent(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .build(&scope)
            .expect("seed insert lowers in interner-backed test scope"),
    );
    let seed_req = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let a = b
        .try_query(
            "a",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("status", "active"),
        )
        .expect("a lowers in interner-backed test scope");
    // `marker` only orders after `a` (no $query ref on `a` anywhere) —
    // Explicit-only edge.
    let marker = b.op_silent(
        "marker",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Marker")
                    .unwrap()
                    .set("status", "marker")
                    .unwrap(),
            )
            .build(&scope)
            .expect("marker insert lowers in interner-backed test scope"),
    );
    b.after(&marker, &a);
    b.when(
        &a,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert!(
        resp.results[&OpSlot(a.slot())].skipped,
        "a's own when must skip it"
    );
    assert!(
        !resp.results[&OpSlot(marker.slot())].skipped,
        "marker's only edge onto 'a' is Explicit (after-only) — it must \
         NOT cascade-skip; it should run normally even though 'a' was \
         skipped"
    );
    assert!(
        resp.results[&OpSlot(marker.slot())].stats.is_some(),
        "marker must have actually executed (real insert stats present)"
    );
}

// ============================================================================
// Skipped writes in transactions / sub-batches
// ============================================================================

/// Gap #1 (brief item 1): a skipped WRITE op (Insert with `when: false`)
/// inside a TRANSACTIONAL batch must not enter the tx write-set at all —
/// the commit must succeed cleanly and an observer reading AFTER commit
/// must see zero rows from the skipped insert (only rows from the
/// unconditional sibling insert that actually ran).
#[tokio::test]
async fn skipped_write_inside_transactional_batch_has_no_side_effect_on_commit() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let wire_scope = test_repo_scope(&repo, "main").await;

    // Interner-backed scope for this repo's `users` table: publishes the
    // fields used by the inserts plus the guard-only spelling
    // (`never_present`) as a real `LocalFieldDictionary` — the guard target
    // and every query read bind through it (it never matches the empty
    // synthetic record).
    let table = repo.get_table("users").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["name", "status", "never_present"] {
        interner.touch_ind(name).expect("interner touch succeeds");
        let id = interner.get_ind(name).expect("field was interned").id();
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    let scope: Rc<dyn FieldResolver> = Rc::new(dict);

    let mut b = Batch::new();
    b.id(1);
    b.transactional();
    b.op_silent("unconditional", insert_op(&scope, "always"));
    let guarded = b.op_silent("guarded", insert_op(&scope, "never"));
    // `IsNotNull` on a field that never exists on the empty synthetic
    // record evaluates false — guards this insert off.
    b.when(
        &guarded,
        Filter::IsNotNull {
            field: target(&*scope, "never_present"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let info = resp.transaction.expect("transaction info present");
    assert_eq!(
        info.status,
        TransactionStatus::Committed,
        "commit must succeed cleanly"
    );
    assert!(
        resp.results[&OpSlot(guarded.slot())].skipped,
        "the guarded insert must be marked skipped"
    );

    // Observer reads AFTER commit, outside the tx — only the unconditional
    // row must be visible; the skipped insert must have left no trace in
    // the committed write-set.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut raw_count = 0usize;
    while let Some(page) = stream.next().await {
        raw_count += page.unwrap().len();
    }
    assert_eq!(
        raw_count, 1,
        "raw table scan must see exactly 1 committed row"
    );

    // Cross-check via a plain query read too, for a second independent view.
    let mut qb = Batch::new();
    qb.id(2);
    let all = qb
        .try_query("all", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("all lowers in interner-backed test scope");
    let qreq = qb.build();
    let qresp = execute_batch(&qreq, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        qresp.results[&OpSlot(all.slot())].records.len(),
        1,
        "only the unconditional insert's row must be committed; the \
         skipped insert must not have entered the tx write-set"
    );
}

/// Gap #2 (brief item 2): `when: false` on an alias whose op is a nested
/// `BatchOp::Batch` (Epic01 sub-batch) must skip the WHOLE recursion — the
/// inner ops of the sub-batch must never execute at all, not just have
/// their own results discarded.
#[tokio::test]
async fn when_false_on_sub_batch_alias_skips_entire_inner_recursion() {
    let resolver = setup_resolver().await;
    let _wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    // Build the inner batch: a plain insert that would be observable if it
    // ran (a seed check reads back afterwards).
    let mut inner = Batch::new();
    inner.id(99);
    inner.op_silent(
        "inner_insert",
        write::insert("users")
            .row(doc().set("name", "from-sub-batch").unwrap())
            .build(&scope)
            .expect("inner insert lowers in interner-backed test scope"),
    );
    let inner_req = inner.build();

    let mut outer = Batch::new();
    outer.id(1);
    let sub = outer.sub_batch_no_bind("sub", inner_req);
    // Force the sub-batch op to be skipped.
    outer.when(
        &sub,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    let req = outer.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert!(
        resp.results[&OpSlot(sub.slot())].skipped,
        "the sub-batch alias itself must be marked skipped"
    );

    // Confirm the inner insert never ran: a fresh read against "users"
    // must see zero rows.
    let mut qb = Batch::new();
    qb.id(2);
    let all = qb
        .try_query("all", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("all lowers in interner-backed test scope");
    let qreq = qb.build();
    let qresp = execute_batch(&qreq, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        qresp.results[&OpSlot(all.slot())].records.len(),
        0,
        "when: false on a sub-batch alias must skip its ENTIRE inner \
         recursion — the inner insert must never have executed"
    );
}

// ============================================================================
// after-edge + own `when` independence
// ============================================================================

/// Gap #3 (brief item 3): `B` has BOTH an `after`-edge onto a skipped `A`
/// (Explicit, non-cascading) AND its own independent `when` (unrelated to
/// `A`). `B` must run purely according to its own `when`, regardless of
/// `A` being skipped — the `after`-from-skipped-`A` edge contributes no
/// cascade, only a (now vacuous) ordering hint.
#[tokio::test]
async fn after_edge_from_skipped_alias_combined_with_own_independent_when() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.op_silent(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .build(&scope)
            .expect("seed insert lowers in interner-backed test scope"),
    );
    let seed_req = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let a = b
        .try_query(
            "a",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("status", "active"),
        )
        .expect("a lowers in interner-backed test scope");
    // `b_op` has an after-edge on `a` (Explicit-only, no $query ref to `a`)
    // AND its own independent `when`.
    let b_op = b.op_silent(
        "b_op",
        write::insert("users")
            .row(
                doc()
                    .set("name", "B")
                    .unwrap()
                    .set("status", "b-marker")
                    .unwrap(),
            )
            .build(&scope)
            .expect("b_op insert lowers in interner-backed test scope"),
    );
    b.after(&b_op, &a);
    // Force `a` to be skipped; `b_op`'s own `when` is TRUE (independent of `a`).
    b.when(
        &a,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    b.when(
        &b_op,
        Filter::IsNull {
            field: target(&*scope, "anything"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert!(
        resp.results[&OpSlot(a.slot())].skipped,
        "a's own when must skip it"
    );
    assert!(
        !resp.results[&OpSlot(b_op.slot())].skipped,
        "b_op must run per its OWN when (true), independent of the \
         after-only edge onto skipped 'a' — after-from-skipped is not a \
         cascade trigger"
    );
    assert!(
        resp.results[&OpSlot(b_op.slot())].stats.is_some(),
        "b_op must have actually executed"
    );

    // Now force b_op's own when to FALSE — it must skip on its own merit,
    // still independent of a's skip status (already skipped).
    let mut req2 = seed_req_for_after_own_when_false(&resolver).await;
    let _ = &mut req2;
}

/// Helper: rebuilds the same after+own-when scenario as the test above but
/// with `b_op`'s own `when` forced FALSE, to show `b_op` skips purely on
/// its own guard (not merely "because a was skipped").
async fn seed_req_for_after_own_when_false(resolver: &TestResolver) -> BatchRequest {
    let scope = users_scope(&resolver.db).await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut b = Batch::new();
    b.id(3);
    let a = b
        .try_query(
            "a",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("status", "active"),
        )
        .expect("a lowers in interner-backed test scope");
    let b_op = b.op_silent(
        "b_op",
        write::insert("users")
            .row(
                doc()
                    .set("name", "B2")
                    .unwrap()
                    .set("status", "b-marker2")
                    .unwrap(),
            )
            .build(&scope)
            .expect("b_op insert lowers in interner-backed test scope"),
    );
    b.after(&b_op, &a);
    b.when(
        &a,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    b.when(
        &b_op,
        Filter::IsNotNull {
            field: target(&*scope, "never_either"),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert!(resp.results[&OpSlot(a.slot())].skipped);
    assert!(
        resp.results[&OpSlot(b_op.slot())].skipped,
        "b_op must skip because its OWN when evaluated false, not because \
         'a' was skipped (after-only edges never cascade)"
    );

    req
}
