//! B03 differential semantics. Red reasons are documented at each case.

use std::sync::Arc;

use bytes::Bytes;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::{ddl, filter as qf, select, Query};
use shamir_query_types::batch::{BatchOp, ResultEncoding};
use shamir_query_types::filter::Filter;
use shamir_query_types::read::{FieldId, OutputSlot, ReadQuery, SelectItem};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use shamir_index::backend::{FtsMode, IndexQuery, IndexResult};

use crate::TableManager;
use shamir_engine_query::query::filter::FilterContext;
use shamir_engine_query::query::read::QueryResult;

/// Builder scope over the fixture dictionary (body/title/amount/tag/embedding).
async fn rows_scope(table: &TableManager) -> std::rc::Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = ["body", "title", "amount", "tag", "embedding"]
        .iter()
        .map(|name| {
            (
                *name,
                FieldId::new(interner.get_ind(name).expect("fixture field interned").id())
                    .expect("nonzero id"),
            )
        })
        .collect();
    std::rc::Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

async fn fixture(indexed: bool, vector: bool, versioned: bool) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut table = TableManager::create("rows".into(), data, info)
        .await
        .unwrap();
    if versioned {
        let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        table = table.with_mvcc_store(Arc::new(MvccStore::new(
            history,
            Arc::new(RepoTxGate::fresh()),
        )));
    }
    for (title, amount, embedding) in [
        ("z", 30, [1.0, 0.0]),
        ("a", 10, [0.8, 0.2]),
        ("a", 20, [0.0, 1.0]),
    ] {
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        for (name, value) in [
            ("body", InnerValue::Str("hello world".into())),
            ("title", InnerValue::Str(title.into())),
            ("amount", InnerValue::Int(amount)),
            ("tag", InnerValue::Str("yes".into())),
            (
                "embedding",
                InnerValue::List(embedding.into_iter().map(InnerValue::F64).collect()),
            ),
        ] {
            row.insert(interner.touch_ind(name).unwrap().into_key(), value);
        }
        table.interner().persist().await.unwrap();
        table.insert(&InnerValue::Map(row)).await.unwrap();
    }
    if indexed {
        let builder = ddl::create_index("search", "rows");
        let builder = if vector {
            builder
                .field("embedding")
                .index_type("vector")
                .vector_dim(2)
                .vector_metric("cosine")
        } else {
            builder.field("body").index_type("fts")
        };
        let scope = rows_scope(&table).await;
        let BatchOp::CreateIndex(op) = builder.build(&*scope).unwrap() else {
            panic!("expected CREATE INDEX")
        };
        table.create_index_v2(&op).await.unwrap();
    }
    table
}

async fn read(table: &TableManager, query: Query, filter: Filter) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let mut q = query.build().expect("fixture query lowers through scope");
    q.r#where = Some(filter);
    table.read(&q, &ctx).await.unwrap()
}

/// The output slot declared by a single-item select list, resolved from the
/// built query's select items (never from a client-side label).
fn sole_output_slot(query: &ReadQuery) -> OutputSlot {
    match query.select.items.as_slice() {
        [SelectItem::CountAll { alias }] => *alias,
        [SelectItem::Aggregate { alias, .. }] => *alias,
        [SelectItem::Field { alias, .. }] => *alias,
        [SelectItem::AggregateFn { alias, .. }] => *alias,
        [SelectItem::Function { alias, .. }] => *alias,
        [SelectItem::Expression { alias, .. }] => *alias,
        other => panic!("expected a single output-slot select item, got {other:?}"),
    }
}

