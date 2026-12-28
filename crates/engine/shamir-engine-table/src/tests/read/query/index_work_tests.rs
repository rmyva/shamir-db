//! A read through an index does work that follows its answer, not the table:
//! the rows fetched stay the same at 100 and at 10 000 rows.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::read_budget::ReadByteMeter;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{At, Pagination, QueryRecord, QueryResult, ReadQuery, Temporal};
use shamir_query_types::read::{FieldId, OrderBy, OutputSlot, Select, SelectItem};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use tokio::sync::Barrier;

use crate::read::execution::eq_index::LOOKUPS;
use crate::support::test_seams::read_lock_pause::{ReadLockPause, READ_LOCK_PAUSE};
use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::validator_bound::validator_db::{self_full_scans, ValidatorDb};
use crate::TableManager;

const SIZES: [i64; 2] = [100, 10_000];

#[derive(Default)]
struct Fetched(AtomicU64);

impl ReadByteMeter for Fetched {
    fn charge(&self, _bytes: u64) -> Result<(), DbError> {
        Ok(())
    }
    fn charge_record(&self, _record: &QueryRecord) -> Result<(), DbError> {
        Ok(())
    }
    fn credit_survivors(&self, _records: &[QueryRecord]) {}
    fn viewed(&self, rows: u64) {
        self.0.fetch_add(rows, Ordering::Relaxed);
    }
}

enum Index {
    Hash,
    Unique,
    Sorted,
}

/// Rows `{k: i, group: "a"}` for `i` in `0..n`, with `k` indexed as asked and
/// `group` by a regular index.
async fn table(n: i64, index: Index) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let group = interner.touch_ind("group").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    for i in 0..n {
        let mut row = new_map();
        row.insert(k.clone(), InnerValue::Int(i));
        row.insert(group.clone(), InnerValue::Str("a".into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    match index {
        Index::Hash => tbl.create_index("by_k", &["k"]).await.unwrap(),
        Index::Unique => tbl.create_unique_index("by_k", &["k"]).await.unwrap(),
        Index::Sorted => tbl.create_sorted_index("by_k", &["k"]).await.unwrap(),
    }
    tbl.create_index("by_group", &["group"]).await.unwrap();
    tbl
}

/// The answer and the number of rows fetched for it.
async fn read(tbl: &TableManager, query: &ReadQuery) -> (QueryResult, u64) {
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let fetched = Fetched::default();
    let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&fetched));
    let result = tbl.read(query, &ctx).await.unwrap();
    (result, fetched.0.load(Ordering::Relaxed))
}

