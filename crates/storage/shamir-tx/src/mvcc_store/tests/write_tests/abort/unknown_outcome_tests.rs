//! #2836 — a direct write whose append the storage refuses, and then its removal
//! as well. The row can be in the log all the same: the caller is told that the
//! outcome is unknown, and the next open shows the row.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};

use crate::mvcc_store::{newest_versions_above, MvccStore};
use crate::repo_tx_gate::RepoTxGate;

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// Fjall on a full disk: the batch that fails is in the journal buffer, which
/// reaches the disk later, and every batch after it is refused.
#[derive(Default)]
struct PoisonedStore {
    inner: InMemoryStore,
    disk_full: AtomicBool,
    poisoned: AtomicBool,
}

#[async_trait]
impl Store for PoisonedStore {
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
        if self.disk_full.load(Ordering::Acquire) {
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

#[derive(Clone, Copy, Debug)]
enum Kind {
    Insert,
    InsertMany,
    Set,
    Delete,
    LowSet,
    LowSetMany,
    LowDelete,
}

const KINDS: [Kind; 7] = [
    Kind::Insert,
    Kind::InsertMany,
    Kind::Set,
    Kind::Delete,
    Kind::LowSet,
    Kind::LowSetMany,
    Kind::LowDelete,
];

fn new() -> Bytes {
    Bytes::from_static(b"new")
}

fn key(name: &'static [u8]) -> RecordKey {
    RecordKey::from(Bytes::from_static(name))
}

/// Write rows `old` (seeded) or `fresh` and `more` (not there before).
async fn write(mvcc: &MvccStore, kind: Kind) -> DbResult<()> {
    let (fresh, more) = ((key(b"fresh"), new()), (key(b"more"), new()));
    match kind {
        Kind::Insert => {
            let row = mvcc.set_versioned_many_append_only_deferred(vec![fresh]);
            row.await?.complete().await;
        }
        Kind::InsertMany => {
            let rows = mvcc.set_versioned_many_append_only_deferred(vec![fresh, more]);
            rows.await?.complete().await;
        }
        Kind::Set => {
            let row = mvcc.set_versioned_deferred(key(b"old"), new());
            row.await?.complete().await;
        }
        Kind::Delete => {
            let row = mvcc.delete_versioned_deferred(key(b"old"));
            row.await?.complete().await;
        }
        Kind::LowSet => {
            mvcc.set_versioned(key(b"old"), new()).await?;
        }
        Kind::LowSetMany => {
            mvcc.set_versioned_many(vec![fresh, more]).await?;
        }
        Kind::LowDelete => {
            mvcc.delete_versioned(key(b"old")).await?;
        }
    }
    Ok(())
}

fn open(history: &Arc<PoisonedStore>, last: u64) -> MvccStore {
    let history = Arc::clone(history) as Arc<dyn Store>;
    MvccStore::new(history, Arc::new(RepoTxGate::new(last, 1)))
}

fn told_unknown(answer: &DbResult<()>) -> bool {
    matches!(answer, Err(DbError::RepoRequiresReopen(why)) if why.contains("is unknown"))
}

fn told_nothing_written(answer: &DbResult<()>) -> bool {
    matches!(answer, Err(DbError::RepoRequiresReopen(why)) if why.contains("nothing of this one"))
}

/// Red while the caller got the error of the append, as for a write that is not
/// there: it repeated an insert, and after the reopen both rows were.
#[tokio::test]
async fn a_write_that_could_not_be_taken_back_has_an_unknown_outcome() {
    for kind in KINDS {
        let history = Arc::new(PoisonedStore::default());
        let before = open(&history, 0);
        let seeded = before
            .set_versioned(key(b"old"), Bytes::from_static(b"old"))
            .await
            .unwrap();

        history.disk_full.store(true, Ordering::Release);
        let answer = write(&before, kind).await;
        assert!(told_unknown(&answer), "{kind:?}: {answer:?}");
        assert_eq!(before.current_committed_version(), seeded, "{kind:?}");
        let issued = before.allocated_version();

        // Every later write is refused before it takes a version.
        for later in KINDS {
            let answer = write(&before, later).await;
            assert!(told_nothing_written(&answer), "{later:?}: {answer:?}");
        }
        assert_eq!(before.allocated_version(), issued, "{kind:?}");
        drop(before);

        history.disk_full.store(false, Ordering::Release);
        history.poisoned.store(false, Ordering::Release);
        let newest = newest_versions_above(history.as_ref(), seeded, |_| false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(newest.highest, issued, "{kind:?}: and nothing after it");
        let after = open(&history, newest.highest);
        let (rows, value): (&[&'static [u8]], _) = match kind {
            Kind::Insert => (&[b"fresh"], Some(new())),
            Kind::InsertMany | Kind::LowSetMany => (&[b"fresh", b"more"], Some(new())),
            Kind::Set | Kind::LowSet => (&[b"old"], Some(new())),
            Kind::Delete | Kind::LowDelete => (&[b"old"], None),
        };
        for &row in rows {
            let shown = after.get_current(key(row)).await.unwrap();
            assert_eq!(shown, value, "{kind:?}: {row:?}");
        }
    }
}
