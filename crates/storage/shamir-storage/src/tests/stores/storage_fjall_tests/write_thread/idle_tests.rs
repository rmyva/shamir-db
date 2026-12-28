//! A store's write thread ends when idle and comes back with the next job
//! (#2552). A zero idle time ends it as soon as its queue is empty.

use super::worker::{EndPoint, WorkerSettings, WriteJob};
use super::{write_worker_test_seam, FjallRepo, FjallStore};
use crate::error::DbError;
use crate::types::{KvOp, RecordKey, Repo, Store};
use bytes::Bytes;
use fjall::{Database, KeyspaceCreateOptions};
use futures::executor::block_on;
use futures::StreamExt;
use std::sync::Arc;
use std::time::Duration;

fn settings(idle: Duration) -> WorkerSettings {
    WorkerSettings {
        idle,
        ..WorkerSettings::default()
    }
}

fn open(db: &Arc<Database>, name: &str, settings: &WorkerSettings) -> FjallStore {
    FjallStore {
        keyspace: db.keyspace(name, KeyspaceCreateOptions::default).unwrap(),
        db: db.clone(),
        worker: std::sync::OnceLock::new(),
        worker_settings: settings.clone(),
    }
}

fn database(dir: &tempfile::TempDir) -> Arc<Database> {
    Arc::new(Database::builder(dir.path()).open().unwrap())
}

async fn no_threads(settings: &WorkerSettings) {
    settings
        .probe
        .threads
        .subscribe()
        .wait_for(|t| t.live == 0)
        .await
        .unwrap();
}

/// Holds the store's thread; dropping the result releases it.
async fn park(store: &FjallStore) -> std::sync::mpsc::Sender<()> {
    let (release_tx, release) = std::sync::mpsc::channel();
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let worker = store.worker();
    assert!(worker
        .sender()
        .send(WriteJob::Park { entered, release })
        .await
        .is_ok());
    worker.ensure_thread();
    entered_rx.await.unwrap();
    release_tx
}

fn put(key: &'static [u8]) -> Vec<KvOp> {
    vec![KvOp::Set(
        RecordKey::from_slice(key),
        Bytes::from_static(b"v"),
    )]
}

async fn count(store: &dyn Store) -> usize {
    let mut stream = store.iter_stream(64);
    let mut n = 0;
    while let Some(batch) = stream.next().await {
        n += batch.unwrap().len();
    }
    n
}

#[tokio::test]
async fn idle_stores_hold_no_thread_and_write_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = FjallRepo::new(dir.path()).unwrap();
    repo.worker_settings = settings(Duration::ZERO);
    let settings = repo.worker_settings.clone();
    let mut stores = Vec::new();
    for i in 0..32 {
        stores.push(repo.store_get(format!("s{i}")).await.unwrap());
    }
    for store in &stores {
        store.insert(Bytes::from_static(b"v")).await.unwrap();
        store.transact(put(b"k")).await.unwrap();
    }
    no_threads(&settings).await;
    let before = settings.probe.threads.borrow().started;
    assert!(before >= stores.len());

    stores[0].insert(Bytes::from_static(b"w")).await.unwrap();
    assert!(settings.probe.threads.borrow().started > before);
    assert_eq!(count(stores[0].as_ref()).await, 3);
    no_threads(&settings).await;
}

#[tokio::test]
async fn a_store_that_keeps_writing_keeps_its_thread() {
    let dir = tempfile::tempdir().unwrap();
    let settings = WorkerSettings::default();
    let store = open(&database(&dir), "busy", &settings);
    for _ in 0..3 {
        store.insert(Bytes::from_static(b"v")).await.unwrap();
    }
    let threads = *settings.probe.threads.borrow();
    assert_eq!((threads.live, threads.started), (1, 1));
}

