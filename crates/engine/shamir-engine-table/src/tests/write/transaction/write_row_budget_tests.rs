//! A write by condition stops collecting rows at the limit of its transaction,
//! and stops when its request is cancelled, with nothing staged.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::read_budget::{ReadByteMeter, ReadVisibilityScope};
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, QueryRecord};
use shamir_query_types::write::{DVal, UpdateOp};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;

/// Several scan batches.
const ROWS: i64 = 3_500;
/// Far less than one batch of rows.
const SMALL: usize = 1_000;

/// Rows examined by the write.
#[derive(Default)]
struct Viewed(AtomicU64);

impl ReadByteMeter for Viewed {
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

/// Cancelled at the first check after at least one row was examined,
/// so the write always stops between portions (0 < examined < ROWS).
struct CancelAfterViewed<'a> {
    viewed: &'a Viewed,
}

impl ReadVisibilityScope for CancelAfterViewed<'_> {
    fn read_visibility_budget(&self) -> Duration {
        Duration::from_secs(1)
    }
    fn check_running(&self) -> Result<(), DbError> {
        if self.viewed.0.load(Ordering::Relaxed) > 0 {
            return Err(DbError::Io(std::io::Error::other(
                shamir_tx::RequestCancelled,
            )));
        }
        Ok(())
    }
}

/// Rows `{n, group: "a"}`, `group` indexed.
async fn table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let n = interner.touch_ind("n").unwrap().into_key();
    let group = interner.touch_ind("group").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    tbl.create_index("by_group", &["group"]).await.unwrap();
    for value in 0..ROWS {
        let mut row = new_map();
        row.insert(n.clone(), InnerValue::Int(value));
        row.insert(group.clone(), InnerValue::Str("a".into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl
}

/// Matches every row, through a scan and through the index.
fn every_row(interner: &Interner) -> [Filter; 2] {
    [
        Filter::Gte {
            field: field_target(interner, "n"),
            value: FilterValue::Int(0),
        },
        Filter::Eq {
            field: field_target(interner, "group"),
            value: FilterValue::String("a".into()),
        },
    ]
}

fn update(interner: &Interner, filter: Option<Filter>) -> UpdateOp {
    let n = FieldId::new(interner.get_ind("n").unwrap().id()).unwrap();
    let scope = Rc::new(LocalFieldDictionary::from_pairs([("n", n)]).unwrap());
    let builder = write::update("t").set(write::doc().set_dval("n", DVal::Int(-1)));
    let builder = match filter {
        Some(filter) => builder.where_(filter),
        None => builder,
    };
    builder.scoped(scope).build().unwrap()
}

fn tx(limit: usize) -> TxContext {
    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
    tx.set_staged_limit(limit);
    tx
}

fn assert_refused<T: std::fmt::Debug>(
    tbl: &TableManager,
    tx: &TxContext,
    viewed: &Viewed,
    result: Result<T, DbError>,
) {
    assert!(
        matches!(result, Err(DbError::TransactionTooLarge { .. })),
        "{result:?}"
    );
    assert!(!tx.write_set.contains_key(&tbl.table_token()));
    let viewed = viewed.0.load(Ordering::Relaxed);
    assert!(
        viewed > 0 && viewed < ROWS as u64,
        "read {viewed} of {ROWS} rows"
    );
}

#[tokio::test]
async fn update_and_delete_over_the_limit_are_refused_early() {
    let tbl = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let filters = every_row(interner);

    let updates = [None, Some(filters[0].clone()), Some(filters[1].clone())];
    for filter in updates {
        let viewed = Viewed::default();
        let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&viewed));
        let mut tx = tx(SMALL);
        let op = update(interner, filter);
        let result = tbl
            .execute_update_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await;
        assert_refused(&tbl, &tx, &viewed, result);
    }
    for filter in filters {
        let viewed = Viewed::default();
        let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&viewed));
        let mut tx = tx(SMALL);
        let op = write::delete("t").where_(filter).build().unwrap();
        let result = tbl
            .execute_delete_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await;
        assert_refused(&tbl, &tx, &viewed, result);
    }
    assert_eq!(tbl.count().await.unwrap(), ROWS as usize);
}

/// With no staged bytes left, an unconditional update and a whole-table
/// delete are refused before anything is staged, and the table keeps all
/// of its rows.
#[tokio::test]
async fn unconditional_update_and_delete_over_the_limit_stage_nothing() {
    let tbl = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let mut transaction = tx(0);
    let op = update(interner, None);
    let result = tbl
        .execute_update_tx(&op, &ctx, &mut transaction, None, &Actor::System, 0)
        .await;
    assert!(
        matches!(result, Err(DbError::TransactionTooLarge { .. })),
        "{result:?}"
    );
    assert!(!transaction.write_set.contains_key(&tbl.table_token()));

    let mut transaction = tx(0);
    let op = write::delete("t")
        .where_(every_row(interner)[0].clone())
        .build()
        .unwrap();
    let result = tbl
        .execute_delete_tx(&op, &ctx, &mut transaction, None, &Actor::System, 0)
        .await;
    assert!(
        matches!(result, Err(DbError::TransactionTooLarge { .. })),
        "{result:?}"
    );
    assert!(!transaction.write_set.contains_key(&tbl.table_token()));

    let untouched = tbl
        .select_rows_for_write(
            Some(&Filter::Lt {
                field: field_target(interner, "n"),
                value: FilterValue::Int(0),
            }),
            &ctx,
            &tx(usize::MAX),
        )
        .await
        .unwrap();
    assert!(untouched.is_empty());
    assert_eq!(tbl.count().await.unwrap(), ROWS as usize);
}

#[tokio::test]
async fn a_cancelled_request_stops_the_collecting() {
    let tbl = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();

    for filter in every_row(interner) {
        let viewed = Viewed::default();
        let scope = CancelAfterViewed { viewed: &viewed };
        let ctx = FilterContext::new(interner, &refs)
            .with_row_byte_meter(Some(&viewed))
            .with_read_visibility_scope(&scope);
        let mut tx = tx(usize::MAX);
        let op = update(interner, Some(filter));
        let result = tbl
            .execute_update_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await;
        assert!(matches!(result, Err(DbError::Io(_))), "{result:?}");
        assert!(!tx.write_set.contains_key(&tbl.table_token()));
        let examined = viewed.0.load(Ordering::Relaxed);
        assert!(
            examined > 0 && examined < ROWS as u64,
            "examined {examined} of {ROWS} rows"
        );
    }
}

#[tokio::test]
async fn an_update_under_the_limit_works_and_staged_rows_count() {
    let tbl = table().await;
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let below = |bound: i64| Filter::Lt {
        field: field_target(interner, "n"),
        value: FilterValue::Int(bound),
    };
    let mut tx = tx(usize::MAX);
    let op = update(interner, Some(below(100)));
    let result = tbl
        .execute_update_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.affected, 100);

    // The same rows again, now staged: counted once.
    let staged = tx.staged_row_bytes();
    tx.set_staged_limit(staged);
    let again = tbl.select_rows_for_write(Some(&below(0)), &ctx, &tx).await;
    assert_eq!(again.unwrap().len(), 100);

    // Another row does not fit beside them.
    let next = Filter::Eq {
        field: field_target(interner, "n"),
        value: FilterValue::Int(100),
    };
    let refused = tbl.select_rows_for_write(Some(&next), &ctx, &tx).await;
    assert!(
        matches!(refused, Err(DbError::TransactionTooLarge { .. })),
        "{refused:?}"
    );
}
