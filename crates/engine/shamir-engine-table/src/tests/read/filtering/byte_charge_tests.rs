//! A read charges the bytes of what it holds: the rows of an `AsOf` top-K and
//! the value a MIN/MAX/FIRST/LAST group keeps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::read_budget::ReadByteMeter;
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    AggFunc, AggregateField, At, OrderBy, OutputSlot, QueryRecord, ReadQuery, SelectItem, Temporal,
};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::test_support::filter_field_target::{field_target, id_path};
use crate::TableManager;

const TEXT: usize = 10_000;
const ROWS: usize = 20;

/// Bytes held now: charged less released.
#[derive(Default)]
struct Held(AtomicU64);

impl ReadByteMeter for Held {
    fn charge(&self, bytes: u64) -> Result<(), DbError> {
        self.0.fetch_add(bytes, Ordering::Relaxed);
        Ok(())
    }
    fn charge_record(&self, _record: &QueryRecord) -> Result<(), DbError> {
        Ok(())
    }
    fn credit_survivors(&self, _records: &[QueryRecord]) {}
    fn release(&self, bytes: u64) {
        self.0.fetch_sub(bytes, Ordering::Relaxed);
    }
}

/// `ROWS` rows `{name: <TEXT bytes>}` and the version that sees them all.
async fn table() -> (TableManager, u64) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let base = TableManager::create("t".into(), data, info).await.unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    let tbl = base
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(Arc::clone(&gate));

    let interner = tbl.interner().get().await.unwrap();
    let name = interner.touch_ind("name").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    let mut last = None;
    for i in 0..ROWS {
        let mut row = new_map();
        row.insert(
            name.clone(),
            InnerValue::Str(format!("{i:02}{}", "x".repeat(TEXT))),
        );
        last = Some(tbl.insert(&InnerValue::Map(row)).await.unwrap());
    }
    let version = mvcc.live_version(last.unwrap().as_bytes()).unwrap();
    (tbl, version)
}

async fn held(tbl: &TableManager, query: &ReadQuery) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let meter = Held::default();
    let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&meter));
    tbl.read(query, &ctx).await.unwrap();
    meter.0.load(Ordering::Relaxed)
}

#[tokio::test]
async fn as_of_top_k_charges_the_rows_it_holds() {
    let (tbl, version) = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let mut query = ReadQuery::new("t").limit(2);
    query.order_by = Some(OrderBy::asc(field_target(interner, "name")));
    query.temporal = Temporal::AsOf {
        at: At::Version(version),
    };

    let held = held(&tbl, &query).await;
    assert!(held >= 2 * TEXT as u64, "two rows are held, got {held}");
    assert!(
        held < 4 * TEXT as u64,
        "dropped rows are released, got {held}"
    );
}

#[tokio::test]
async fn an_extreme_or_edge_of_a_group_charges_the_value_it_keeps() {
    let (tbl, _) = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let field = AggregateField::Field(id_path(interner, "name"));
    let builtin = |func| SelectItem::Aggregate {
        func,
        field: field.clone(),
        input: None,
        alias: OutputSlot(0),
        distinct: false,
    };
    let named = |name: &str| SelectItem::AggregateFn {
        name: name.to_string(),
        field: field.clone(),
        input: None,
        args: vec![],
        alias: OutputSlot(0),
        distinct: false,
    };

    for item in [
        builtin(AggFunc::Min),
        builtin(AggFunc::Max),
        named("first"),
        named("last"),
    ] {
        let mut query = ReadQuery::new("t");
        query.select = Select {
            items: vec![item.clone()],
            distinct: false,
        };
        let held = held(&tbl, &query).await;
        assert!(held >= TEXT as u64, "{item:?} held {held}");
        assert!(held < 2 * TEXT as u64, "{item:?} held {held}");
    }
}
