use shamir_collections::{new_map, TMap};

use crate::batch::planner::BatchPlanner;
use crate::batch::{
    BatchError, BatchLimits, BatchOp, BatchRequest, BatchTreeVisitor, ForEachOp, LimitKind,
    QueryEntry, SubBatchOp,
};
use crate::filter::FilterValue;
use crate::read::{NavStep, OpSlot, ReadQuery};

fn singleton(slot: OpSlot, entry: QueryEntry) -> TMap<OpSlot, QueryEntry> {
    let mut queries = new_map();
    queries.insert(slot, entry);
    queries
}

fn read() -> QueryEntry {
    QueryEntry::from(ReadQuery::new("items"))
}

fn request(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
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
        .with_interner_epochs(new_map())
        .with_scopes(Vec::new())
}

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn loop_over(over: FilterValue, body: TMap<OpSlot, QueryEntry>) -> QueryEntry {
    entry(BatchOp::ForEach(ForEachOp {
        over,
        bind_row: crate::read::BindingSlot(0),
        batch: request(body),
    }))
}

fn literal_loop(len: usize, body: TMap<OpSlot, QueryEntry>) -> QueryEntry {
    loop_over(FilterValue::Array(vec![FilterValue::Int(0); len]), body)
}

fn nested_loops(
    depth: usize,
    len: usize,
    mut body: TMap<OpSlot, QueryEntry>,
) -> TMap<OpSlot, QueryEntry> {
    for _ in 0..depth {
        body = singleton(OpSlot(2), literal_loop(len, body));
    }
    body
}

fn assert_limit(
    queries: &TMap<OpSlot, QueryEntry>,
    limits: &BatchLimits,
    kind: LimitKind,
    actual: u64,
    max: u64,
) {
    let error = BatchPlanner::plan(queries, limits).expect_err("whole-tree gate must reject");
    match error {
        BatchError::LimitExceeded {
            kind: got,
            actual: count,
            max: cap,
        } => {
            assert_eq!((got, count, cap), (kind, actual, max));
        }
        other => panic!("expected structured limit error, got {other:?}"),
    }
}

#[test]
fn literal_ten_by_ten_reports_full_work_and_boundary_stages() {
    let queries = nested_loops(2, 10, singleton(OpSlot(1), read()));
    let mut limits = BatchLimits {
        max_total_work: 50,
        ..BatchLimits::default()
    };
    assert_limit(&queries, &limits, LimitKind::Work, 111, 50);
    limits.max_total_work = 111;
    limits.max_total_queries = 3;
    let plan = BatchPlanner::plan(&queries, &limits).expect("inclusive boundaries pass");
    assert_eq!(plan.stages, vec![vec![OpSlot(2)]]);
    assert_eq!(plan.aliases, vec![OpSlot(2)]);
    assert!(plan.dependencies[&OpSlot(2)].is_empty());
}

#[test]
fn nested_batches_count_all_entries_before_work_and_pass_at_boundary() {
    let body = singleton(
        OpSlot(3),
        entry(BatchOp::Batch(SubBatchOp {
            batch: request(singleton(OpSlot(1), read())),
            bind: new_map(),
        })),
    );
    let mut queries = singleton(
        OpSlot(4),
        entry(BatchOp::Batch(SubBatchOp {
            batch: request(body),
            bind: new_map(),
        })),
    );
    queries.insert(OpSlot(5), read());
    let mut limits = BatchLimits {
        max_queries: 2,
        max_total_queries: 2,
        max_total_work: 0,
        ..BatchLimits::default()
    };
    assert_limit(&queries, &limits, LimitKind::TotalQueries, 4, 2);
    limits.max_total_queries = 4;
    limits.max_total_work = 4;
    let plan = BatchPlanner::plan(&queries, &limits).expect("exact budgets pass");
    assert_eq!(plan.stages, vec![vec![OpSlot(4), OpSlot(5)]]);
    assert_eq!(plan.aliases, vec![OpSlot(4), OpSlot(5)]);
}