async fn on(tbl: &TableManager, filter: impl FnOnce(&Field<'_>) -> Filter) -> ReadQuery {
    let interner = tbl.interner().get().await.unwrap();
    ReadQuery::new("t").filter(filter(&|name| field_target(interner, name)))
}

type Field<'a> = dyn Fn(&str) -> shamir_query_types::read::FieldTarget + 'a;

#[tokio::test]
async fn eq_and_in_use_a_unique_or_a_sorted_index() {
    for n in SIZES {
        for index in [Index::Unique, Index::Sorted] {
            let tbl = table(n, index).await;
            let eq = on(&tbl, |f| Filter::Eq {
                field: f("k"),
                value: FilterValue::Int(7),
            })
            .await;
            let (result, fetched) = read(&tbl, &eq).await;
            assert_eq!((result.records.len(), fetched), (1, 1), "eq, {n} rows");
            assert!(result.stats.unwrap().index_used.is_some());

            let either = on(&tbl, |f| Filter::In {
                field: f("k"),
                values: vec![FilterValue::Int(7), FilterValue::Float(9.0)],
            })
            .await;
            let (result, fetched) = read(&tbl, &either).await;
            assert_eq!((result.records.len(), fetched), (2, 2), "in, {n} rows");
        }
    }
}

#[tokio::test]
async fn both_bounds_of_a_range_narrow_the_index_walk() {
    for n in SIZES {
        let tbl = table(n, Index::Sorted).await;
        let window = on(&tbl, |f| Filter::And {
            filters: vec![
                Filter::Gte {
                    field: f("k"),
                    value: FilterValue::Int(10),
                },
                Filter::Lt {
                    field: f("k"),
                    value: FilterValue::Int(20),
                },
            ],
        })
        .await;
        let (result, fetched) = read(&tbl, &window).await;
        assert_eq!(result.records.len(), 10, "{n} rows");
        // The strict bound is rechecked on its own edge row.
        assert_eq!(fetched, 11, "{n} rows");
    }
}

#[tokio::test]
async fn a_limit_stops_the_fetching() {
    for n in SIZES {
        let tbl = table(n, Index::Hash).await;
        let mut page = on(&tbl, |f| Filter::Eq {
            field: f("group"),
            value: FilterValue::String("a".into()),
        })
        .await;
        page.pagination = Pagination::LimitOffset {
            limit: Some(20),
            offset: 0,
        };
        let (result, fetched) = read(&tbl, &page).await;
        assert_eq!(result.records.len(), 20, "{n} rows");
        // The page, one row for `has_next`, rounded up to the smallest chunk.
        assert!(fetched <= 32, "{n} rows: fetched {fetched}");
        assert!(result.pagination.unwrap().has_next);
    }
}

#[tokio::test]
async fn the_unique_rule_probe_reads_no_rows_when_an_index_answers() {
    for n in SIZES {
        for index in [Index::Hash, Index::Unique] {
            let tbl = table(n, index).await;
            let interner = tbl.interner().get().await.unwrap();
            let k = interner.touch_ind("k").unwrap().into_key();
            let field = FieldId::new(k.id()).unwrap();
            let tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
            let db = ValidatorDb::new(&tx, &tbl, None);
            let before = self_full_scans();
            let free = QueryValue::Int(n + 1);
            assert!(!db.exists_in_self(field, &free, None).await.unwrap());
            let taken = QueryValue::Int(7);
            assert!(db.exists_in_self(field, &taken, None).await.unwrap());
            assert_eq!(self_full_scans(), before, "{n} rows");
        }
    }
}

/// As [`table`] with a sorted index, plus `name` (`k` in five digits) with a
/// sorted index of its own, over an MVCC store.
async fn mvcc_table(n: i64) -> (TableManager, Arc<RepoTxGate>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let tbl = TableManager::create("t".into(), data, info)
        .await
        .unwrap()
        .with_mvcc_store(Arc::new(MvccStore::new(history, Arc::clone(&gate))))
        .with_changefeed(Arc::clone(&gate));
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let name = interner.touch_ind("name").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    for i in 0..n {
        let mut row = new_map();
        row.insert(k.clone(), InnerValue::Int(i));
        row.insert(name.clone(), InnerValue::Str(format!("{i:05}")));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl.create_sorted_index("by_k", &["k"]).await.unwrap();
    tbl.create_sorted_index("by_name", &["name"]).await.unwrap();
    (tbl, gate)
}

// Both shapes scanned the whole table before.
#[tokio::test]
async fn an_or_and_a_like_prefix_walk_the_indexes() {
    for n in SIZES {
        let (tbl, _) = mvcc_table(n).await;
        let either = on(&tbl, |f| Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: f("k"),
                    value: FilterValue::Int(50),
                },
                Filter::Lt {
                    field: f("k"),
                    value: FilterValue::Int(3),
                },
            ],
        })
        .await;
        let (result, fetched) = read(&tbl, &either).await;
        // The strict bound is rechecked on its own edge row.
        assert_eq!((result.records.len(), fetched), (4, 5), "or, {n} rows");

        let prefix = on(&tbl, |f| Filter::Like {
            field: f("name"),
            pattern: "0007%".into(),
        })
        .await;
        let (result, fetched) = read(&tbl, &prefix).await;
        assert_eq!((result.records.len(), fetched), (10, 10), "like, {n} rows");
    }
}

