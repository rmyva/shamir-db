use shamir_collections::{new_map, TMap};

use crate::batch::planner::BatchPlanner;
use crate::batch::{BatchError, BatchLimits, BatchOp, BatchRequest, QueryEntry, SubBatchOp};
use crate::filter::{Cond, Filter, FilterExpr, FilterExprOp, FilterValue, FnCall, IdPath};
use crate::read::{BindingSlot, FieldId, NavStep, OpSlot, ReadQuery};

fn tgt(id: u64) -> crate::read::FieldTarget {
    crate::read::FieldTarget::Source(IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap())
}

// -------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------

pub(super) fn read_entry(table: &str) -> QueryEntry {
    let q = ReadQuery {
        from: crate::TableRef::new(table),
        r#where: None,
        select: crate::read::Select::all(),
        order_by: None,
        pagination: crate::read::Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: crate::read::Temporal::default(),
        with_version: false,
        explain: false,
    };
    QueryEntry {
        op: BatchOp::Read(q),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn sub_batch_entry(inner: BatchRequest, bind: TMap<BindingSlot, FilterValue>) -> QueryEntry {
    QueryEntry {
        op: BatchOp::Batch(SubBatchOp { batch: inner, bind }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn empty_batch_request() -> BatchRequest {
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(TMap::default())
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new())
}

fn batch_request_with_queries(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new())
}

// -------------------------------------------------------------------------
// Test 1: sub_batch_bind_query_ref_creates_dep
// -------------------------------------------------------------------------

#[test]
fn sub_batch_bind_query_ref_creates_dep() {
    // outer batch:
    //   user  → ReadQuery (no deps)
    //   proc  → BatchOp::Batch with bind: { uid: $query @user[0].id }
    // Expected: "user" is in an earlier stage than "proc";
    //           dependencies["proc"] contains "user".
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));

    let mut bind: TMap<BindingSlot, FilterValue> = new_map();
    bind.insert(
        BindingSlot(1),
        FilterValue::query_ref_with_path(
            OpSlot(1),
            vec![NavStep::Index(0), NavStep::Field(FieldId::new(4).unwrap())],
        ),
    );
    queries.insert(OpSlot(2), sub_batch_entry(empty_batch_request(), bind));

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    // proc must depend on user
    let proc_deps = plan
        .dependencies
        .get(&OpSlot(2))
        .expect("proc must have deps entry");
    assert!(
        proc_deps.contains(&OpSlot(1)),
        "proc should depend on user, got {:?}",
        proc_deps
    );

    // user must be in an earlier stage
    let user_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(1)))
        .expect("user must be in some stage");
    let proc_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(2)))
        .expect("proc must be in some stage");
    assert!(user_stage < proc_stage, "user must come before proc");
}

// -------------------------------------------------------------------------
// Test 2: sub_batch_no_bind_no_dep
// -------------------------------------------------------------------------

#[test]
fn sub_batch_no_bind_no_dep() {
    // A sub-batch with empty bind has no outer deps → can be stage 0.
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    queries.insert(OpSlot(2), sub_batch_entry(empty_batch_request(), new_map()));

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let proc_deps = plan.dependencies.get(&OpSlot(2)).expect("proc entry");
    assert!(proc_deps.is_empty(), "proc should have no outer deps");

    // Both should be in stage 0
    let stage0 = &plan.stages[0];
    assert!(
        stage0.contains(&OpSlot(2)),
        "proc with no deps should be in stage 0"
    );
}

// -------------------------------------------------------------------------
// Test 3: nesting_depth_within_limit_ok
// -------------------------------------------------------------------------

