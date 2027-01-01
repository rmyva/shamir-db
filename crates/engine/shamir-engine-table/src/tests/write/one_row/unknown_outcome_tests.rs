//! #2836 — a direct write that the history log refused and could not take back:
//! the row can be there after the reopen, and until then nothing else is written.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::mvcc_store::newest_versions_above;
use shamir_types::types::record_id::RecordId;

use crate::tests::write::direct_writes::ScoreTable;

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// The batch lands and is answered with an error; every later one is refused.
#[derive(Default)]
struct PoisonedLog {
    inner: InMemoryStore,
    fails_next: AtomicBool,
    poisoned: AtomicBool,
}

#[async_trait]
impl Store for PoisonedLog {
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
        if self.poisoned.load(Ordering::Acquire) {
            return Err(DbError::Storage("poisoned".into()));
        }
        self.inner.transact(ops).await?;
        if self.fails_next.swap(false, Ordering::AcqRel) {
            self.poisoned.store(true, Ordering::Release);
            return Err(DbError::Storage("disk full".into()));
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

const KINDS: [Kind; 4] = [Kind::Insert, Kind::Batch, Kind::Set, Kind::Delete];

#[derive(Clone, Copy, Debug)]
enum Kind {
    Insert,
    Batch,
    Set,
    Delete,
}

/// Set and delete go to `row`.
async fn write(scores: &ScoreTable, kind: Kind, row: RecordId) -> DbResult<()> {
    let table = &scores.table;
    match kind {
        Kind::Insert => table.insert(&scores.row(2)).await.map(drop),
        Kind::Batch => {
            let rows = [scores.row(2), scores.row(3)];
            table.insert_many(&rows).await.map(drop)
        }
        Kind::Set => table.set(row, &scores.row(2)).await.map(drop),
        Kind::Delete => table.delete(row).await.map(drop),
    }
}

/// Red while the caller got the plain error of the append, which says that
/// nothing was written: a repeated insert was there twice after the reopen.
#[tokio::test]
async fn a_direct_write_that_may_be_there_says_so() {
    for kind in KINDS {
        let history = Arc::new(PoisonedLog::default());
        let before = ScoreTable::new(Arc::clone(&history) as Arc<dyn Store>).await;
        let row = before.insert(1).await;
        let settled = before.gate.last_committed();

        history.fails_next.store(true, Ordering::Release);
        match write(&before, kind, row).await {
            Err(DbError::RepoRequiresReopen(why)) => {
                assert!(why.contains("outcome of this write is unknown"), "{why}");
            }
            other => panic!("{kind:?}: {other:?}"),
        }
        assert_eq!(before.table.get(row).await.unwrap(), before.row(1));
        assert_eq!(before.table.count().await.unwrap(), 1, "{kind:?}");
        let issued = before.gate.version_allocation_high_water_mark();

        // Of a row that is not there as well: it cannot be told from one that is.
        for (later, target) in KINDS
            .into_iter()
            .map(|later| (later, row))
            .chain([(Kind::Delete, RecordId::new())])
        {
            match write(&before, later, target).await {
                Err(DbError::RepoRequiresReopen(why)) => {
                    assert!(why.contains("nothing of this one was written"), "{why}");
                }
                other => panic!("{kind:?}, then {later:?}: {other:?}"),
            }
        }
        let now = before.gate.version_allocation_high_water_mark();
        assert_eq!(now, issued, "{kind:?}: a refused write took a version");
        drop(before);

        history.poisoned.store(false, Ordering::Release);
        let newest = newest_versions_above(history.as_ref(), settled, |_| false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(newest.highest, issued, "{kind:?}");
        let after = ScoreTable::open(Arc::clone(&history) as Arc<dyn Store>, issued).await;
        after.table.counter().invalidate().await.unwrap();
        let (rows, first) = match kind {
            Kind::Insert => (2, Some(1)),
            Kind::Batch => (3, Some(1)),
            Kind::Set => (1, Some(2)),
            Kind::Delete => (0, None),
        };
        assert_eq!(after.table.count().await.unwrap(), rows, "{kind:?}");
        match first {
            Some(score) => assert_eq!(after.table.get(row).await.unwrap(), after.row(score)),
            None => assert!(matches!(
                after.table.get(row).await,
                Err(DbError::NotFound(_))
            )),
        }
    }
}