// A page without a condition locked every row of the table before.
#[tokio::test]
async fn a_pessimistic_page_locks_the_rows_of_the_page() {
    for n in SIZES {
        let (tbl, _) = mvcc_table(n).await;
        let interner = tbl.interner().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let mut page = ReadQuery::new("t");
        page.pagination = Pagination::LimitOffset {
            limit: Some(1),
            offset: 0,
        };
        let tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Pessimistic);
        let result = tbl.read_tx(&page, &ctx, Some(&tx)).await.unwrap();
        assert_eq!(result.records.len(), 1, "{n} rows");
        // The page and the row that tells there is a next one.
        #[expect(clippy::disallowed_methods)] // O(N) ack: a test counts the locks
        let locked = tx.locked_keys.len();
        assert_eq!(locked, 2, "{n} rows");
    }
}

// Red without the check after the lock: the row changed while the read waited
// for it would count towards the page, and the row that fills it stays unlocked.
#[tokio::test]
async fn a_row_changed_before_its_lock_does_not_count_towards_the_page() {
    let (tbl, _) = mvcc_table(10).await;
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let name = interner.touch_ind("name").unwrap().into_key();
    let mut page = on(&tbl, |f| Filter::Gte {
        field: f("k"),
        value: FilterValue::Int(0),
    })
    .await;
    page.pagination = Pagination::LimitOffset {
        limit: Some(1),
        offset: 0,
    };
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Pessimistic);
    let pause = Arc::new(ReadLockPause {
        barrier: Barrier::new(2),
        row: OnceLock::new(),
    });

    let writer = async {
        pause.barrier.wait().await;
        let id = *pause.row.get().unwrap();
        let mut row = new_map();
        row.insert(k.clone(), InnerValue::Int(-1));
        row.insert(name.clone(), InnerValue::Str("moved".into()));
        tbl.set(id, &InnerValue::Map(row)).await.unwrap();
        pause.barrier.wait().await;
    };
    let (result, ()) = tokio::join!(
        READ_LOCK_PAUSE.scope(Arc::clone(&pause), tbl.read_tx(&page, &ctx, Some(&tx))),
        writer
    );

    assert_eq!(result.unwrap().records.len(), 1);
    // The changed row, the page and the row that tells there is a next one.
    #[expect(clippy::disallowed_methods)] // O(N) ack: a test counts the locks
    let locked = tx.locked_keys.len();
    assert_eq!(locked, 3);
}

// The reply made straight from the stored rows has to be the one the ordinary
// projection makes. An ORDER BY on a value all rows share keeps the row order
// and takes the ordinary path.
#[tokio::test]
async fn an_indexed_read_replies_with_the_bytes_of_the_ordinary_path() {
    let tbl = table(100, Index::Hash).await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let fields = Select {
        items: ["k", "group"]
            .into_iter()
            .zip(0..)
            .map(|(name, slot)| SelectItem::Field {
                path: field_target(interner, name),
                alias: OutputSlot(slot),
            })
            .collect(),
        distinct: false,
    };
    let page = Pagination::LimitOffset {
        limit: Some(10),
        offset: 5,
    };
    for select in [ReadQuery::new("t").select, fields] {
        for pagination in [ReadQuery::new("t").pagination, page.clone()] {
            let mut direct = on(&tbl, |f| Filter::Eq {
                field: f("group"),
                value: FilterValue::String("a".into()),
            })
            .await;
            direct.select = select.clone();
            direct.pagination = pagination;
            let mut ordinary = direct.clone();
            ordinary.order_by = Some(OrderBy::asc(field_target(interner, "group")));

            let direct = tbl
                .read_with_encoding(&direct, &ctx, Default::default())
                .await
                .unwrap();
            let ordinary = tbl
                .read_with_encoding(&ordinary, &ctx, Default::default())
                .await
                .unwrap();
            assert!(direct.stats.unwrap().index_used.is_some());
            assert!(ordinary.stats.unwrap().index_used.is_some());
            assert!(!direct.records.is_empty());
            assert_eq!(
                rmp_serde::to_vec_named(&direct.records).unwrap(),
                rmp_serde::to_vec_named(&ordinary.records).unwrap(),
                "{select:?}"
            );
        }
    }
}

