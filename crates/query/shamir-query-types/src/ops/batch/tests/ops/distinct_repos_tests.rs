//! Tests for [`distinct_repos`]'s recursive walk into `Batch`/`ForEach`
//! bodies (#660).

use shamir_collections::TMap;

use crate::batch::{
    distinct_repos, BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry, SubBatchOp,
};
use crate::filter::FilterValue;
use crate::read::OpSlot;
use crate::read::ReadQuery;
use crate::write::InsertOp;
use crate::TableRef;

fn empty_batch() -> BatchRequest {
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

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn insert_into(repo: &str, table: &str) -> BatchOp {
    BatchOp::Insert(InsertOp {
        insert_into: TableRef::with_repo(repo, table),
        records_idmsgpack: Vec::new(),
        select: None,

        on_conflict: None,
    })
}

fn for_each(body: TMap<OpSlot, QueryEntry>) -> BatchOp {
    let mut inner = empty_batch();
    inner.queries = body;
    BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: crate::read::BindingSlot(0),
        batch: inner,
    })
}

fn sub_batch(body: TMap<OpSlot, QueryEntry>) -> BatchOp {
    let mut inner = empty_batch();
    inner.queries = body;
    BatchOp::Batch(SubBatchOp {
        batch: inner,
        bind: TMap::default(),
    })
}

#[test]
fn bare_for_each_body_repo_is_collected() {
    // #660 regression: a batch whose ONLY entry is a ForEach must expose
    // the body's repo (previously returned an empty set).
    let mut body = TMap::default();
    body.insert(OpSlot(1), entry(insert_into("main", "orders")));

    let mut queries = TMap::default();
    queries.insert(OpSlot(1), entry(for_each(body)));

    let repos = distinct_repos(&queries);
    assert_eq!(repos.len(), 1);
    assert!(repos.contains("main"));
}

#[test]
fn bare_sub_batch_body_repo_is_collected() {
    let mut body = TMap::default();
    body.insert(OpSlot(1), entry(insert_into("main", "orders")));

    let mut queries = TMap::default();
    queries.insert(OpSlot(1), entry(sub_batch(body)));

    let repos = distinct_repos(&queries);
    assert_eq!(repos.len(), 1);
    assert!(repos.contains("main"));
}

#[test]
fn nested_body_in_different_repo_yields_both_repos() {
    // Cross-repo guard visibility: a nested body writing to a DIFFERENT
    // repo than the top-level op must surface both repos.
    let mut body = TMap::default();
    body.insert(OpSlot(1), entry(insert_into("hot", "sessions")));

    let mut queries = TMap::default();
    queries.insert(
        OpSlot(2),
        entry(BatchOp::Read(ReadQuery::with_repo("main", "orders"))),
    );
    queries.insert(OpSlot(1), entry(for_each(body)));

    let repos = distinct_repos(&queries);
    assert_eq!(repos.len(), 2);
    assert!(repos.contains("main"));
    assert!(repos.contains("hot"));
}

#[test]
fn deep_nesting_collects_all_levels() {
    // ForEach → Batch → ForEach: repos from every level are collected.
    let mut innermost = TMap::default();
    innermost.insert(OpSlot(1), entry(insert_into("cold", "archive")));

    let mut mid = TMap::default();
    mid.insert(OpSlot(1), entry(insert_into("hot", "sessions")));
    mid.insert(OpSlot(2), entry(for_each(innermost)));

    let mut outer_body = TMap::default();
    outer_body.insert(OpSlot(1), entry(insert_into("main", "orders")));
    outer_body.insert(OpSlot(2), entry(sub_batch(mid)));

    let mut queries = TMap::default();
    queries.insert(OpSlot(1), entry(for_each(outer_body)));

    let repos = distinct_repos(&queries);
    assert_eq!(repos.len(), 3);
    assert!(repos.contains("main"));
    assert!(repos.contains("hot"));
    assert!(repos.contains("cold"));
}
