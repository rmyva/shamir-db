//! Extracted from `when_skip_tests.rs`: multi-level cascades,
//! `skipped` vs `return_result` semantics, plan-time validation of `when`
//! filters, `ValueCompare` scenarios, null-guards, and user scalars.
//! Shared fixtures (`users_scope`, `target`) and imports come from the
//! parent module via `use super::*;`.

use super::*;
use crate::query::batch::tests::executor::common::default_repo_scope;

// ============================================================================
// Multi-level cascades
// ============================================================================

/// Gap #4 (brief item 4): a 3-level DataFlow cascade — `C` depends on `B`
/// via `$query`, `B` depends on `A` via `$query`, `A` is skipped. Both `B`
/// AND `C` must cascade-skip (not just the immediate dependent `B`).
#[tokio::test]
async fn cascade_skip_propagates_through_three_level_dataflow_chain() {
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
    let bb = b
        .try_query(
            "b",
            Query::from("users").with_scope(Rc::clone(&scope)).where_eq(
                "name",
                a.first()
                    .field(&*scope, [NavStepInput::Key("name".to_string())])
                    .expect("reference resolves in test scope"),
            ),
        )
        .expect("b lowers in interner-backed test scope");
    let c = b
        .try_query(
            "c",
            Query::from("users").with_scope(Rc::clone(&scope)).where_eq(
                "name",
                bb.first()
                    .field(&*scope, [NavStepInput::Key("name".to_string())])
                    .expect("reference resolves in test scope"),
            ),
        )
        .expect("c lowers in interner-backed test scope");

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
        resp.results[&OpSlot(bb.slot())].skipped,
        "b (direct DataFlow dependent of skipped a) must cascade-skip"
    );
    assert!(
        resp.results[&OpSlot(c.slot())].skipped,
        "c (DataFlow dependent of skipped b, transitively of skipped a) \
         must ALSO cascade-skip through the full 3-level chain — not just \
         the immediate dependent"
    );
    let _ = &c;
}

// ============================================================================
// skipped vs return_result filtering
// ============================================================================

/// Gap #5 (brief item 5): `skipped: true` (via `when: false`) is a
/// distinct concept from `return_only`/`return_flagged` filtering. A
/// skipped alias with `return_result: true` is PRESENT in `results` with
/// `skipped: true`; an alias with `return_result: false` (silent) is
/// ABSENT from `results` regardless of its `when`/`skipped` status.
#[tokio::test]
async fn skipped_status_is_distinct_from_return_result_filtering() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut b = Batch::new();
    b.id(1);
    b.return_flagged();
    // Non-silent (return_result: true) + when: false → present, skipped: true.
    let visible = b
        .try_query(
            "visible_skipped",
            Query::from("users").with_scope(Rc::clone(&scope)),
        )
        .expect("visible_skipped lowers in interner-backed test scope");
    // Silent (return_result: false) + when: false → absent regardless.
    let hidden_skipped = b
        .try_query_silent(
            "hidden_skipped",
            Query::from("users").with_scope(Rc::clone(&scope)),
        )
        .expect("hidden_skipped lowers in interner-backed test scope");
    // Silent (return_result: false) + when: true (executes) → still absent.
    let hidden_executed = b
        .try_query_silent(
            "hidden_executed",
            Query::from("users").with_scope(Rc::clone(&scope)),
        )
        .expect("hidden_executed lowers in interner-backed test scope");

    b.when(
        &visible,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    b.when(
        &hidden_skipped,
        Filter::IsNotNull {
            field: target(&*scope, "never"),
        },
    );
    // hidden_executed has no `when` — always executes.
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert!(
        resp.results.contains_key(&OpSlot(visible.slot())),
        "return_result: true alias must be present in results even when skipped"
    );
    assert!(
        resp.results[&OpSlot(visible.slot())].skipped,
        "visible_skipped must carry skipped: true"
    );
    assert!(
        !resp.results.contains_key(&OpSlot(hidden_skipped.slot())),
        "return_result: false alias must be ABSENT from results regardless \
         of its when/skipped status"
    );
    assert!(
        !resp.results.contains_key(&OpSlot(hidden_executed.slot())),
        "return_result: false alias must be ABSENT from results even when \
         it actually executed (return_only filtering is orthogonal to when)"
    );
}

// ============================================================================
// Plan-time validation of `when` filters
// ============================================================================

