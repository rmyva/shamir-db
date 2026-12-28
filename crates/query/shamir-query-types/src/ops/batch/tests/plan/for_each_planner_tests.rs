//! Planner-level tests for `BatchOp::ForEach` (Epic04/D, #655 gap 1).
//!
//! Covers the parts of `docs/dev-artifacts/design/oql-04-loops-foreach-adr.md`
//! Decision 1/3 that are exercised by `BatchPlanner::plan` but not yet
//! pinned by a test: dependency extraction from `over`, black-box
//! non-unfolding of the loop body, the static DoS gate that folds
//! `iterations × body.len()` into `max_queries`, and nesting-depth
//! accounting for a `ForEach` body (mirrors the existing `SubBatchOp`
//! coverage in `planner_tests.rs`).

use shamir_collections::{new_map, TMap};

use crate::batch::planner::BatchPlanner;
use crate::batch::{BatchError, BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry};
use crate::filter::FilterValue;
use crate::read::{BindingSlot, FieldId, NavStep, OpSlot, ReadQuery};

// -------------------------------------------------------------------------
// Helpers (mirrors planner_tests.rs's conventions)
// -------------------------------------------------------------------------

fn read_entry(table: &str) -> QueryEntry {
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

fn for_each_entry(over: FilterValue, batch: BatchRequest) -> QueryEntry {
    QueryEntry {
        op: BatchOp::ForEach(ForEachOp {
            over,
            bind_row: BindingSlot(0),
            batch,
        }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

// -------------------------------------------------------------------------
// Dependency extraction from `over` (ADR Decision 1 — "outer deps come
// exclusively from `over`", planner.rs around line 288).
// -------------------------------------------------------------------------

#[test]
fn for_each_over_query_ref_creates_dep() {
    // outer batch:
    //   a    -> ReadQuery (no deps)
    //   loop -> ForEach { over: $query @a[].id, bind_row: 0, batch: {} }
    // Expected: "a" is in an earlier stage than "loop";
    //           dependencies["loop"] contains "a".
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), read_entry("users"));
    queries.insert(
        OpSlot(2),
        for_each_entry(
            FilterValue::query_ref_with_path(
                OpSlot(1),
                vec![NavStep::All, NavStep::Field(FieldId::new(1).unwrap())],
            ),
            empty_batch_request(),
        ),
    );

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let loop_deps = plan
        .dependencies
        .get(&OpSlot(2))
        .expect("loop must have deps entry");
    assert!(
        loop_deps.contains(&OpSlot(1)),
        "loop should depend on a via `over`, got {:?}",
        loop_deps
    );

    let a_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(1)))
        .expect("a must be in some stage");
    let loop_stage = plan
        .stages
        .iter()
        .position(|s| s.contains(&OpSlot(2)))
        .expect("loop must be in some stage");
    assert!(a_stage < loop_stage, "a must come before loop");
}

#[test]
fn for_each_literal_over_has_no_outer_dep() {
    // A ForEach whose `over` is a literal array has no outer deps -> can be
    // stage 0, mirroring `sub_batch_no_bind_no_dep`.
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(2),
        for_each_entry(
            FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
            empty_batch_request(),
        ),
    );

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    let loop_deps = plan.dependencies.get(&OpSlot(2)).expect("loop entry");
    assert!(
        loop_deps.is_empty(),
        "literal-array `over` must not create an outer dep, got {:?}",
        loop_deps
    );
    assert!(
        plan.stages[0].contains(&OpSlot(2)),
        "loop with no deps should be in stage 0"
    );
}

// -------------------------------------------------------------------------
// Black-box non-unfolding: the ForEach body's own internal aliases must NOT
// appear as top-level nodes in the parent BatchPlanner's stages/DAG.
// -------------------------------------------------------------------------