/// Execute the same fixture query under the numeric row contract
/// (`ResultEncoding::Id`), where projections and aggregate rows arrive as
/// slot-keyed `QueryRecord::Projection` rows, and return the sole select
/// item's output slot alongside the result.
async fn read_numeric(
    table: &TableManager,
    query: Query,
    filter: Filter,
) -> (QueryResult, OutputSlot) {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let mut q = query.build().expect("fixture query lowers through scope");
    q.r#where = Some(filter);
    let slot = sole_output_slot(&q);
    let result = table
        .read_with_encoding(&q, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    (result, slot)
}

/// Rc scope view of the fixture dictionary for `Query::with_scope`.
fn dict_rc(
    d: &LocalFieldDictionary,
) -> std::rc::Rc<dyn shamir_query_builder::write::field_dictionary::FieldResolver> {
    let scope: std::rc::Rc<dyn shamir_query_builder::write::field_dictionary::FieldResolver> =
        std::rc::Rc::new(d.clone());
    scope
}

fn values(result: &QueryResult) -> Vec<QueryValue> {
    result
        .records
        .iter()
        .map(|r| r.as_value().into_owned())
        .collect()
}

async fn differential(
    mk: impl Fn(&LocalFieldDictionary) -> (Query, Filter),
    vector: bool,
    ordered: bool,
) -> QueryResult {
    // Fixture dictionaries are deterministic (identical interning order), so
    // one lowered plan serves both tables.
    let indexed = fixture(true, vector, false).await;
    let unindexed = fixture(false, vector, false).await;
    let scope = rows_scope(&indexed).await;
    let (query, filter) = mk(&scope);
    let actual = read(&indexed, query.clone(), filter.clone()).await;
    let unindexed_scope = rows_scope(&unindexed).await;
    let (unindexed_query, unindexed_filter) = mk(&unindexed_scope);
    let unindexed_filter = oracle(&unindexed_scope, unindexed_filter, vector);
    let expected = read(&unindexed, unindexed_query, unindexed_filter).await;
    let mut a = values(&actual);
    let mut b = values(&expected);
    if !ordered {
        // Natural store traversal and ANN rank are not the same ordering contract.
        a.sort_by_key(|v| format!("{v:?}"));
        b.sort_by_key(|v| format!("{v:?}"));
    }
    assert_eq!(a, b);
    assert_eq!(actual.corrupt_records.len(), expected.corrupt_records.len());
    assert_eq!(actual.pagination, expected.pagination);
    actual
}

/// Numeric-row counterpart of [`differential`]: compares the indexed and
/// unindexed tables by their slot-keyed `QueryRecord` rows (structural
/// equality) and returns the surviving row's select output slot.
async fn differential_numeric(
    mk: impl Fn(&LocalFieldDictionary) -> (Query, Filter),
    vector: bool,
    ordered: bool,
) -> (QueryResult, OutputSlot) {
    let indexed = fixture(true, vector, false).await;
    let unindexed = fixture(false, vector, false).await;
    let scope = rows_scope(&indexed).await;
    let (query, filter) = mk(&scope);
    let (actual, slot) = read_numeric(&indexed, query.clone(), filter.clone()).await;
    let unindexed_scope = rows_scope(&unindexed).await;
    let (unindexed_query, unindexed_filter) = mk(&unindexed_scope);
    let unindexed_filter = oracle(&unindexed_scope, unindexed_filter, vector);
    let (expected, expected_slot) =
        read_numeric(&unindexed, unindexed_query, unindexed_filter).await;
    assert_eq!(
        slot, expected_slot,
        "the same select list must declare the same output slot on both tables"
    );
    let mut a = actual.records.clone();
    let mut b = expected.records.clone();
    if !ordered {
        a.sort_by_key(|r| format!("{r:?}"));
        b.sort_by_key(|r| format!("{r:?}"));
    }
    assert_eq!(a, b);
    assert_eq!(actual.corrupt_records.len(), expected.corrupt_records.len());
    assert_eq!(actual.pagination, expected.pagination);
    (actual, slot)
}

/// The filter of the unindexed table. A vector search without an index is
/// refused; its top-k holds every fixture row, as the tag does.
fn oracle(scope: &LocalFieldDictionary, filter: Filter, vector: bool) -> Filter {
    if vector {
        qf::eq(scope, "tag", "yes").unwrap()
    } else {
        filter
    }
}

fn fts(scope: &LocalFieldDictionary) -> Filter {
    qf::fts(scope, "body", "hello", "and").unwrap()
}

fn vector(scope: &LocalFieldDictionary, filtered: bool) -> Filter {
    // k covers every fixture row, so the oracle tests postprocessing only, not
    // ANN recall or equivalence for a strict top-k subset.
    let v = qf::vector_similarity(scope, "embedding", vec![1.0, 0.0], 3).unwrap();
    if filtered {
        qf::and([v, qf::eq(scope, "tag", "yes").unwrap()])
    } else {
        v
    }
}

#[tokio::test]
async fn fts_projection() {
    // Old shortcut returns entire records instead of SELECT title.
    let r = differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .select([select::field(d, "title").unwrap()]),
                fts(d),
            )
        },
        false,
        false,
    )
    .await;
    for value in values(&r) {
        let QueryValue::Map(map) = value else {
            panic!("expected map")
        };
        assert_eq!(map.len(), 1);
    }
}