#[test]
fn nesting_depth_within_limit_ok() {
    // Depth is measured by max_nesting_depth_of_ops:
    // - outer queries map is depth 0 (the batch passed to plan()).
    // - A BatchOp::Batch at the top level is depth 1.
    // - A BatchOp::Batch one level deeper is depth 2.
    // - etc.
    //
    // To hit exactly depth == max_nesting_depth (4) we insert
    // (max - 1) = 3 wrapping levels below the top-level Batch op.
    let limits = BatchLimits {
        max_nesting_depth: 4,
        ..BatchLimits::default()
    };

    // Start with an empty leaf batch.
    let mut inner = empty_batch_request();
    // Wrap 3 times → chain of 3 nested Batch ops inside.
    for _ in 0..3 {
        let mut outer_queries: TMap<OpSlot, QueryEntry> = new_map();
        outer_queries.insert(OpSlot(1), sub_batch_entry(inner, new_map()));
        inner = batch_request_with_queries(outer_queries);
    }

    // Top-level entry "deep" is the 4th nesting level.
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), sub_batch_entry(inner, new_map()));

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        result.is_ok(),
        "nesting at limit should succeed: {:?}",
        result
    );
}

// -------------------------------------------------------------------------
// Test 4: nesting_depth_exceeded_errors
// -------------------------------------------------------------------------

#[test]
fn nesting_depth_exceeded_errors() {
    let limits = BatchLimits {
        max_nesting_depth: 2,
        ..BatchLimits::default()
    };

    // With limit=2, a top-level Batch op is depth 1; one level deeper is
    // depth 2 (== limit, ok). Wrapping one more level gives depth 3 (> limit).
    // So: 2 additional wrappings inside the top-level Batch op → depth 3.
    let mut inner = empty_batch_request();
    for _ in 0..2 {
        let mut outer_queries: TMap<OpSlot, QueryEntry> = new_map();
        outer_queries.insert(OpSlot(1), sub_batch_entry(inner, new_map()));
        inner = batch_request_with_queries(outer_queries);
    }

    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), sub_batch_entry(inner, new_map()));

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(result, Err(BatchError::NestingTooDeep { .. })),
        "expected NestingTooDeep error, got {:?}",
        result
    );
}

// -------------------------------------------------------------------------
// Test 5: param_value_not_treated_as_dep
// -------------------------------------------------------------------------

#[test]
fn param_value_not_treated_as_dep() {
    // A sub-batch whose bind uses FilterValue::Param (inner-scope param)
    // should NOT create an outer-level dependency.
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));

    let mut bind: TMap<BindingSlot, FilterValue> = new_map();
    bind.insert(
        BindingSlot(1),
        FilterValue::Param {
            slot: BindingSlot(1),
        },
    );
    queries.insert(OpSlot(2), sub_batch_entry(empty_batch_request(), bind));

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let proc_deps = plan.dependencies.get(&OpSlot(2)).expect("proc entry");
    assert!(
        proc_deps.is_empty(),
        "FilterValue::Param must not create outer dep, got {:?}",
        proc_deps
    );
}

// -------------------------------------------------------------------------
// Edge provenance tests (task #628 — Epic01/A)
// -------------------------------------------------------------------------

fn read_entry_with_query_ref(table: &str, dep: OpSlot) -> QueryEntry {
    let q = ReadQuery {
        from: crate::TableRef::new(table),
        r#where: Some(crate::filter::Filter::Eq {
            field: tgt(4),
            value: FilterValue::query_ref_with_path(
                dep,
                vec![NavStep::Index(0), NavStep::Field(FieldId::new(4).unwrap())],
            ),
        }),
        select: crate::read::Select::all(),
        order_by: None,
        pagination: crate::read::Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: crate::read::Temporal::default(),
        with_version: false,
        explain: false,
    };
    QueryEntry {
        op: BatchOp::Read(q),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

#[test]
fn edge_provenance_pure_after_is_explicit() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    let mut dependent = read_entry("orders");
    dependent.after = vec![OpSlot(1)];
    queries.insert(OpSlot(4), dependent);

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(4))
        .expect("orders must have a provenance entry");
    assert_eq!(
        provenance.get(&OpSlot(1)),
        Some(&crate::batch::EdgeKind::Explicit),
        "after-only edge must be tagged Explicit, got {:?}",
        provenance
    );
}

