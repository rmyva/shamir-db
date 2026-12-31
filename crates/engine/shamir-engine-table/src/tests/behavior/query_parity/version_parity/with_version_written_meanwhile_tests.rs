//! #2836 — `with_version` while the row is written: the version reported is that
//! of the bytes returned. A writer that compares with a newer one would
//! overwrite a value its reader has never seen.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::read_budget::ReadByteMeter;
use shamir_engine_query::query::read::{QueryRecord, QueryResult};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{OrderBy, Pagination, ReadQuery};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use tokio::runtime::Handle;
use tokio::task::block_in_place;

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;

const GROUPS: [&str; 2] = ["first", "other"];

/// Rows `{score, group, plain}`; `score` and `group` have an index.
struct Rows {
    table: TableManager,
    mvcc: Arc<MvccStore>,
    gate: Arc<RepoTxGate>,
    /// Score 10, plain 1 and alone in its group.
    first: RecordId,
}

impl Rows {
    async fn new() -> Self {
        let store = || Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        let gate = Arc::new(RepoTxGate::fresh());
        let mvcc = Arc::new(MvccStore::new(store(), Arc::clone(&gate)));
        let table = TableManager::create("t".into(), store(), store())
            .await
            .unwrap()
            .with_mvcc_store(Arc::clone(&mvcc))
            .with_changefeed(Arc::clone(&gate));
        let interner = table.interner().get().await.unwrap();
        for name in ["score", "group", "plain"] {
            interner.touch_ind(name).unwrap();
        }
        table.interner().persist().await.unwrap();
        table
            .create_sorted_index("by_score", &["score"])
            .await
            .unwrap();
        table.create_index("by_group", &["group"]).await.unwrap();
        let first = table.insert(&row(&table, 10, 1).await).await.unwrap();
        for (score, plain) in [(20, 2), (30, 3)] {
            let other = row(&table, score, plain).await;
            table.insert(&other).await.unwrap();
        }
        Self {
            table,
            mvcc,
            gate,
            first,
        }
    }

    /// The version reported for the first row, which `result` has with `score`.
    fn told(&self, result: &QueryResult, score: i64, what: &str) -> u64 {
        let versions = result.versions.as_ref().expect("asked for");
        assert_eq!(versions.len(), result.records.len(), "{what}");
        let at = result
            .records
            .iter()
            .position(|record| score_of(record) == Some(score));
        versions[at.unwrap_or_else(|| panic!("{what}: no row with score {score}"))]
    }
}

async fn row(table: &TableManager, score: i64, plain: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let key = |name| interner.touch_ind(name).unwrap().into_key();
    let mut row = new_map();
    row.insert(key("score"), InnerValue::Int(score));
    let group = GROUPS[usize::from(plain > 1)];
    row.insert(key("group"), InnerValue::Str(group.into()));
    row.insert(key("plain"), InnerValue::Int(plain));
    InnerValue::Map(row)
}

fn score_of(record: &QueryRecord) -> Option<i64> {
    match record {
        QueryRecord::Inserted(row) => row.fields.get("score").and_then(QueryValue::as_i64),
        QueryRecord::Direct(value) => value.get("score").and_then(QueryValue::as_i64),
        _ => None,
    }
}

/// Writes the row once the read has its bytes, and before it is answered.
struct WritesMeanwhile {
    table: TableManager,
    id: RecordId,
    value: InnerValue,
    armed: AtomicBool,
}

impl ReadByteMeter for WritesMeanwhile {
    fn charge(&self, _bytes: u64) -> Result<(), DbError> {
        Ok(())
    }
    fn charge_record(&self, _record: &QueryRecord) -> Result<(), DbError> {
        Ok(())
    }
    fn credit_survivors(&self, _records: &[QueryRecord]) {}
    fn viewed(&self, _rows: u64) {
        if self.armed.swap(false, Ordering::AcqRel) {
            let set = self.table.set(self.id, &self.value);
            block_in_place(|| Handle::current().block_on(set)).unwrap();
        }
    }
}

