//! #2836 — the new field names of a direct write are on disk before its row is:
//! no WAL entry carries them.

use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;

use async_trait::async_trait;
use bytes::Bytes;
use futures::future::join_all;
use futures::{poll, Stream};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::Notify;

use crate::tests::write::direct_writes::ScoreTable;
use crate::InternerManager;

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// What the store of the names refuses.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
enum Refused {
    Nothing,
    Write,
    Flush,
}

#[derive(Default)]
struct NameStore {
    inner: Arc<InMemoryStore>,
    refused: AtomicU8,
    flushes: AtomicUsize,
    held: Arc<HeldWrite>,
}

/// A write that waits inside the store.
#[derive(Default)]
struct HeldWrite {
    next: AtomicBool,
    reached: Notify,
    go: Notify,
    landed: Notify,
}

impl NameStore {
    fn refuse(&self, what: Refused) {
        self.refused.store(what as u8, Ordering::Release);
    }

    fn check(&self, what: Refused) -> DbResult<()> {
        if self.refused.load(Ordering::Acquire) == what as u8 {
            return Err(DbError::Storage(format!("injected: {what:?}")));
        }
        Ok(())
    }

    fn flushes(&self) -> usize {
        self.flushes.load(Ordering::Acquire)
    }
}

#[async_trait]
impl Store for NameStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.check(Refused::Write)?;
        // Lets the other writers of the name come up to it.
        tokio::task::yield_now().await;
        if !self.held.next.swap(false, Ordering::AcqRel) {
            return self.inner.set(key, value).await;
        }
        // As on disk: the write goes on when its caller has gone.
        let (inner, held) = (Arc::clone(&self.inner), Arc::clone(&self.held));
        let write = tokio::spawn(async move {
            held.reached.notify_one();
            held.go.notified().await;
            let written = inner.set(key, value).await;
            held.landed.notify_one();
            written
        });
        write.await.unwrap()
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        self.inner.transact(ops).await
    }
    async fn flush(&self) -> DbResult<()> {
        self.check(Refused::Flush)?;
        self.flushes.fetch_add(1, Ordering::AcqRel);
        self.inner.flush().await
    }
    fn iter_stream(&self, batch_size: usize) -> Rows {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Rows {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

async fn scores() -> (Arc<NameStore>, ScoreTable) {
    let names = Arc::new(NameStore::default());
    let history = Arc::new(InMemoryStore::new());
    let scores = ScoreTable::over(history, Arc::clone(&names) as Arc<dyn Store>, 0).await;
    (names, scores)
}

/// A row with a field that nobody has named before.
async fn named(scores: &ScoreTable, name: &str) -> InnerValue {
    let interner = scores.table.interner().get().await.unwrap();
    let mut row = new_map();
    let key = interner.touch_ind(name).unwrap().into_key();
    row.insert(key, InnerValue::Int(7));
    InnerValue::Map(row)
}

#[derive(Clone, Copy, Debug)]
enum Way {
    Insert,
    Set,
    Batch,
}

async fn write(
    scores: &ScoreTable,
    way: Way,
    known: RecordId,
    value: &InnerValue,
) -> DbResult<RecordId> {
    match way {
        Way::Insert => scores.table.insert(value).await,
        Way::Set => scores.table.set(known, value).await.map(|_| known),
        Way::Batch => {
            let rows = scores
                .table
                .insert_many(std::slice::from_ref(value))
                .await?;
            Ok(rows[0])
        }
    }
}

/// Red while the names went to the store after the row, with the next drain
/// pass: the write was acknowledged, and a stop before that pass left a row
/// whose field had no name.
#[tokio::test]
async fn a_write_whose_name_cannot_be_stored_is_refused_whole() {
    for refused in [Refused::Write, Refused::Flush] {
        for way in [Way::Insert, Way::Set, Way::Batch] {
            let case = format!("{way:?} without {refused:?}");
            let (names, scores) = scores().await;
            let known = scores.insert(1).await;
            let issued = scores.gate.version_allocation_high_water_mark();
            let value = named(&scores, "fresh").await;

            names.refuse(refused);
            let answer = write(&scores, way, known, &value).await;
            assert!(matches!(answer, Err(DbError::Storage(_))), "{case}");
            names.refuse(Refused::Nothing);
            let now = scores.gate.version_allocation_high_water_mark();
            assert_eq!(now, issued, "{case}: no version for it");
            assert_eq!(scores.table.count().await.unwrap(), 1, "{case}");
            assert_eq!(scores.table.get(known).await.unwrap(), scores.row(1));
            assert_eq!(scores.posted(1).await, [known], "{case}");

            // The same name once more, and it is stored now.
            let id = write(&scores, way, known, &value).await.unwrap();
            assert_eq!(scores.table.get(id).await.unwrap(), value, "{case}");
            let reopened = InternerManager::new(Arc::clone(&names) as Arc<dyn Store>);
            let stored = reopened.get().await.unwrap().get_ind("fresh");
            assert!(stored.is_some(), "{case}");
        }
    }
}

/// Writers with the same new name pay one flush between them, writers without a
/// new name none.
#[tokio::test]
async fn a_new_name_is_stored_once() {
    let (names, scores) = scores().await;
    scores.insert(1).await;
    let before = names.flushes();
    let value = named(&scores, "fresh").await;
    let writes = (0..8).map(|_| scores.table.insert(&value));
    for written in join_all(writes).await {
        written.unwrap();
    }
    assert_eq!(names.flushes(), before + 1);
    scores.insert(2).await;
    assert_eq!(names.flushes(), before + 1);
}

/// The first insert is given up while its name is on the way to the disk, and a
/// second one comes with another name. Then the first write lands.
///
/// Red while the caller took the lock of the names away with it: the second
/// name went into the chunk that the first write was about to fill, and was gone
/// with it, although its row had been acknowledged.
#[tokio::test]
async fn a_write_that_is_given_up_takes_no_other_name_away() {
    let (names, scores) = scores().await;
    scores.insert(1).await;
    let value = named(&scores, "given_up").await;
    names.held.next.store(true, Ordering::Release);
    {
        let mut first = pin!(scores.table.insert(&value));
        tokio::select! {
            biased;
            done = first.as_mut() => panic!("the names were not stored: {done:?}"),
            () = names.held.reached.notified() => {}
        }
    }

    let value = named(&scores, "kept").await;
    let mut second = pin!(scores.table.insert(&value));
    let mut early = None;
    for _ in 0..64 {
        if let Poll::Ready(done) = poll!(second.as_mut()) {
            early = Some(done);
            break;
        }
        tokio::task::yield_now().await;
    }
    names.held.go.notify_one();
    names.held.landed.notified().await;
    let id = match early {
        Some(done) => done.unwrap(),
        None => second.await.unwrap(),
    };
    assert_eq!(scores.table.get(id).await.unwrap(), value);
    assert_eq!(
        scores.table.count().await.unwrap(),
        2,
        "the first left none"
    );

    let reopened = InternerManager::new(Arc::clone(&names) as Arc<dyn Store>);
    let stored = reopened.get().await.unwrap();
    for name in ["given_up", "kept"] {
        assert!(stored.get_ind(name).is_some(), "{name}");
    }
}