/// A job sent while the thread is ending, before and after its last look at
/// the queue. The pause is released only after `submit` has PUBLISHED the
/// late job (`permit.send`, #2712): reserved capacity alone means the job
/// may not exist yet, and a resumed `Deciding` thread would see an empty
/// queue and end without ever running the `Ok(job)` branch.
#[test]
fn a_job_sent_while_the_thread_ends_is_answered() {
    for (point, threads_needed) in [(EndPoint::Deciding, 1), (EndPoint::Decided, 2)] {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings(Duration::ZERO);
        let store = open(&database(&dir), "ending", &settings);
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        *settings.probe.pause.lock() = Some((point, entered_tx, release_rx));

        block_on(store.insert(Bytes::from_static(b"first"))).unwrap();
        entered.recv().unwrap();
        std::thread::scope(|scope| {
            // The signal is armed on the LATE thread (thread-local, so no
            // parallel test can fire it) and its receiver handed back here.
            let (deliver, delivered) = std::sync::mpsc::channel();
            let store = &store;
            let late = scope.spawn(move || {
                let (_guard, published) = write_worker_test_seam::arm_job_published_signal();
                deliver.send(published).unwrap();
                block_on(store.insert(Bytes::from_static(b"late")))
            });
            let published = delivered.recv().unwrap();
            let got = published.blocking_recv();
            // Release even on an early `late` exit: never leave the worker
            // thread parked past the end of the scope.
            release.send(()).unwrap();
            got.expect("late submit published its job before release");
            late.join().unwrap().unwrap();
        });
        let started = settings.probe.threads.borrow().started;
        assert!(started >= threads_needed, "{started} threads started");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_racing_with_the_end_are_all_answered() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(Duration::ZERO);
    let store = Arc::new(open(&database(&dir), "racing", &settings));
    let writers: Vec<_> = (0..8)
        .map(|_| {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                for _ in 0..200 {
                    store.insert(Bytes::from_static(b"v")).await.unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap();
    }
    assert_eq!(count(store.as_ref()).await, 1600);
    no_threads(&settings).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_handle_releases_the_files_after_the_queued_writes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let probe = repo.release_probe();
    let settings = repo.worker_settings.clone();
    let a = open(&repo.db, "a", &settings);
    let b = open(&repo.db, "b", &settings);
    let release = park(&a).await;
    {
        let mut queued = a.transact(put(b"one"));
        assert!(futures::poll!(&mut queued).is_pending());
    }
    b.transact(put(b"two")).await.unwrap();
    drop(release);
    drop(repo);
    drop(a);
    assert!(
        probe.upgrade().is_some(),
        "a store still holds the database"
    );
    drop(b);
    assert!(probe.upgrade().is_none(), "both threads were joined");

    let repo = FjallRepo::new(dir.path()).expect("files released");
    for name in ["a", "b"] {
        let store = repo.store_get(name).await.unwrap();
        assert_eq!(count(store.as_ref()).await, 1);
    }
}

#[tokio::test]
async fn an_ended_thread_holds_no_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = FjallRepo::new(dir.path()).unwrap();
    repo.worker_settings = settings(Duration::ZERO);
    let settings = repo.worker_settings.clone();
    let probe = repo.release_probe();
    let store = repo.store_get("a").await.unwrap();
    store.insert(Bytes::from_static(b"v")).await.unwrap();
    no_threads(&settings).await;
    drop(store);
    drop(repo);
    assert!(probe.upgrade().is_none());
    FjallRepo::new(dir.path()).expect("files released");
}

#[tokio::test]
async fn deleting_a_store_with_queued_writes_leaves_the_others_writing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let settings = repo.worker_settings.clone();
    let doomed = open(&repo.db, "doomed", &settings);
    let survivor = open(&repo.db, "survivor", &settings);
    let release = park(&doomed).await;

    let mut queued = doomed.insert(Bytes::from_static(b"v"));
    assert!(futures::poll!(&mut queued).is_pending());
    assert!(repo.store_delete("doomed").await.unwrap());
    survivor.insert(Bytes::from_static(b"v")).await.unwrap();
    drop(release);

    assert!(matches!(queued.await, Err(DbError::Storage(_))));
    assert_eq!(count(&survivor).await, 1);
}

/// Waiting writes enter a full queue in the order they arrived.
#[tokio::test]
async fn full_queue_admits_in_arrival_order() {
    let order =
        crate::storage_fjall::write_worker_test_seam::admission_order_of_a_full_queue().await;
    assert_eq!(order, [1, 2, 3]);
}