#[test]
fn for_each_body_aliases_do_not_unfold_into_parent_dag() {
    // Inner body has its own alias "inner_read", which must NOT show up
    // anywhere in the OUTER plan's stages/dependencies -- only "loop" does.
    let mut inner_queries: TMap<OpSlot, QueryEntry> = new_map();
    inner_queries.insert(OpSlot(3), read_entry("orders"));
    let inner_batch = batch_request_with_queries(inner_queries);

    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(2),
        for_each_entry(FilterValue::Array(vec![]), inner_batch),
    );

    let limits = BatchLimits::default();
    let plan = BatchPlanner::plan(&queries, &limits).expect("plan should succeed");

    // Only "loop" is a top-level alias/node -- the inner alias never
    // appears in dependencies or any stage.
    assert_eq!(
        plan.aliases,
        vec![OpSlot(2)],
        "the outer plan's aliases must be exactly the top-level entries, \
         not the ForEach body's inner aliases"
    );
    assert!(
        !plan.dependencies.contains_key(&OpSlot(3)),
        "the ForEach body's inner alias must not appear in the outer \
         plan's dependency map, got {:?}",
        plan.dependencies
    );
    for stage in &plan.stages {
        assert!(
            !stage.contains(&OpSlot(3)),
            "the ForEach body's inner alias must not appear in any outer \
             stage, got stages={:?}",
            plan.stages
        );
    }
}

// -------------------------------------------------------------------------
// Static DoS gate (ADR Decision 3): literal `over` of length N and a body
// of M queries fold `N * M` into the same `max_queries` budget.
// -------------------------------------------------------------------------

#[test]
fn for_each_static_dos_gate_under_budget_succeeds() {
    // N=2 iterations * M=2 body queries = 4 virtual units, well under the
    // default max_queries (50).
    let mut inner_queries: TMap<OpSlot, QueryEntry> = new_map();
    inner_queries.insert(OpSlot(4), read_entry("orders"));
    inner_queries.insert(OpSlot(5), read_entry("orders"));
    let inner_batch = batch_request_with_queries(inner_queries);

    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(2),
        for_each_entry(
            FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
            inner_batch,
        ),
    );

    let limits = BatchLimits::default();
    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        result.is_ok(),
        "2 iterations * 2 body queries = 4 virtual units, under max_queries(50): {:?}",
        result
    );
}

#[test]
fn for_each_static_dos_gate_over_budget_errors() {
    // N=10 iterations * M=10 body queries = 100 virtual units, over a
    // tightened max_queries(50) budget -> must be rejected at plan time,
    // before any iteration would ever run.
    let limits = BatchLimits {
        max_queries: 50,
        ..BatchLimits::default()
    };

    let mut inner_queries: TMap<OpSlot, QueryEntry> = new_map();
    for i in 0..10 {
        inner_queries.insert(OpSlot(i as u64), read_entry("orders"));
    }
    let inner_batch = batch_request_with_queries(inner_queries);

    let over_items: Vec<FilterValue> = (0..10).map(FilterValue::Int).collect();

    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(2),
        for_each_entry(FilterValue::Array(over_items), inner_batch),
    );

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(
            result,
            Err(BatchError::TooManyQueries {
                count: 100,
                max: 50,
            })
        ),
        "10 iterations * 10 body queries = 100 virtual units must be \
         rejected as TooManyQueries{{count:100,max:50}}, got {:?}",
        result
    );
}

// -------------------------------------------------------------------------
// Nesting-depth accounting: a ForEach node's body counts toward
// max_nesting_depth the same way a SubBatchOp's body does.
// -------------------------------------------------------------------------

