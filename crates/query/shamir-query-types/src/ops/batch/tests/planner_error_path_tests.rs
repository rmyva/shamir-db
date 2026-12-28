//! Owner-local oracles: planner error paths (`UnknownAlias`,
//! `CircularDependency`) and `collect_required_access` over nested batches.

use crate::batch::planner::BatchPlanner;
use crate::batch::{
    collect_required_access, BatchError, BatchLimits, BatchOp, BatchRequest, QueryEntry, SubBatchOp,
};
use crate::read::{OpSlot, Pagination, ReadQuery, Select, Temporal};
use crate::TableRef;
use shamir_collections::{new_map, TMap};
use shamir_types::access::Action;

fn read_entry(table: &str) -> QueryEntry {
    let q = ReadQuery {
        from: TableRef::new(table),
        r#where: None,
        select: Select::all(),
        order_by: None,
        pagination: Pagination::default(),
        group_by: None,
        count_total: false,
        temporal: Temporal::default(),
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

fn batch_request(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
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

fn sub_batch_entry(queries: TMap<OpSlot, QueryEntry>) -> QueryEntry {
    QueryEntry {
        op: BatchOp::Batch(SubBatchOp {
            batch: batch_request(queries),
            bind: TMap::default(),
        }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

#[test]
fn rv_query_types_b53ec5ce_unknown_alias_in_after_is_rejected() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    let mut a = read_entry("t");
    a.after = vec![OpSlot(9)];
    queries.insert(OpSlot(1), a);

    let err = BatchPlanner::plan(&queries, &BatchLimits::default())
        .expect_err("`after` naming a non-existent alias must be rejected");
    assert!(
        matches!(
            &err,
            BatchError::UnknownAlias { alias, referenced_by }
            if alias == &OpSlot(9) && referenced_by == &OpSlot(1)
        ),
        "expected UnknownAlias{{missing, a}}, got {:?}",
        err
    );
}

#[test]
fn rv_query_types_b53ec5ce_two_alias_cycle_is_circular_dependency() {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    let mut a = read_entry("t");
    a.after = vec![OpSlot(2)];
    let mut b = read_entry("t");
    b.after = vec![OpSlot(1)];
    queries.insert(OpSlot(1), a);
    queries.insert(OpSlot(2), b);

    let err = BatchPlanner::plan(&queries, &BatchLimits::default())
        .expect_err("a -> b -> a cycle must be rejected");
    assert!(
        matches!(&err, BatchError::CircularDependency { cycle } if cycle.iter().any(|a| a == &OpSlot(1)) && cycle.iter().any(|a| a == &OpSlot(2))),
        "expected CircularDependency, got {:?}",
        err
    );
}

#[test]
fn rv_query_types_b53ec5ce_collect_required_access_walks_nested_batches() {
    // outer -> Batch{ inner_batch -> Batch{ deep_read } }, plus a top-level read.
    let mut deepest: TMap<OpSlot, QueryEntry> = new_map();
    deepest.insert(OpSlot(3), read_entry("secret"));
    let mut middle: TMap<OpSlot, QueryEntry> = new_map();
    middle.insert(OpSlot(2), sub_batch_entry(deepest));
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(OpSlot(1), sub_batch_entry(middle));
    queries.insert(OpSlot(4), read_entry("visible"));

    let required = collect_required_access(&queries, "db");
    let actions: Vec<Action> = required.iter().map(|(a, _)| *a).collect();
    assert_eq!(
        actions,
        vec![Action::Read, Action::Read],
        "both the top-level read and the read nested two Batch levels deep \
         must be collected; a flat walk would yield only one"
    );
}