#[tokio::test]
async fn fts_count_and_sum() {
    // Old shortcut returns three raw rows, never reducing COUNT or SUM.
    for (alias, expected) in [("count", 3), ("sum", 60)] {
        let (r, slot) = differential_numeric(
            |d| {
                let item = if alias == "count" {
                    select::count_all(0)
                } else {
                    select::sum(d, "amount", 0).unwrap()
                };
                (
                    Query::from("rows").with_scope(dict_rc(d)).select([item]),
                    fts(d),
                )
            },
            false,
            true,
        )
        .await;
        assert_eq!(r.records.len(), 1);
        match &r.records[0] {
            shamir_engine_query::query::read::QueryRecord::Projection(map, _) => {
                assert_eq!(
                    map.get(&slot),
                    Some(&shamir_query_types::write::DVal::Int(expected)),
                    "{alias} aggregate must be at output slot {slot:?}"
                );
            }
            other => panic!("expected slot-keyed projection, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn fts_distinct() {
    // Old shortcut neither projects nor removes duplicate titles.
    let r = differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .select([select::field(d, "title").unwrap()])
                    .distinct(),
                fts(d),
            )
        },
        false,
        false,
    )
    .await;
    assert_eq!(r.records.len(), 2);
}

#[tokio::test]
async fn fts_order_limit_offset() {
    // Pick a sort whose requested page MUST disagree with candidate RID order,
    // even when all FTS scores tie. Use the same indexed fixture for the probe.
    let indexed = fixture(true, false, false).await;
    let unindexed = fixture(false, false, false).await;
    let scope = rows_scope(&indexed).await;
    let full = read(
        &indexed,
        Query::from("rows").with_scope(dict_rc(&scope)),
        fts(&scope),
    )
    .await;
    let full_values = values(&full);
    let QueryValue::Map(last) = &full_values[2] else {
        panic!("expected map")
    };
    let (query, amount) = if last["amount"] == QueryValue::Int(30) {
        (
            Query::from("rows")
                .with_scope(dict_rc(&scope))
                .order_by_desc("amount"),
            10,
        )
    } else {
        (
            Query::from("rows")
                .with_scope(dict_rc(&scope))
                .order_by_asc("amount"),
            30,
        )
    };
    let query = query.offset(2).limit(1);
    let actual = read(&indexed, query.clone(), fts(&scope)).await;
    let expected = read(&unindexed, query, fts(&scope)).await;
    assert_eq!(values(&actual), values(&expected));
    assert_eq!(actual.pagination, expected.pagination);
    let rows = values(&actual);
    assert_eq!(rows.len(), 1);
    let QueryValue::Map(row) = &rows[0] else {
        panic!("expected map")
    };
    assert_eq!(row["amount"], QueryValue::Int(amount));
}

#[tokio::test]
async fn fts_plain_limit_metadata() {
    let indexed = fixture(true, false, false).await;
    let unindexed = fixture(false, false, false).await;
    let scope = rows_scope(&indexed).await;
    let query = Query::from("rows").with_scope(dict_rc(&scope)).limit(1);
    let actual = read(&indexed, query.clone(), fts(&scope)).await;
    let expected = read(&unindexed, query, fts(&scope)).await;
    // Unordered LIMIT need not select the same row; metadata must agree.
    assert_eq!(actual.records.len(), 1);
    assert_eq!(actual.records.len(), expected.records.len());
    assert_eq!(actual.pagination, expected.pagination);
    let page = actual.pagination.unwrap();
    assert!(page.has_next);
    assert_eq!(page.total_count, None);
}

#[tokio::test]
async fn empty_fts_count() {
    // Old shortcut returns no rows instead of the aggregate identity count=0.
    let r = differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .select([select::count_all(0)]),
                qf::fts(d, "body", "absent", "and").unwrap(),
            )
        },
        false,
        true,
    )
    .await;
    let v = values(&r);
    assert_eq!(v.len(), 1);
    match &r.records[0] {
        shamir_engine_query::query::read::QueryRecord::Projection(map, _) => {
            assert_eq!(
                map[&shamir_query_types::read::OutputSlot(0)],
                shamir_query_types::write::DVal::Int(0)
            );
        }
        // Local in-process contract: label-keyed `Direct` aggregate row.
        shamir_engine_query::query::read::QueryRecord::Direct(
            shamir_types::types::value::QueryValue::Map(map),
        ) => {
            assert_eq!(
                map.get("count"),
                Some(&shamir_types::types::value::QueryValue::Int(0)),
                "count must equal 0"
            );
        }
        other => panic!("expected projection, got {other:?}"),
    }
}