#[test]
fn dynamic_over_factor_one_preserves_literal_enclosing_multiplier() {
    let dynamic = loop_over(
        FilterValue::query_ref_with_path(
            OpSlot(6),
            vec![
                NavStep::All,
                NavStep::Field(crate::read::FieldId::new(1).unwrap()),
            ],
        ),
        singleton(OpSlot(1), read()),
    );
    let mut body = singleton(OpSlot(6), read());
    body.insert(OpSlot(7), dynamic);
    let queries = singleton(OpSlot(2), literal_loop(10, body));
    let mut limits = BatchLimits {
        max_total_work: 30,
        ..BatchLimits::default()
    };
    assert_limit(&queries, &limits, LimitKind::Work, 31, 30);
    limits.max_total_work = 31;
    let plan = BatchPlanner::plan(&queries, &limits).expect("dynamic factor is one");
    assert_eq!(plan.stages, vec![vec![OpSlot(2)]]);
}

#[test]
fn nested_product_and_work_sum_saturate_with_small_lists() {
    let queries = nested_loops(16, 16, singleton(OpSlot(1), read()));
    let mut limits = BatchLimits {
        max_nesting_depth: 16,
        max_total_work: u64::MAX - 1,
        ..BatchLimits::default()
    };
    assert_limit(&queries, &limits, LimitKind::Work, u64::MAX, u64::MAX - 1);
    limits.max_total_work = u64::MAX;
    let plan = BatchPlanner::plan(&queries, &limits).expect("saturated boundary passes");
    assert_eq!(plan.stages, vec![vec![OpSlot(2)]]);
}

#[test]
fn work_addition_saturates_even_when_each_product_fits() {
    let mut queries = nested_loops(63, 2, singleton(OpSlot(1), read()));
    queries.insert(OpSlot(5), read());
    let limits = BatchLimits {
        max_nesting_depth: 63,
        max_total_work: u64::MAX - 1,
        ..BatchLimits::default()
    };
    assert_limit(&queries, &limits, LimitKind::Work, u64::MAX, u64::MAX - 1);
}

#[test]
fn zero_after_saturation_and_siblings_restore_their_own_multiplier() {
    let mut body = singleton(OpSlot(8), literal_loop(0, singleton(OpSlot(9), read())));
    body.insert(OpSlot(10), read());
    let mut queries = nested_loops(16, 16, body);
    queries.insert(OpSlot(11), read());
    let visits: Vec<_> = BatchTreeVisitor::new(&queries)
        .map(|visit| (visit.op.0, visit.multiplier))
        .collect();
    assert_eq!(
        &visits[16..],
        &[
            (OpSlot(8).0, u64::MAX),
            (OpSlot(9).0, 0),
            (OpSlot(10).0, u64::MAX),
            (OpSlot(11).0, 1),
        ]
    );
}

#[test]
fn legacy_checks_keep_variants_and_precedence_over_new_gates() {
    let queries = nested_loops(2, 10, singleton(OpSlot(1), read()));
    let mut limits = BatchLimits {
        max_queries: 0,
        max_nesting_depth: 0,
        max_total_queries: 0,
        max_total_work: 0,
        ..BatchLimits::default()
    };
    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(result, Err(BatchError::TooManyQueries { count: 1, max: 0 })),
        "root count must win: {result:?}"
    );
    limits.max_queries = 1;
    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(result, Err(BatchError::NestingTooDeep { depth: 2, max: 0 })),
        "nesting must win over virtual/new gates: {result:?}"
    );
    limits.max_nesting_depth = 2;
    let result = BatchPlanner::plan(&queries, &limits);
    assert!(
        matches!(
            result,
            Err(BatchError::TooManyQueries { count: 10, max: 1 })
        ),
        "virtual units must win over new gates: {result:?}"
    );
}