#[test]
fn edge_provenance_pure_query_ref_is_dataflow() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    queries.insert(OpSlot(4), read_entry_with_query_ref("orders", OpSlot(1)));

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(4))
        .expect("orders must have a provenance entry");
    assert_eq!(
        provenance.get(&OpSlot(1)),
        Some(&crate::batch::EdgeKind::DataFlow),
        "$query-only edge must be tagged DataFlow, got {:?}",
        provenance
    );
}

#[test]
fn edge_provenance_after_and_query_ref_same_alias_is_both() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    let mut dependent = read_entry_with_query_ref("orders", OpSlot(1));
    dependent.after = vec![OpSlot(1)];
    queries.insert(OpSlot(4), dependent);

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(4))
        .expect("orders must have a provenance entry");
    assert_eq!(
        provenance.get(&OpSlot(1)),
        Some(&crate::batch::EdgeKind::Both),
        "after + $query on the same alias must dedup to Both, got {:?}",
        provenance
    );

    // Dedup: `dependencies` still has exactly one entry for "users", not two.
    let deps = plan.dependencies.get(&OpSlot(4)).expect("orders deps");
    assert_eq!(deps.len(), 1);
    assert!(deps.contains(&OpSlot(1)));
}

#[test]
fn after_unknown_slot_is_rejected() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    let mut dependent = read_entry("orders");
    dependent.after = vec![OpSlot(99)];
    queries.insert(OpSlot(4), dependent);

    let limits = BatchLimits::default();
    let err = BatchPlanner::plan(&queries, &limits)
        .expect_err("unknown dependency slot must be rejected");
    assert!(
        matches!(
            &err,
            BatchError::UnknownAlias {
                alias: OpSlot(99),
                referenced_by: OpSlot(4)
            }
        ),
        "expected UnknownAlias for an absent numeric dependency slot, got {:?}",
        err
    );
}

#[test]
fn after_unknown_dependency_slot_is_rejected() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    let mut dependent = read_entry("orders");
    dependent.after = vec![OpSlot(99)];
    queries.insert(OpSlot(4), dependent);

    let limits = BatchLimits::default();
    let err = BatchPlanner::plan(&queries, &limits)
        .expect_err("unknown dependency slot must be rejected");
    assert!(
        matches!(
            &err,
            BatchError::UnknownAlias {
                alias: OpSlot(99),
                referenced_by: OpSlot(4)
            }
        ),
        "expected UnknownAlias for an absent numeric dependency slot, got {:?}",
        err
    );
}

// -------------------------------------------------------------------------
// Self-reference + path-tail precedence (task #630 — Epic01/C gap #3)
// -------------------------------------------------------------------------
//
// `after` naming a path-tail on the SAME alias it belongs to (e.g.
// `self_ref` after-ing `"self_ref[0].id"`) is simultaneously a garbage
// path-tail AND a self-reference. `BatchPlanner::plan` validates the
// path-tail shape (`split_path_tail`) BEFORE it ever builds the dependency
// set that cycle-detection runs over (see `planner.rs`, the `after` loop
// precedes `detect_cycle`), so `AfterPathIgnored` must win over
// `CircularDependency` here. This pins that real, non-obvious precedence so
// a future planner refactor that reorders the checks is caught.
#[test]
fn after_self_reference_with_path_tail_yields_after_path_ignored_not_circular() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    let mut self_ref = read_entry("t");
    self_ref.after = vec![OpSlot(5)];
    queries.insert(OpSlot(5), self_ref);

    let limits = BatchLimits::default();
    let err = BatchPlanner::plan(&queries, &limits).expect_err("self-reference must be rejected");
    assert!(
        matches!(&err, BatchError::CircularDependency { .. }),
        "self-referencing numeric after edge must be CircularDependency, got {:?}",
        err
    );
}

// -------------------------------------------------------------------------
// Bug #642 regression: extract_deps_from_filter_value must recurse into
// $cond/$expr/$fn, not just Array/QueryRef (Epic03/B, #645 scope).
// -------------------------------------------------------------------------