#[test]
fn for_each_nesting_depth_within_limit_ok() {
    // Same construction as planner_tests.rs's
    // `nesting_depth_within_limit_ok`, but with a ForEach at the top level
    // instead of a SubBatchOp.
    let limits = BatchLimits {
        max_nesting_depth: 4,
        ..BatchLimits::default()
    };

    // Start with an empty leaf batch, wrap 3 times with plain sub-batches
    // to reach 3 levels of nesting below the top-level ForEach.
    let mut inner = empty_batch_request();
    for _ in 0..3 {
        let mut outer_queries: TMap<OpSlot, QueryEntry> = new_map();
        outer_queries.insert(
            OpSlot(6),
            QueryEntry {
                op: BatchOp::Batch(crate::batch::SubBatchOp {
                    batch: inner,
                    bind: TMap::default(),
                }),
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
        inner = batch_request_with_queries(outer_queries);
    }

    // Top-level "deep" is a ForEach wrapping the 3-deep chain -> 4th level.
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(7), for_each_entry(FilterValue::Array(vec![]), inner));

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        result.is_ok(),
        "ForEach nesting at limit should succeed: {:?}",
        result
    );
}

#[test]
fn for_each_nesting_depth_exceeded_errors() {
    let limits = BatchLimits {
        max_nesting_depth: 2,
        ..BatchLimits::default()
    };

    // With limit=2: a top-level ForEach op is depth 1; one level deeper via
    // a plain sub-batch is depth 2 (== limit, ok); wrapping one more level
    // gives depth 3 (> limit).
    let mut inner = empty_batch_request();
    for _ in 0..2 {
        let mut outer_queries: TMap<OpSlot, QueryEntry> = new_map();
        outer_queries.insert(
            OpSlot(6),
            QueryEntry {
                op: BatchOp::Batch(crate::batch::SubBatchOp {
                    batch: inner,
                    bind: TMap::default(),
                }),
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
        inner = batch_request_with_queries(outer_queries);
    }

    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(7), for_each_entry(FilterValue::Array(vec![]), inner));

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(result, Err(BatchError::NestingTooDeep { .. })),
        "expected NestingTooDeep error for a ForEach body nested past the \
         limit, got {:?}",
        result
    );
}

#[test]
fn rv_query_types_959ae4be_sibling_for_each_products_accumulate() {
    // Two literal ForEach siblings: 3 iterations * 10 body queries = 30 units
    // each. Each passes alone under max_queries(50); together they total 60.
    let limits = BatchLimits {
        max_queries: 50,
        ..BatchLimits::default()
    };
    let make_loop = || {
        let mut inner: TMap<OpSlot, QueryEntry> = new_map();
        for i in 0..10 {
            inner.insert(OpSlot(i as u64), read_entry("orders"));
        }
        for_each_entry(
            FilterValue::Array((0..3).map(FilterValue::Int).collect()),
            batch_request_with_queries(inner),
        )
    };

    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(8), make_loop());
    queries.insert(OpSlot(9), make_loop());

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(
            result,
            Err(BatchError::TooManyQueries { count: 60, max: 50 })
        ),
        "sibling ForEach products must accumulate: 30 + 30 = 60 > 50, got {:?}",
        result
    );
}

#[test]
fn rv_query_types_959ae4be_plain_siblings_count_one_unit_each() {
    // One literal ForEach (3 * 16 = 48 units) plus three plain reads (1 each) = 51 > 50.
    let limits = BatchLimits {
        max_queries: 50,
        ..BatchLimits::default()
    };
    let mut inner: TMap<OpSlot, QueryEntry> = new_map();
    for i in 0..16 {
        inner.insert(OpSlot(i as u64), read_entry("orders"));
    }
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(2),
        for_each_entry(
            FilterValue::Array((0..3).map(FilterValue::Int).collect()),
            batch_request_with_queries(inner),
        ),
    );
    for slot in [OpSlot(10), OpSlot(11), OpSlot(12)] {
        queries.insert(slot, read_entry("orders"));
    }

    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(
            result,
            Err(BatchError::TooManyQueries { count: 51, max: 50 })
        ),
        "plain siblings add one unit each: 48 + 3 = 51 > 50, got {:?}",
        result
    );
}