// Every page enumerated the snapshot from its start before.
#[tokio::test]
async fn a_later_snapshot_page_starts_after_the_previous_one() {
    for n in SIZES {
        let (tbl, gate) = mvcc_table(n).await;
        let interner = tbl.interner().get().await.unwrap();
        let refs = new_map();
        let fetched = Fetched::default();
        let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&fetched));
        let mut query = ReadQuery::new("t");
        query.temporal = Temporal::AsOf {
            at: At::Version(gate.last_committed()),
        };
        let all = tbl
            .read_with_encoding(&query, &ctx, Default::default())
            .await
            .unwrap();
        let ids: Vec<RecordId> = all.records.iter().filter_map(row_id).collect();
        assert_eq!(ids.len() as i64, n);

        query.pagination = Pagination::LimitOffset {
            limit: Some(10),
            offset: 0,
        };
        let skipped = ids.len() / 2;
        fetched.0.store(0, Ordering::Relaxed);
        let page = tbl
            .read_snapshot_after(&query, &ctx, ids[skipped - 1])
            .await
            .unwrap();
        let got: Vec<RecordId> = page.records.iter().filter_map(row_id).collect();
        assert_eq!(got, ids[skipped..skipped + 10], "{n} rows");
        let fetched = fetched.0.load(Ordering::Relaxed);
        // The last row of a batch is complete only when the next batch is read,
        // so the stream hands out just under two of them at once.
        assert!(fetched < 2 * FULL_SCAN_BATCH as u64, "{n} rows: {fetched}");
    }
}

// #2725: repeated IN keys re-search the index and re-walk the same id list;
// the plan must keep one lookup per distinct physical key, in first-seen
// order. Hash/unique probes dedup by canonical key, so `Int(7)` and
// `Float(7.0)` (same canonical numeric key) collapse to one lookup; a sorted
// probe dedups by the ranges its scan expands to (`comparison_ranges`), and
// those ranges are also identical for the two numeric forms.
#[tokio::test]
async fn a_duplicate_in_list_plans_one_lookup_per_distinct_key() {
    for index in [Index::Hash, Index::Unique, Index::Sorted] {
        let tbl = table(100, index).await;
        let interner = tbl.interner().get().await.unwrap();
        let duplicated = vec![
            FilterValue::Int(7),
            FilterValue::Float(7.0), // same effective key as Int(7): dropped
            FilterValue::Int(7),
            FilterValue::Int(9),
            FilterValue::Int(7),
        ];

        // Standalone In.
        let standalone = Filter::In {
            field: field_target(interner, "k"),
            values: duplicated.clone(),
        };
        let (_, sets, residual) = tbl.try_plan_index_scan(&standalone, interner).unwrap();
        assert_eq!(
            sets,
            vec![vec![InnerValue::Int(7)], vec![InnerValue::Int(9)]]
        );
        assert!(residual.is_none());

        // In inside an And (the other condition has no index, so the In
        // drives the scan).
        let and = Filter::And {
            filters: vec![
                Filter::In {
                    field: field_target(interner, "k"),
                    values: duplicated,
                },
                Filter::Like {
                    field: field_target(interner, "group"),
                    pattern: "a%".into(),
                },
            ],
        };
        let (_, sets, residual) = tbl.try_plan_index_scan(&and, interner).unwrap();
        assert_eq!(
            sets,
            vec![vec![InnerValue::Int(7)], vec![InnerValue::Int(9)]]
        );
        // The non-indexed And child stays in the residual filter.
        assert!(matches!(residual, Some(Filter::Like { .. })));

        // The plan issues exactly one physical lookup per distinct key, for
        // both the standalone and the And-driven scan.
        for filter in [standalone, and] {
            LOOKUPS.with(|lookups| lookups.set(0));
            let query = ReadQuery::new("t").filter(filter);
            let (result, _) = read(&tbl, &query).await;
            assert_eq!(result.records.len(), 2);
            assert_eq!(LOOKUPS.with(std::cell::Cell::get), 2);
        }
    }
}

fn row_id(record: &QueryRecord) -> Option<RecordId> {
    match record {
        QueryRecord::Full(_, id) => *id,
        _ => None,
    }
}