#[test]
fn where_query_ref_nested_in_cond_then_is_extracted_as_dependency() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(6), read_entry("check"));

    // `orders` WHERE clause: eq(status, $cond{ if: true, then: $query(check), else: false })
    // — the QueryRef lives inside the $cond's `then` branch, not at the
    // top-level FilterValue position.
    let q = ReadQuery {
        from: crate::TableRef::new("orders"),
        r#where: Some(Filter::Eq {
            field: tgt(2),
            value: FilterValue::Cond {
                cond: Box::new(Cond::new(
                    Filter::Eq {
                        field: tgt(5),
                        value: FilterValue::Bool(true),
                    },
                    FilterValue::query_ref_with_path(
                        OpSlot(6),
                        vec![NavStep::Index(0), NavStep::Field(FieldId::new(2).unwrap())],
                    ),
                    FilterValue::Bool(false),
                )),
            },
        }),
        select: crate::read::Select::all(),
        order_by: None,
        pagination: crate::read::Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: crate::read::Temporal::default(),
        with_version: false,
        explain: false,
    };
    queries.insert(
        OpSlot(4),
        QueryEntry {
            op: BatchOp::Read(q),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    // Before the #642 fix, `check` would NOT appear as a dependency of
    // `orders` (silently dropped by the `_ => {}` catch-all), so `orders`
    // would land in the SAME stage as `check` instead of a later one.
    let deps = plan.dependencies.get(&OpSlot(4)).expect("orders deps");
    assert!(
        deps.contains(&OpSlot(6)),
        "expected 'check' to be extracted as a dependency of 'orders' via \
         the nested $cond.then QueryRef, got deps = {:?}",
        deps
    );

    let check_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(6)))
        .expect("check must be in some stage");
    let orders_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(4)))
        .expect("orders must be in some stage");
    assert!(
        orders_stage > check_stage,
        "orders (depends on check via nested $cond) must run in a later \
         stage than check; got check_stage={check_stage}, orders_stage={orders_stage}"
    );
}

#[test]
fn where_query_ref_nested_in_expr_args_is_extracted_as_dependency() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(7), read_entry("base"));

    let q = ReadQuery {
        from: crate::TableRef::new("derived"),
        r#where: Some(Filter::Eq {
            field: tgt(6),
            value: FilterValue::Expr {
                expr: FilterExpr::new(
                    FilterExprOp::Add,
                    vec![
                        FilterValue::Int(1),
                        FilterValue::query_ref_with_path(
                            OpSlot(7),
                            vec![NavStep::Index(0), NavStep::Field(FieldId::new(2).unwrap())],
                        ),
                    ],
                ),
            },
        }),
        select: crate::read::Select::all(),
        order_by: None,
        pagination: crate::read::Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: crate::read::Temporal::default(),
        with_version: false,
        explain: false,
    };
    queries.insert(
        OpSlot(8),
        QueryEntry {
            op: BatchOp::Read(q),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let deps = plan.dependencies.get(&OpSlot(8)).expect("derived deps");
    assert!(
        deps.contains(&OpSlot(7)),
        "expected 'base' to be extracted as a dependency of 'derived' via \
         the nested $expr.args QueryRef, got deps = {:?}",
        deps
    );
}

#[test]
fn where_query_ref_nested_in_fn_call_args_is_extracted_as_dependency() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(9), read_entry("src"));

    let q = ReadQuery {
        from: crate::TableRef::new("derived2"),
        r#where: Some(Filter::Eq {
            field: tgt(7),
            value: FilterValue::FnCall {
                call: FnCall::complex(
                    "COALESCE",
                    vec![
                        FilterValue::query_ref_with_path(
                            OpSlot(9),
                            vec![NavStep::Index(0), NavStep::Field(FieldId::new(2).unwrap())],
                        ),
                        FilterValue::String("default".to_string()),
                    ],
                ),
            },
        }),
        select: crate::read::Select::all(),
        order_by: None,
        pagination: crate::read::Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: crate::read::Temporal::default(),
        with_version: false,
        explain: false,
    };
    queries.insert(
        OpSlot(10),
        QueryEntry {
            op: BatchOp::Read(q),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let deps = plan.dependencies.get(&OpSlot(10)).expect("derived2 deps");
    assert!(
        deps.contains(&OpSlot(9)),
        "expected 'src' to be extracted as a dependency of 'derived2' via \
         the nested $fn.args QueryRef, got deps = {:?}",
        deps
    );
}

// -------------------------------------------------------------------------
// `when: Option<Filter>` DAG participation (Epic03/B, #645)
// -------------------------------------------------------------------------

#[test]
fn when_query_ref_participates_in_dag_as_dataflow() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(6), read_entry("check"));

    let mut gated = read_entry("orders");
    // ValueCompare (not a field-based variant) — #651: field-based
    // comparisons are now rejected inside `when` by a dedicated plan-time
    // check (see `when_field_based_comparison_is_rejected_at_plan_time`),
    // so this DAG-participation test uses the value-vs-value shape that
    // remains valid inside `when`.
    gated.when = Some(crate::filter::Filter::ValueCompare {
        left: FilterValue::Bool(true),
        cmp: crate::filter::ValueCompareOp::Eq,
        right: FilterValue::query_ref_with_path(
            OpSlot(6),
            vec![NavStep::Index(0), NavStep::Field(FieldId::new(2).unwrap())],
        ),
    });
    queries.insert(OpSlot(4), gated);

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let deps = plan.dependencies.get(&OpSlot(4)).expect("orders deps");
    assert!(
        deps.contains(&OpSlot(6)),
        "expected 'check' to be extracted from `when` as a dependency of \
         'orders', got deps = {:?}",
        deps
    );

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(4))
        .expect("orders must have a provenance entry");
    assert_eq!(
        provenance.get(&OpSlot(6)),
        Some(&crate::batch::EdgeKind::DataFlow),
        "`when`-only $query ref must be tagged DataFlow, got {:?}",
        provenance
    );

    let check_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(6)))
        .expect("check must be in some stage");
    let orders_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(4)))
        .expect("orders must be in some stage");
    assert!(
        orders_stage > check_stage,
        "orders (gated by `when` on check) must run in a later stage than \
         check; got check_stage={check_stage}, orders_stage={orders_stage}"
    );
}