#[tokio::test]
async fn corrupt_fts_candidate() {
    // Corruption accounting is an existing invariant; SELECT projection makes
    // this combined differential regression red on the old shortcut.
    let indexed = fixture(true, false, false).await;
    let unindexed = fixture(false, false, false).await;
    for table in [&indexed, &unindexed] {
        let scope = rows_scope(table).await;
        let all = read(
            table,
            Query::from("rows").with_scope(dict_rc(&scope)),
            fts(&scope),
        )
        .await;
        assert_eq!(all.records.len(), 3);
        let mut stream = Box::pin(table.list_stream(16));
        let batch = futures::StreamExt::next(&mut stream)
            .await
            .unwrap()
            .unwrap();
        let id: RecordId = batch
            .into_iter()
            .find_map(|(id, cow)| {
                let row = cow.into_inner().unwrap();
                // Choose the same logical row, independent of RID order.
                match row {
                    InnerValue::Map(map)
                        if map.values().any(|v| matches!(v, InnerValue::Int(10))) =>
                    {
                        Some(id)
                    }
                    _ => None,
                }
            })
            .unwrap();
        table
            .data_store()
            .set(
                RecordKey::from_slice(id.as_bytes()),
                Bytes::from_static(b"\xc4"),
            )
            .await
            .unwrap();
        let r = read(
            table,
            Query::from("rows")
                .with_scope(dict_rc(&scope))
                .select([select::field(scope.as_ref(), "title").unwrap()]),
            fts(&scope),
        )
        .await;
        assert_eq!(r.corrupt_records.len(), 1);
        assert_eq!(r.corrupt_records[0].id, id);
        assert_eq!(r.records.len(), 2);
        for v in values(&r) {
            let QueryValue::Map(map) = v else {
                panic!("expected map")
            };
            assert_eq!(map.len(), 1);
        }
    }
}

#[tokio::test]
async fn rv_index_dc5c642e_fts_page_keeps_valid_rows_after_high_rank_candidates_drop() {
    let table = fixture(true, false, false).await;
    let interner = table.interner().get().await.unwrap();
    let field_path = interner.touch_ind("body").unwrap().into_key().id();
    let lease = table
        .index2_registry()
        .lease_by_field_and_kind(&[field_path], "fts")
        .await
        .unwrap()
        .unwrap();
    let query_tokens = lease.backend.tokenize_query("hello").unwrap();
    let ranked = match lease
        .backend
        .lookup(IndexQuery::Fts {
            tokens: query_tokens,
            mode: FtsMode::AndAll,
            limit: None,
        })
        .await
        .unwrap()
    {
        IndexResult::Ranked(rows) => rows,
        _ => panic!("expected ranked FTS candidates"),
    };
    assert!(
        ranked.len() > 2,
        "fixture must have candidates beyond the page"
    );
    let dropped_id = ranked[0].0;
    table
        .data_store()
        .set(
            RecordKey::from_slice(dropped_id.as_bytes()),
            Bytes::from_static(b"\xc4"),
        )
        .await
        .unwrap();

    let scope = rows_scope(&table).await;
    let result = read(
        &table,
        Query::from("rows").with_scope(dict_rc(&scope)).limit(2),
        fts(&scope),
    )
    .await;
    assert_eq!(result.records.len(), 2);
    assert_eq!(result.corrupt_records.len(), 1);
    assert_eq!(result.corrupt_records[0].id, dropped_id);
}

