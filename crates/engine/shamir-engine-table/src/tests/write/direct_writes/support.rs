//! An MVCC table with one sorted index on `score`, and a history log that
//! answers late.

use std::ops::Bound;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_engine_query::query::read::QueryRecord;
use shamir_query_types::read::OutputSlot;
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::predicate_set::{PredicateDep, SORTED_TAG};
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::InternerKey;
use shamir_types::core::sort_codec::encode_i64;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use tokio::sync::Notify;

use crate::support::test_seams::write_barrier_hooks::DirectWritePostingsPauseHook;
use crate::TableManager;

/// The score of a row whose only selected field it is.
pub(in crate::tests::write) fn score_of(record: &QueryRecord) -> Option<i64> {
    match record {
        QueryRecord::Projection(slots, _) => match slots.get(&OutputSlot(0)) {
            Some(DVal::Int(score)) => Some(*score),
            _ => None,
        },
        QueryRecord::Inserted(row) => row.fields.get("score").and_then(QueryValue::as_i64),
        QueryRecord::Direct(value) => value.get("score").and_then(QueryValue::as_i64),
        _ => None,
    }
}

pub(in crate::tests::write) struct ScoreTable {
    pub(in crate::tests::write) table: TableManager,
    pub(in crate::tests::write) gate: Arc<RepoTxGate>,
    score: InternerKey,
    /// Interned name of the sorted index.
    pub(in crate::tests::write) by_score: u64,
}

impl ScoreTable {
    pub(in crate::tests::write) async fn new(history: Arc<dyn Store>) -> Self {
        Self::open(history, 0).await
    }

    /// A new table over the rows of `history`, opened at version `last`.
    pub(in crate::tests::write) async fn open(history: Arc<dyn Store>, last: u64) -> Self {
        Self::over(history, Arc::new(InMemoryStore::new()), last).await
    }

    /// As [`open`](Self::open), with counter, index entries and field names in
    /// `info`.
    pub(in crate::tests::write) async fn over(
        history: Arc<dyn Store>,
        info: Arc<dyn Store>,
        last: u64,
    ) -> Self {
        let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let gate = Arc::new(RepoTxGate::new(last, 1));
        let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
        // Older versions stay for the AS OF reads.
        mvcc.set_retention(Retention::keep_history()).unwrap();
        let table = TableManager::create("t".into(), data, info)
            .await
            .unwrap()
            .with_mvcc_store(mvcc)
            .with_changefeed(Arc::clone(&gate));
        let interner = table.interner().get().await.unwrap();
        let score = interner.touch_ind("score").unwrap().into_key();
        table.interner().persist().await.unwrap();
        table
            .create_sorted_index("by_score", &["score"])
            .await
            .unwrap();
        let by_score = table.sorted_indexes().iter_indexes()[0].name_interned;
        Self {
            table,
            gate,
            score,
            by_score,
        }
    }

    pub(in crate::tests::write) fn row(&self, score: i64) -> InnerValue {
        let mut row = new_map();
        row.insert(self.score.clone(), InnerValue::Int(score));
        InnerValue::Map(row)
    }

    pub(in crate::tests::write) async fn insert(&self, score: i64) -> RecordId {
        self.table.insert(&self.row(score)).await.unwrap()
    }

    /// The rows the sorted index holds under `score`.
    pub(in crate::tests::write) async fn posted(&self, score: i64) -> Vec<RecordId> {
        let mut value = Vec::new();
        encode_i64(&mut value, score);
        self.table
            .sorted_indexes()
            .lookup_range(self.by_score, Some(&value), Some(&value))
            .await
            .unwrap()
    }

    /// The index range `from..to` as a Serializable transaction records it.
    pub(in crate::tests::write) fn range(&self, from: i64, to: i64) -> PredicateDep {
        let bound = |score| {
            let mut key = vec![SORTED_TAG];
            key.extend_from_slice(&self.by_score.to_be_bytes());
            encode_i64(&mut key, score);
            Bytes::from(key)
        };
        PredicateDep::IndexRange {
            table_token: self.table.table_token(),
            index_id: self.by_score,
            lo: Bound::Included(bound(from)),
            hi: Bound::Excluded(bound(to)),
        }
    }

    /// Let the next direct write stop between its two halves.
    pub(in crate::tests::write) fn pause_next_write(&self) -> Arc<DirectWritePostingsPauseHook> {
        let hook = Arc::new(DirectWritePostingsPauseHook::default());
        self.table
            .set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
        hook
    }
}

/// Like the Fjall worker queue: the batch lands whether or not somebody still
/// waits for the answer. Can also hold a batch back, and then refuse it.
#[derive(Default)]
pub(in crate::tests::write) struct LateAnswerStore {
    inner: InMemoryStore,
    hold_next: AtomicBool,
    landed: Notify,
    pub(in crate::tests::write) answer: Notify,
    hold_next_append: AtomicBool,
    refuse_held_append: AtomicBool,
    appending: Notify,
}

impl LateAnswerStore {
    pub(in crate::tests::write) fn hold_next_answer(&self) {
        self.hold_next.store(true, Ordering::Release);
    }

    /// The next batch waits for `answer` before it lands.
    pub(in crate::tests::write) fn hold_next_append(&self) {
        self.hold_next_append.store(true, Ordering::Release);
    }

    /// The batch that waits fails and leaves nothing behind.
    pub(in crate::tests::write) fn refuse_held_append(&self) {
        self.refuse_held_append.store(true, Ordering::Release);
        self.answer.notify_one();
    }

    pub(in crate::tests::write) async fn wait_until_appending(&self) {
        tokio::time::timeout(Duration::from_secs(30), self.appending.notified())
            .await
            .expect("no batch was on its way to the history log within 30 s");
    }

    pub(in crate::tests::write) async fn wait_until_landed(&self) {
        tokio::time::timeout(Duration::from_secs(30), self.landed.notified())
            .await
            .expect("no batch reached the history log within 30 s");
    }
}

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

#[async_trait]
impl Store for LateAnswerStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        if self.hold_next_append.swap(false, Ordering::AcqRel) {
            self.appending.notify_one();
            self.answer.notified().await;
            if self.refuse_held_append.swap(false, Ordering::AcqRel) {
                return Err(DbError::Storage("injected append failure".into()));
            }
        }
        self.inner.transact(ops).await?;
        if self.hold_next.swap(false, Ordering::AcqRel) {
            self.landed.notify_one();
            self.answer.notified().await;
        }
        Ok(())
    }
    fn iter_stream(&self, batch_size: usize) -> Rows {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Rows {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}