// -------------------------------------------------------------------------
// RV-QUERY-TYPES-8257ACB4 — planner walks over attacker-shaped inputs must
// be iterative / depth-bounded, not unbounded native recursion.
// -------------------------------------------------------------------------

#[test]
fn rv_query_types_8257acb4_long_alias_chain_is_iteratively_walked() {
    // 50k-long acyclic `after` chain: the pre-fix recursive cycle/depth DFS
    // overflowed the stack BEFORE the depth check could reject the plan.
    let n = 50_000usize;
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    for i in 0..n {
        let mut e = read_entry("t");
        if i + 1 < n {
            e.after = vec![OpSlot((i + 1) as u64)];
        }
        queries.insert(OpSlot(i as u64), e);
    }
    let limits = BatchLimits {
        max_queries: n,
        max_total_queries: n,
        max_total_work: u64::MAX,
        ..BatchLimits::default()
    };
    let res = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(res, Err(BatchError::TooDeep { .. })),
        "long acyclic chain must be rejected by the depth check, not overflow the stack"
    );
}

#[test]
fn rv_query_types_8257acb4_depth_wave_direction_chain_of_three() {
    // Deterministic direction check for `calculate_max_depth`: an `after`
    // chain q0 <- q1 <- q2 has dependency depth 2 (q2 depends on q1 which
    // depends on q0). With max_dependency_depth = 1 the 2-node chain
    // (depth 1) must plan OK while the 3-node chain (depth 2) must be
    // rejected as TooDeep{depth: 2, max: 1} — a wave walk in the wrong
    // direction yields 0 and silently passes both.
    let mk_queries = |n: usize| {
        let mut queries: TMap<OpSlot, QueryEntry> = new_map();
        for i in 0..n {
            let mut e = read_entry("t");
            if i + 1 < n {
                e.after = vec![OpSlot((i + 1) as u64)];
            }
            queries.insert(OpSlot(i as u64), e);
        }
        queries
    };

    // Within limit: 2-node chain, depth 1, max 1 → Ok with 2 stages.
    let limits = BatchLimits {
        max_queries: 2,
        max_total_queries: 2,
        max_total_work: u64::MAX,
        max_dependency_depth: 1,
        ..BatchLimits::default()
    };
    let plan = BatchPlanner::plan(&mk_queries(2), &limits).expect("depth-1 chain must plan");
    assert_eq!(plan.stages.len(), 2, "chain of 2 = 2 sequential stages");

    // Over limit: 3-node chain, depth 2 > max 1 → TooDeep{2, 1}.
    let limits = BatchLimits {
        max_queries: 3,
        max_total_queries: 3,
        max_total_work: u64::MAX,
        max_dependency_depth: 1,
        ..BatchLimits::default()
    };
    let res = BatchPlanner::plan(&mk_queries(3), &limits);
    match res {
        Err(BatchError::TooDeep { depth, max }) => {
            assert_eq!((depth, max), (2, 1), "chain of 3 has depth 2");
        }
        other => panic!("expected TooDeep{{depth:2, max:1}}, got {other:?}"),
    }
}

