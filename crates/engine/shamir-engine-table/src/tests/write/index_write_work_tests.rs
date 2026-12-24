//! An update and a delete over an indexed range read the rows of the range,
//! not those of the table: the count is the same at 100 and at 10 000 rows.

use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::FieldId;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;

const SIZES: [i64; 2] = [100, 10_000];
const MATCHED: u64 = 10;

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// Counts the rows the data store is asked for or streams out.
struct RowCountingStore {
    inner: Arc<dyn Store>,
    rows: Arc<AtomicU64>,
}

impl RowCountingStore {
    fn counted(&self, stream: Rows) -> Rows {
        let rows = Arc::clone(&self.rows);
        Box::pin(stream.inspect(move |batch| {
            let len = batch.as_ref().map_or(0, Vec::len);
            rows.fetch_add(len as u64, SeqCst);
        }))
    }
}

#[async_trait]
impl Store for RowCountingStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.rows.fetch_add(1, SeqCst);
        self.inner.get(key).await
    }
    async fn get_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<Option<Bytes>>> {
        self.rows.fetch_add(keys.len() as u64, SeqCst);
        self.inner.get_many(keys).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    fn iter_stream(&self, batch_size: usize) -> Rows {
        self.counted(self.inner.iter_stream(batch_size))
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Rows {
        self.counted(self.inner.scan_prefix_stream(prefix, batch_size))
    }
    fn iter_range_stream(
        &self,
        start_inclusive: Option<Bytes>,
        end_inclusive: Option<Bytes>,
        batch_size: usize,
    ) -> Rows {
        self.counted(
            self.inner
                .iter_range_stream(start_inclusive, end_inclusive, batch_size),
        )
    }
    fn iter_range_stream_reverse(
        &self,
        start_inclusive: Option<Bytes>,
        end_inclusive: Option<Bytes>,
        batch_size: usize,
    ) -> Rows {
        self.counted(self.inner.iter_range_stream_reverse(
            start_inclusive,
            end_inclusive,
            batch_size,
        ))
    }
}

struct Scope(u64);

impl FieldResolver for Scope {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        FieldId::new(self.0)
            .filter(|_| name == "tag")
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// Rows `{k: i, tag: "a"}` for `i` in `0..n` with a sorted index on `k`, and
/// the counter of rows read from here on.
async fn table(n: i64) -> (TableManager, Arc<AtomicU64>, Scope) {
    let rows = Arc::new(AtomicU64::new(0));
    let data: Arc<dyn Store> = Arc::new(RowCountingStore {
        inner: Arc::new(InMemoryStore::new()),
        rows: Arc::clone(&rows),
    });
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let tag = interner.touch_ind("tag").unwrap().into_key();
    let scope = Scope(tag.id());
    tbl.interner().persist().await.unwrap();
    for i in 0..n {
        let mut row = new_map();
        row.insert(k.clone(), InnerValue::Int(i));
        row.insert(tag.clone(), InnerValue::Str("a".into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl.create_sorted_index("by_k", &["k"]).await.unwrap();
    rows.store(0, SeqCst);
    (tbl, rows, scope)
}

/// `20 <= k < 30`.
async fn range(tbl: &TableManager) -> Filter {
    let interner = tbl.interner().get().await.unwrap();
    Filter::And {
        filters: vec![
            Filter::Gte {
                field: field_target(interner, "k"),
                value: FilterValue::Int(20),
            },
            Filter::Lt {
                field: field_target(interner, "k"),
                value: FilterValue::Int(30),
            },
        ],
    }
}

/// The rows of the range and its strict edge, each read a few times at most.
fn assert_follows_the_range(read: [u64; 2]) {
    assert_eq!(read[0], read[1], "rows read follow the table");
    assert!((MATCHED..=3 * (MATCHED + 1)).contains(&read[0]), "{read:?}");
}

// Red if the write stops using the index: every row of the table is read.
#[tokio::test]
async fn an_update_over_an_indexed_range_reads_the_range() {
    let mut read = [0; 2];
    for (n, read) in SIZES.into_iter().zip(&mut read) {
        let (tbl, rows, scope) = table(n).await;
        let op = write::update("t")
            .set(write::doc().set("tag", "b").unwrap())
            .where_(range(&tbl).await)
            .scoped(Rc::new(scope))
            .build()
            .unwrap();
        let interner = tbl.interner().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
        let result = tbl
            .execute_update_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await
            .unwrap();
        assert_eq!(result.affected, MATCHED, "{n} rows");
        *read = rows.load(SeqCst);
    }
    assert_follows_the_range(read);
}

#[tokio::test]
async fn a_delete_over_an_indexed_range_reads_the_range() {
    let mut read = [0; 2];
    for (n, read) in SIZES.into_iter().zip(&mut read) {
        let (tbl, rows, _) = table(n).await;
        let op = write::delete("t")
            .where_(range(&tbl).await)
            .build()
            .unwrap();
        let interner = tbl.interner().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
        let result = tbl
            .execute_delete_tx(&op, &ctx, &mut tx, None, &Actor::System, 0)
            .await
            .unwrap();
        assert_eq!(result.affected, MATCHED, "{n} rows");
        *read = rows.load(SeqCst);
    }
    assert_follows_the_range(read);
}