#[tokio::test]
async fn corrupt_fts_candidate_pagination() {
    // Exercise both a corrupt row inside the old slice and one outside it.
    for position in [0, 2] {
        let indexed = fixture(true, false, false).await;
        let unindexed = fixture(false, false, false).await;
        let scope = rows_scope(&indexed).await;
        let full = read(
            &indexed,
            Query::from("rows").with_scope(dict_rc(&scope)),
            fts(&scope),
        )
        .await;
        let full_values = values(&full);
        let QueryValue::Map(row) = &full_values[position] else {
            panic!("expected map")
        };
        let amount = match &row["amount"] {
            QueryValue::Int(amount) => *amount,
            _ => panic!("expected amount"),
        };
        for table in [&indexed, &unindexed] {
            let mut stream = Box::pin(table.list_stream(16));
            let batch = futures::StreamExt::next(&mut stream)
                .await
                .unwrap()
                .unwrap();
            let id = batch
                .into_iter()
                .find_map(|(id, cow)| match cow.into_inner().unwrap() {
                    InnerValue::Map(map)
                        if map
                            .values()
                            .any(|v| matches!(v, InnerValue::Int(n) if *n == amount)) =>
                    {
                        Some(id)
                    }
                    _ => None,
                })
                .unwrap();
            table
                .data_store()
                .set(
                    RecordKey::from_slice(id.as_bytes()),
                    Bytes::from_static(b"\xc4"),
                )
                .await
                .unwrap();
        }
        // count_total forces the unindexed oracle to scan all rows,
        // including corruption outside the page (streaming may stop early).
        for skip in [0, 1] {
            let query = Query::from("rows")
                .with_scope(dict_rc(&scope))
                .offset(skip)
                .limit(1)
                .count_total(true);
            let actual = read(&indexed, query.clone(), fts(&scope)).await;
            let expected = read(&unindexed, query, fts(&scope)).await;
            assert_eq!(actual.records.len(), 1);
            assert_eq!(actual.records.len(), expected.records.len());
            assert_eq!(actual.pagination, expected.pagination);
            assert_eq!(actual.corrupt_records.len(), 1);
            assert_eq!(expected.corrupt_records.len(), 1);
            let page = actual.pagination.unwrap();
            assert_eq!(page.total_count, Some(2));
            assert_eq!(page.has_next, skip == 0);
        }
    }
}

#[tokio::test]
async fn vector_explicit_order() {
    // Old shortcut preserves ANN rank even when explicit ORDER BY disagrees.
    differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .order_by_asc("amount")
                    .limit(2),
                vector(d, false),
            )
        },
        true,
        true,
    )
    .await;
}

#[tokio::test]
async fn filtered_vector_count_distinct_and_page() {
    // Old filtered-vector builder projects COUNT without aggregation, leaves
    // duplicate titles, and reports pagination metadata without slicing rows.
    differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .select([select::count_all(0)]),
                vector(d, true),
            )
        },
        true,
        true,
    )
    .await;
    differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .select([select::field(d, "title").unwrap()])
                    .distinct(),
                vector(d, true),
            )
        },
        true,
        false,
    )
    .await;
    differential(
        |d| {
            (
                Query::from("rows")
                    .with_scope(dict_rc(d))
                    .order_by_asc("amount")
                    .offset(1)
                    .limit(1),
                vector(d, true),
            )
        },
        true,
        true,
    )
    .await;
}

#[tokio::test]
async fn filtered_vector_offset_only_and_versions() {
    // Old filtered-vector path ignores OFFSET and always returns versions=None.
    let table = fixture(true, true, true).await;
    let scope = rows_scope(&table).await;
    let full = read(
        &table,
        Query::from("rows")
            .with_scope(dict_rc(&scope))
            .with_version(),
        vector(&scope, true),
    )
    .await;
    let page = read(
        &table,
        Query::from("rows")
            .with_scope(dict_rc(&scope))
            .offset(1)
            .with_version(),
        vector(&scope, true),
    )
    .await;
    assert_eq!(values(&page), values(&full)[1..]);
    assert_eq!(
        page.versions.as_ref().unwrap(),
        &full.versions.as_ref().unwrap()[1..]
    );
    assert_eq!(page.records.len(), 2);
}

#[tokio::test]
async fn vector_lease_error_is_typed() {
    // Old planner swallows drain errors, then True vector predicates scan all rows.
    for filtered in [false, true] {
        let table = fixture(true, true, false).await;
        let registry = table.index2_registry();
        let drain = registry.reader_gate().begin_drop();
        let interner = table.interner().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let scope = rows_scope(&table).await;
        let query = Query::from("rows")
            .with_scope(dict_rc(&scope))
            .build()
            .unwrap();
        let result = table
            .read(&query.filter(vector(&scope, filtered)), &ctx)
            .await;
        drop(drain);
        assert!(
            matches!(&result, Err(DbError::IndexDrainInProgress(_))),
            "unexpected: {result:?}",
        );
    }
}