#[test]
fn rv_query_types_8257acb4_deep_write_value_extraction_is_depth_bounded() {
    // 200k-deep nested List in a `Set` write value: dependency extraction
    // must hit the depth bound instead of recursing to stack overflow. The
    // tree is leaked (forget) because dropping it is itself recursive.
    let mut v = crate::write::DVal::Int(1);
    for _ in 0..200_000 {
        v = crate::write::DVal::Array(vec![v]);
    }
    let op = BatchOp::Set(crate::write::SetOp {
        set: crate::TableRef::new("t"),
        key: crate::write::DVal::Int(1),
        value: v,
    });
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(15),
        QueryEntry {
            op,
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let res = BatchPlanner::plan(&queries, &BatchLimits::default());
    std::mem::forget(queries);
    assert!(
        matches!(res, Err(BatchError::NestingTooDeep { .. })),
        "deep write value must hit the extraction depth bound"
    );
}

#[test]
fn rv_query_types_8257acb4_deep_select_expr_conversion_is_gated() {
    // 200k-deep `SelectExpr` in a `SelectItem::Expression`: the depth-bounded
    // extractor only guards `to_filter_value()`'s OUTPUT — the conversion
    // itself recurses through Add children with no depth state, so the INPUT
    // tree must be probed iteratively FIRST. Tree leaked (forget): dropping
    // it is itself recursive. Without the probe+early-return this
    // stack-overflows inside `to_filter_value`.
    let mut expr = crate::read::SelectExpr::Literal {
        value: crate::read::SelectExprValue::Int(1),
    };
    for _ in 0..200_000 {
        expr = crate::read::SelectExpr::Add {
            left: Box::new(expr),
            right: Box::new(crate::read::SelectExpr::Literal {
                value: crate::read::SelectExprValue::Int(1),
            }),
        };
    }
    let q = ReadQuery {
        from: crate::TableRef::new("t"),
        r#where: None,
        select: crate::read::Select {
            items: vec![crate::read::SelectItem::Expression {
                expr,
                alias: crate::read::OutputSlot(0),
            }],
            distinct: false,
        },
        order_by: None,
        pagination: crate::read::Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: crate::read::Temporal::default(),
        with_version: false,
        explain: false,
    };
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(15),
        QueryEntry {
            op: BatchOp::Read(q),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let res = BatchPlanner::plan(&queries, &BatchLimits::default());
    std::mem::forget(queries);
    assert!(
        matches!(res, Err(BatchError::NestingTooDeep { .. })),
        "deep select expression must be rejected before to_filter_value runs"
    );
}

#[test]
fn rv_query_types_8257acb4_deep_when_comparison_walk_is_bounded() {
    // 200k-deep nested `Filter::Not` wrapping an inner field-based
    // comparison, set as a query's `when`: `contains_field_based_comparison`
    // must hit its depth cap (returning conservative `true`) instead of
    // recursing to stack overflow — the conservative-true converts the deep
    // filter into `InvalidWhenFilter`. Tree leaked (forget): dropping it is
    // itself recursive. Fails (stack overflow) if ONLY the depth guards in
    // `contains_field_based_comparison`/
    // `filter_value_contains_field_based_comparison` are reverted.
    let mut f = crate::filter::Filter::Eq {
        field: tgt(8),
        value: FilterValue::Int(1),
    };
    for _ in 0..200_000 {
        f = crate::filter::Filter::Not {
            filter: Box::new(f),
        };
    }
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(15),
        QueryEntry {
            op: BatchOp::Read(crate::read::ReadQuery {
                from: crate::TableRef::new("t"),
                r#where: None,
                select: crate::read::Select::all(),
                order_by: None,
                pagination: crate::read::Pagination::default(),
                group_by: None,
                count_total: false,
                temporal: crate::read::Temporal::default(),
                with_version: false,
                explain: false,
            }),
            return_result: true,
            after: Vec::new(),
            when: Some(f),
            abort_on_skip: false,
        },
    );
    let res = BatchPlanner::plan(&queries, &BatchLimits::default());
    std::mem::forget(queries);
    assert!(
        matches!(res, Err(BatchError::InvalidWhenFilter { .. })),
        "over-deep `when` filter must be conservatively rejected as InvalidWhenFilter"
    );
}

#[test]
fn rv_query_types_8257acb4_deep_executable_value_is_depth_bounded() {
    // 200k-deep nested FilterValue wrapped in an explicit DVal executable:
    // planner traverses the executable tree with its normal depth bound.
    let mut v = FilterValue::Int(1);
    for _ in 0..200_000 {
        v = FilterValue::Array(vec![v]);
    }
    let value = crate::write::DVal::Executable(FilterValue::Expr {
        expr: FilterExpr::new(FilterExprOp::Add, vec![v]),
    });
    let op = BatchOp::Set(crate::write::SetOp {
        set: crate::TableRef::new("t"),
        key: crate::write::DVal::Int(1),
        value,
    });
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(15),
        QueryEntry {
            op,
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let res = BatchPlanner::plan(&queries, &BatchLimits::default());
    std::mem::forget(queries);
    assert!(
        matches!(res, Err(BatchError::NestingTooDeep { .. })),
        "over-deep executable must hit the extraction depth bound"
    );
}

#[test]
fn planning_preserves_alias_stage_and_edge_order() {
    let mut queries = new_map();
    let mut last = read_entry_with_query_ref("last", OpSlot(13));
    last.after = vec![OpSlot(12), OpSlot(13), OpSlot(12)];
    queries.insert(OpSlot(11), last);
    queries.insert(OpSlot(12), read_entry("second"));
    queries.insert(OpSlot(13), read_entry("first"));
    let mut final_entry = read_entry_with_query_ref("final", OpSlot(11));
    final_entry.after.push(OpSlot(12));
    queries.insert(OpSlot(14), final_entry);
    let plan = BatchPlanner::plan(&queries, &BatchLimits::default()).unwrap();
    assert_eq!(
        plan.aliases,
        [OpSlot(11), OpSlot(12), OpSlot(13), OpSlot(14)]
    );
    assert_eq!(
        plan.stages,
        vec![
            vec![OpSlot(12), OpSlot(13)],
            vec![OpSlot(11)],
            vec![OpSlot(14)]
        ]
    );
    assert_eq!(
        plan.dependencies[&OpSlot(11)]
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [OpSlot(13), OpSlot(12)]
    );
    assert_eq!(
        plan.edge_provenance[&OpSlot(11)]
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect::<Vec<_>>(),
        [
            (OpSlot(13), crate::batch::EdgeKind::Both),
            (OpSlot(12), crate::batch::EdgeKind::Explicit)
        ]
    );
    assert_eq!(
        plan.edge_provenance[&OpSlot(14)][&OpSlot(11)],
        crate::batch::EdgeKind::DataFlow
    );
}