/// Red while the version was taken from the row at the end of the read: the old
/// value came with the version of the new one, on every way to read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_version_is_that_of_the_bytes_on_every_way_to_read() {
    let names = Rows::new().await;
    let interner = names.table.interner().get().await.unwrap();
    let field = |name| field_target(interner, name);
    let query = || ReadQuery::new("t");
    let after = || Pagination::after(vec![DVal::Int(0)], Some(1));
    let of_group = || Filter::Eq {
        field: field("group"),
        value: FilterValue::String(GROUPS[0].into()),
    };
    let plain = || {
        query().filter(Filter::Eq {
            field: field("plain"),
            value: FilterValue::Int(1),
        })
    };
    // With the index it goes by, if any.
    let ways = [
        ("scan", query(), false),
        ("page", plain().limit(1), false),
        ("counted page", plain().limit(1).count_total(true), false),
        (
            "sorted",
            query().order_by(OrderBy::asc(field("plain"))),
            false,
        ),
        (
            "sorted page",
            query().order_by(OrderBy::asc(field("plain"))).limit(1),
            false,
        ),
        ("equal", query().filter(of_group()), true),
        (
            "equal, sorted",
            query()
                .filter(of_group())
                .order_by(OrderBy::asc(field("plain"))),
            true,
        ),
        (
            "range",
            query().filter(Filter::Lte {
                field: field("score"),
                value: FilterValue::Int(10),
            }),
            true,
        ),
        (
            "index order",
            query().order_by(OrderBy::asc(field("score"))).limit(1),
            true,
        ),
        (
            "index order after a value",
            query()
                .order_by(OrderBy::asc(field("score")))
                .pagination(after()),
            true,
        ),
    ];
    for (way, mut query, indexed) in ways {
        query.with_version = true;
        let rows = Rows::new().await;
        let table = &rows.table;
        let before = rows.mvcc.version_of(rows.first.as_bytes());
        let meter = WritesMeanwhile {
            table: table.clone(),
            id: rows.first,
            value: row(table, 11, 1).await,
            armed: AtomicBool::new(true),
        };
        let refs = new_map();
        let ctx = FilterContext::new(table.interner().get().await.unwrap(), &refs)
            .with_row_byte_meter(Some(&meter));

        let result = table.read(&query, &ctx).await.unwrap();
        let index = result.stats.as_ref().and_then(|s| s.index_used.clone());
        assert_eq!(index.is_some(), indexed, "{way}: {index:?}");
        assert!(!meter.armed.load(Ordering::Acquire), "{way}: not written");
        let written = rows.mvcc.version_of(rows.first.as_bytes());
        assert!(written > before, "{way}");
        assert_eq!(rows.told(&result, 10, way), before, "{way}");

        if way != "range" {
            let again = table.read(&query, &ctx).await.unwrap();
            assert_eq!(rows.told(&again, 11, way), written, "{way}: read again");
        }
    }
}

/// Snapshot transactions use AsOf; Pessimistic reads use After(snapshot) to
/// attribute the newest committed version matching the locked bytes.
#[tokio::test]
async fn pessimistic_read_reports_the_latest_committed_matching_version() {
    let rows = Rows::new().await;
    let table = &rows.table;
    let snapshot = rows.mvcc.version_of(rows.first.as_bytes());
    let tx = TxContext::new(TxId::new(2), 0, snapshot, IsolationLevel::Pessimistic);

    table
        .set(rows.first, &row(table, 20, 1).await)
        .await
        .unwrap();
    let b_version = rows.mvcc.version_of(rows.first.as_bytes());
    table
        .set(rows.first, &row(table, 10, 1).await)
        .await
        .unwrap();
    let a_version = rows.mvcc.version_of(rows.first.as_bytes());
    assert!(snapshot < b_version && b_version < a_version);

    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let mut query = ReadQuery::new("t");
    query.with_version = true;
    let result = table.read_tx(&query, &ctx, Some(&tx)).await.unwrap();
    assert_eq!(rows.told(&result, 10, "pessimistic"), a_version);
}

/// A transaction reads at its snapshot, and the row has moved on since. A page
/// after a value goes without an index only here: outside a transaction it is
/// refused.
#[tokio::test]
async fn the_version_in_a_transaction_is_that_of_its_snapshot() {
    let rows = Rows::new().await;
    let table = &rows.table;
    let before = rows.mvcc.version_of(rows.first.as_bytes());
    let snapshot = rows.gate.open_snapshot().await;
    let tx = TxContext::new(
        TxId::new(1),
        0,
        snapshot.version(),
        IsolationLevel::Snapshot,
    );
    table
        .set(rows.first, &row(table, 11, 1).await)
        .await
        .unwrap();

    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let mut query = ReadQuery::new("t");
    query.with_version = true;
    let page = query
        .clone()
        .order_by(OrderBy::asc(field_target(interner, "plain")))
        .pagination(Pagination::after(vec![DVal::Int(0)], Some(1)));
    for (what, query) in [("scan", &query), ("page after a value", &page)] {
        let inside = table.read_tx(query, &ctx, Some(&tx)).await.unwrap();
        assert_eq!(rows.told(&inside, 10, what), before, "{what}");
    }
    let outside = table.read(&query, &ctx).await.unwrap();
    let written = rows.mvcc.version_of(rows.first.as_bytes());
    assert_eq!(rows.told(&outside, 11, "outside"), written);
}