/// Gap #7 (brief item 7): what actually happens when a `when` filter
/// references an op slot that is never declared anywhere in the batch.
///
/// Unlike Epic02's `$cond`-condition-missing-alias silent-miss (see
/// `cond_gap_tests.rs`'s `test_expr_arg_unresolvable_query_ref_is_none`,
/// which covers a `$query` ref that IS declared but whose path produced
/// no usable data), a `$query` ref to a genuinely UNDECLARED op slot inside
/// `when` is caught by `BatchPlanner::plan`'s strict-validation pass
/// (`crates/query/shamir-query-types/src/ops/batch/planner.rs` — "we use
/// **strict validation**... fails fast with a clear error instead of
/// producing wrong results"). The planner walks `when` for `$query` refs
/// (numeric `OpSlot`s) the same way it walks `where`/`$cond`/`$expr`, and
/// rejects any pointing at a slot absent from `queries` — at PLAN time,
/// before any op executes. `execute_batch` therefore returns
/// `Err(BatchError::UnknownAlias)` for the WHOLE batch (no op runs, no
/// `results` map is produced) — it does NOT silently skip just the
/// offending op the way a bad `$cond` condition would.
#[tokio::test]
async fn when_referencing_a_wholly_undeclared_alias_is_rejected_at_plan_time() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut b = Batch::new();
    b.id(1);
    let probe = b
        .try_query("probe", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("probe lowers in interner-backed test scope");
    // `$query` ref to an op slot that is never declared anywhere in this
    // request. Uses `ValueCompare` (not a field-based variant like `Eq`) so
    // this test exercises the UnknownAlias plan-time check specifically,
    // not the separate #651 `InvalidWhenFilter` field-based-comparison
    // rejection (see `when_field_based_comparison_is_rejected_at_plan_time`
    // below for that check).
    b.when(
        &probe,
        Filter::ValueCompare {
            left: FilterValue::Int(1),
            cmp: ValueCompareOp::Eq,
            right: qref_steps(999, vec![NavStep::Index(0)]),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err(
            "a when filter referencing a wholly undeclared op slot \
             must be rejected at plan time (strict validation), not \
             silently skip or panic",
        );

    match err {
        crate::query::batch::BatchError::UnknownAlias {
            alias,
            referenced_by,
        } => {
            assert_eq!(alias, OpSlot(999));
            assert_eq!(referenced_by, OpSlot(probe.slot()));
        }
        other => panic!("expected BatchError::UnknownAlias, got: {other:?}"),
    }
}

/// #651 fix: `Filter::ValueCompare` makes the ADR's own canonical scenario
/// — "run this op iff `$query_ref_A >= $query_ref_B`" (e.g. "debit iff
/// balance >= amount") — actually work, over BOTH directions. Unlike the
/// old field-based variants (which always folded to a fixed result against
/// the empty synthetic record — see `when_field_based_comparison_is_rejected...`
/// below), `ValueCompare` has no field/record dependency: both sides are
/// resolved via `resolve_filter_query` against `ctx.resolved_refs` at
/// match time, so a real cross-query comparison is finally reachable.
#[tokio::test]
async fn value_compare_makes_balance_gte_amount_scenario_work_sufficient_direction() {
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
                    .set("name", "alice")
                    .unwrap()
                    .set("balance", 100_i64)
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
    let balance_check = b
        .try_query(
            "balance_check",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("name", "alice"),
        )
        .expect("balance_check lowers in interner-backed test scope");
    let debit = b.op_silent(
        "debit",
        write::insert("users")
            .row(doc().set("name", "debit-row").unwrap())
            .build(&scope)
            .expect("debit insert lowers in interner-backed test scope"),
    );
    // balance (100, via $query ref to balance_check's first row) >= amount
    // (literal 40) — should evaluate true, so `debit` must run.
    b.when(
        &debit,
        Filter::ValueCompare {
            left: balance_check
                .first()
                .field(&*scope, [NavStepInput::Key("balance".to_string())])
                .expect("reference resolves in test scope"),
            cmp: ValueCompareOp::Gte,
            right: FilterValue::Int(40),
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
        !resp.results[&OpSlot(debit.slot())].skipped,
        "balance (100) >= amount (40) must evaluate true via ValueCompare \
         and execute the debit: {:?}",
        resp.results[&OpSlot(debit.slot())]
    );
}

/// Complementary direction of the scenario above: insufficient balance ->
/// `ValueCompare` evaluates false -> the op is skipped. Together the two
/// tests prove the comparison is genuinely data-driven, not "always true by
/// coincidence".
#[tokio::test]
async fn value_compare_makes_balance_gte_amount_scenario_work_insufficient_direction() {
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
                    .set("name", "bob")
                    .unwrap()
                    .set("balance", 10_i64)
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
    let balance_check = b
        .try_query(
            "balance_check",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("name", "bob"),
        )
        .expect("balance_check lowers in interner-backed test scope");
    let debit = b.op_silent(
        "debit",
        write::insert("users")
            .row(doc().set("name", "debit-row").unwrap())
            .build(&scope)
            .expect("debit insert lowers in interner-backed test scope"),
    );
    // balance (10) >= amount (40) is false -> debit must be skipped.
    b.when(
        &debit,
        Filter::ValueCompare {
            left: balance_check
                .first()
                .field(&*scope, [NavStepInput::Key("balance".to_string())])
                .expect("reference resolves in test scope"),
            cmp: ValueCompareOp::Gte,
            right: FilterValue::Int(40),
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
        resp.results[&OpSlot(debit.slot())].skipped,
        "balance (10) >= amount (40) must evaluate false via ValueCompare \
         and skip the debit: {:?}",
        resp.results[&OpSlot(debit.slot())]
    );
}

/// #651 safety net: an OLD field-based comparison variant (`Gte` here) used
/// inside `when` must be REJECTED at plan time with a clear
/// `BatchError::InvalidWhenFilter`, instead of silently folding to a fixed
/// result the way it did before this fix (`Gte`/`Eq`/etc. always folded to
/// `FilterNode::False` against the empty synthetic record's scratch
/// interner). This turns the old silent-wrong-answer bug into a caught,
/// explicit error that names the fix (`Filter::ValueCompare`).
#[tokio::test]
async fn when_field_based_comparison_is_rejected_at_plan_time() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut b = Batch::new();
    b.id(1);
    let probe = b
        .try_query("probe", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("probe lowers in interner-backed test scope");

    b.when(
        &probe,
        Filter::Gte {
            field: target(&*scope, "balance"),
            value: FilterValue::Int(40),
        },
    );
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err(
            "an old field-based comparison variant inside `when` must be \
             rejected at plan time, not silently folded to a fixed result",
        );

    match err {
        crate::query::batch::BatchError::InvalidWhenFilter { alias, message } => {
            assert_eq!(alias, OpSlot(probe.slot()));
            assert!(
                message.contains("ValueCompare"),
                "error message must name the fix (Filter::ValueCompare): {message}"
            );
        }
        other => panic!("expected BatchError::InvalidWhenFilter, got: {other:?}"),
    }
}

/// `IsNull`/`IsNotNull` remain a legitimate presence-guard pattern inside
/// `when` (ADR Decision 1) — they must NOT be rejected by the new #651
/// defensive check, unlike the OLD field-based comparison variants above.
#[tokio::test]
async fn is_null_and_is_not_null_remain_accepted_inside_when() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = users_scope(&resolver.db).await;

    let mut b = Batch::new();
    b.id(1);
    let probe = b
        .try_query("probe", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("probe lowers in interner-backed test scope");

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
        .expect("IsNull inside `when` must remain accepted, not rejected");
    assert!(!resp.results[&OpSlot(probe.slot())].skipped);
}

// ============================================================================
// User scalars inside `when`
// ============================================================================

/// Fix 2 (Finding 8) — a user-registered scalar referenced in a `when`
/// guard's `ValueCompare` must resolve correctly (not silently fall back to
/// builtins-only → Null → wrong skip/execute decision).
///
/// The `when` guard uses `$fn: my_double(21)` compared `Eq` against the
/// literal `42`. With the user scalar resolver threaded into `resolve_skip`
/// (via `.with_scalars(scalars)` at ~line 161 in `query_runner.rs`),
/// `my_double(21)` resolves to `Int(42)`, the `ValueCompare` evaluates
/// `42 == 42` → `true`, and the op executes normally.
///
/// **Pre-fix behavior** (builtins-only `ScalarResolver`): `my_double` is an
/// unknown function → `resolve_filter_query` returns `None` → the
/// `ValueCompare` arm `(None, _)` evaluates `false` for `Eq` → the op is
/// **skipped**. The test would fail at `!resp.results[&OpSlot(probe.slot())].skipped`
/// because the probe would be skipped instead of executed.
#[tokio::test]
async fn when_user_scalar_resolves_correctly_not_skipped() {
    let resolver = setup_resolver_with_scalars().await;
    let scope = users_scope(&resolver.db).await;

    let wire_scope = default_repo_scope(&resolver.db).await;
    let mut b = Batch::new();
    b.id(1);
    let probe = b
        .try_query("probe", Query::from("users").with_scope(Rc::clone(&scope)))
        .expect("probe lowers in interner-backed test scope");
    // `$fn: my_double(21)` == 42 → true (op executes).
    // my_double is a user-registered scalar that doubles its Int argument.
    b.when(
        &probe,
        Filter::ValueCompare {
            left: FilterValue::FnCall {
                call: FnCall::complex("my_double", vec![FilterValue::Int(21)]),
            },
            cmp: ValueCompareOp::Eq,
            right: FilterValue::Int(42),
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
        !resp.results[&OpSlot(probe.slot())].skipped,
        "when: $fn my_double(21) == 42 must evaluate true (user scalar resolved) \
         and execute the op — if skipped, the user scalar was not threaded into \
         resolve_skip's FilterContext: {:?}",
        resp.results[&OpSlot(probe.slot())]
    );
}
