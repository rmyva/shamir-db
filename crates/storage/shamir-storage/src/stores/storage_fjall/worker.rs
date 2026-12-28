use crate::error::{DbError, DbResult};
use crate::types::{KvOp, RecordKey};
use bytes::Bytes;
use fjall::{Database, Keyspace};
use parking_lot::{Mutex, MutexGuard};
use shamir_types::types::record_id::RecordId;
use std::io;
use std::sync::atomic::{fence, AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::{mpsc, oneshot};
use tokio::task;

#[cfg(test)]
use super::write_worker_test_seam;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
#[cfg(test)]
use tokio::sync::watch;

// ============================================================================
// Write worker (task #536) — at most one OS thread per FjallStore that
// serializes point-writes with NO embedded read (insert / transact) submitted
// against this store. The thread ends when idle (#2552).
//
// Why a thread per store and not one per Database: fjall sleeps inside a write
// while a keyspace is throttled, so on a shared thread a bulk-loaded store
// makes its neighbours wait for seconds.
//
// Why writes but NOT reads: fjall's `Keyspace::insert`/`remove` each acquire
// the per-Database journal-writer `Mutex` (`journal.get_writer()`) for the
// full duration of the op (verified against fjall 3.1.6
// `src/keyspace/mod.rs`), so every write in a Database ALREADY serializes on
// one mutex regardless of the calling thread — routing them onto one worker
// loses NO parallelism. Reads, by contrast, clone an immutable snapshot under
// a brief shared lock and then proceed lock-free, so many threads read a hot
// keyspace truly in parallel; funnelling reads through one worker would cap a
// hot table's read throughput at a single thread's serial rate. Reads
// therefore stay on the existing per-op `spawn_blocking` path, untouched.
// See `docs/dev-artifacts/design/fjall-worker-loop-524-findings.md` for the full analysis.
//
// Why `set`/`remove` are NOT routed here (measured, not assumed): both embed
// a `contains_key` READ (to derive the `Store` trait's `bool` "existed"
// return) before their write. Benched under 8×-cache-size cold data + 32-way
// fan-out (`benches/storage_fjall_write_worker.rs`): routing `set` through
// this worker regressed it ~1.45× (1,124,693 -> 1,630,982 ns/op) — the
// embedded cold `contains_key` reads, previously overlapped across the
// `spawn_blocking` pool, got serialized onto one thread, exactly the
// read-parallelism hazard `docs/dev-artifacts/design/fjall-worker-loop-524-findings.md`
// warned about, just resurfacing through the read embedded inside a write op
// instead of a bare read op. `insert` has no such embedded read (the id is
// freshly generated, no pre-check) and benched ~1.7× faster
// (1,113,187 -> 663,637 ns/op); `transact` shares that no-embedded-read shape.
// So `set`/`remove` stay on `spawn_blocking`, unchanged from before this task.
// ============================================================================

/// A unit of write work submitted to the [`WriteWorker`]. Each variant
/// carries the op parameters plus a oneshot sender the worker uses to return
/// the result to the awaiting async caller.
///
/// Deliberately does NOT include `set`/`remove` — see the module comment
/// above for the measured reason they stay on `spawn_blocking` instead.
pub(super) enum WriteJob {
    /// `insert(value)` — generates a fresh key on the worker, returns it.
    Insert {
        value: Bytes,
        reply: oneshot::Sender<DbResult<RecordKey>>,
    },
    /// `transact(ops)` — mixed-op batch.
    Transact {
        ops: Vec<KvOp>,
        reply: oneshot::Sender<DbResult<()>>,
    },
    /// Holds the thread until `release` is sent or dropped.
    #[cfg(test)]
    Park {
        entered: oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    },
}

/// Bound chosen well above realistic in-flight write fan-out.
pub(super) const QUEUE_DEPTH: usize = 1024;

/// A write thread ends after this long without a job.
const IDLE_BEFORE_END: Duration = Duration::from_secs(10);

/// What the repository hands to the write worker of each of its stores.
#[derive(Clone)]
pub(super) struct WorkerSettings {
    pub(super) idle: Duration,
    #[cfg(test)]
    pub(super) probe: Arc<ThreadProbe>,
}

impl Default for WorkerSettings {
    fn default() -> Self {
        Self {
            idle: IDLE_BEFORE_END,
            #[cfg(test)]
            probe: Arc::default(),
        }
    }
}

/// cfg(test): write threads of one repository, and seams into their life.
#[cfg(test)]
pub(super) struct ThreadProbe {
    pub(super) threads: watch::Sender<Threads>,
    /// Thread starts still to be refused.
    pub(super) fail_spawns: AtomicUsize,
    /// Hold the next ending thread at this point: `(point, entered, release)`.
    pub(super) pause: Mutex<Option<Pause>>,
}

#[cfg(test)]
pub(super) type Pause = (
    EndPoint,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[cfg(test)]
#[derive(Clone, Copy, Default)]
pub(super) struct Threads {
    pub(super) live: usize,
    pub(super) started: usize,
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq)]
pub(super) enum EndPoint {
    /// Marked as not running, queue not yet looked at.
    Deciding,
    /// Queue seen empty, the lock still held.
    Decided,
}

#[cfg(test)]
impl Default for ThreadProbe {
    fn default() -> Self {
        Self {
            threads: watch::channel(Threads::default()).0,
            fail_spawns: AtomicUsize::new(0),
            pause: Mutex::new(None),
        }
    }
}

#[cfg(test)]
impl ThreadProbe {
    fn reach(&self, point: EndPoint) {
        let pause = {
            let mut armed = self.pause.lock();
            armed.take_if(|(at, _, _)| *at == point)
        };
        if let Some((_, entered, release)) = pause {
            let _ = entered.send(());
            let _ = release.recv();
        }
    }
}

/// Owned by the slot while no thread runs, by the thread while one does.
struct Slot {
    queue: Option<mpsc::Receiver<WriteJob>>,
    handle: Option<JoinHandle<()>>,
}

struct Shared {
    /// Contention model: taken when a thread starts or ends, at most once per
    /// idle period of a store; never per job, never across `.await`.
    slot: Mutex<Slot>,
    /// Written under `slot`, read without it.
    running: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock()
    }
}

#[derive(Debug)]
struct WorkerStartError(Arc<io::Error>);

impl std::fmt::Display for WorkerStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for WorkerStartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The write queue of one [`FjallStore`] and the thread that drains it. The
/// queue lives as long as the store; the thread comes and goes.
///
/// No job is lost when a thread ends, by this argument. A submitter sends,
/// fences, then reads `running`. An ending thread, holding `slot`, clears
/// `running`, fences, then looks at the queue. With the two fences either the
/// submitter reads `false`, or the thread sees the job and stays. A submitter
/// that read `false` takes `slot`, so it comes after the thread has either
/// stayed (`running` is `true` again) or returned the queue, and then starts a
/// new thread. There is one queue for the life of the store, so jobs keep their
/// admission order over a restart.
///
/// A thread releases the keyspace and database before it gives up `slot` at its
/// end, and never holds the store, so it cannot join itself.
pub(super) struct WriteWorker {
    /// `Option` so `Drop` can close the queue BEFORE joining the thread.
    tx: Option<mpsc::Sender<WriteJob>>,
    shared: Arc<Shared>,
    keyspace: Keyspace,
    db: Arc<Database>,
    settings: WorkerSettings,
}

impl WriteWorker {
    /// Starts no thread. The queue is bounded so a burst of submitters applies
    /// backpressure; waiting submitters are admitted first come, first served.
    pub(super) fn new(keyspace: Keyspace, db: Arc<Database>, settings: WorkerSettings) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        Self {
            tx: Some(tx),
            shared: Arc::new(Shared {
                slot: Mutex::new(Slot {
                    queue: Some(rx),
                    handle: None,
                }),
                running: AtomicBool::new(false),
            }),
            keyspace,
            db,
            settings,
        }
    }

    /// The live sender. `tx` is only ever `None` inside `Drop`, so this never
    /// panics in practice.
    pub(super) fn sender(&self) -> &mpsc::Sender<WriteJob> {
        self.tx
            .as_ref()
            .expect("fjall write worker sender used after drop")
    }

    /// Call after every send: starts a thread unless one is running. If none
    /// can be started, every queued job is answered with the error and not
    /// executed; the next job tries again.
    pub(super) fn ensure_thread(&self) {
        fence(Ordering::SeqCst);
        if self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        let mut slot = self.shared.lock();
        if self.shared.running.load(Ordering::SeqCst) {
            return;
        }
        match self.spawn() {
            Ok(handle) => {
                // A replaced handle belongs to a thread that holds nothing.
                slot.handle = Some(handle);
                self.shared.running.store(true, Ordering::SeqCst);
            }
            Err(error) => {
                let error = Arc::new(error);
                if let Some(queue) = slot.queue.as_mut() {
                    for _ in 0..queue.len() {
                        let Ok(job) = queue.try_recv() else { break };
                        job.fail(DbError::Io(io::Error::new(
                            error.kind(),
                            WorkerStartError(Arc::clone(&error)),
                        )));
                    }
                }
            }
        }
    }

    fn spawn(&self) -> io::Result<JoinHandle<()>> {
        #[cfg(test)]
        if self
            .settings
            .probe
            .fail_spawns
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "injected spawn failure",
            ));
        }
        let shared = Arc::clone(&self.shared);
        let keyspace = self.keyspace.clone();
        let db = Arc::clone(&self.db);
        let settings = self.settings.clone();
        // Counted before the start so that the thread's own decrement follows.
        #[cfg(test)]
        settings.probe.threads.send_modify(|t| t.live += 1);
        let spawned = std::thread::Builder::new()
            .name("fjall-write-worker".to_string())
            .spawn(move || Self::run(shared, keyspace, db, settings));
        #[cfg(test)]
        self.settings.probe.threads.send_modify(|t| match &spawned {
            Ok(_) => t.started += 1,
            Err(_) => t.live -= 1,
        });
        spawned
    }

    /// The drain loop. Ends when the queue is closed and empty, or after
    /// `idle` without a job. A dropped reply receiver is ignored.
    fn run(shared: Arc<Shared>, keyspace: Keyspace, db: Arc<Database>, settings: WorkerSettings) {
        // Blocks until the starter has marked the thread as running.
        let Some(mut queue) = shared.lock().queue.take() else {
            return;
        };
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut end_at = None;
        loop {
            let job = match queue.poll_recv(&mut cx) {
                Poll::Ready(Some(job)) => job,
                Poll::Ready(None) => break,
                Poll::Pending => {
                    // The clock is read only when there is nothing to do.
                    let now = Instant::now();
                    let at = *end_at.get_or_insert(now + settings.idle);
                    if now < at {
                        std::thread::park_timeout(at - now);
                        continue;
                    }
                    let mut slot = shared.lock();
                    shared.running.store(false, Ordering::SeqCst);
                    fence(Ordering::SeqCst);
                    #[cfg(test)]
                    settings.probe.reach(EndPoint::Deciding);
                    match queue.try_recv() {
                        Ok(job) => {
                            shared.running.store(true, Ordering::SeqCst);
                            job
                        }
                        Err(_) => {
                            #[cfg(test)]
                            settings.probe.reach(EndPoint::Decided);
                            drop((keyspace, db));
                            slot.queue = Some(queue);
                            #[cfg(test)]
                            settings.probe.threads.send_modify(|t| t.live -= 1);
                            return;
                        }
                    }
                }
            };
            end_at = None;
            match job {
                WriteJob::Insert { value, reply } => {
                    let _ = reply.send(exec_insert(&keyspace, value));
                }
                WriteJob::Transact { ops, reply } => {
                    let _ = reply.send(exec_transact(&db, &keyspace, ops));
                }
                #[cfg(test)]
                WriteJob::Park { entered, release } => {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
            }
        }
        drop((keyspace, db));
        #[cfg(test)]
        settings.probe.threads.send_modify(|t| t.live -= 1);
    }
}

impl WriteJob {
    fn fail(self, error: DbError) {
        match self {
            WriteJob::Insert { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            WriteJob::Transact { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            #[cfg(test)]
            WriteJob::Park { .. } => {}
        }
    }
}

/// Submit a job and await its oneshot reply. `admitted` runs right after the
/// job is queued, with no `.await` between.
///
/// Worker-gone (closed channel) and dropped-reply failures map onto
/// `DbError::Internal`, matching the old `spawn_blocking` path's
/// `JoinError → DbError::Internal` mapping so error shapes are unchanged.
///
/// RV-STORAGE-9E9A0A71: admission never blocks the executing runtime thread —
/// a full queue parks this TASK in the channel's FIFO wait list.
pub(super) async fn submit<T>(
    tx: &mpsc::Sender<WriteJob>,
    admitted: impl FnOnce(),
    build: impl FnOnce(oneshot::Sender<DbResult<T>>) -> WriteJob,
) -> DbResult<T> {
    let closed =
        || DbError::Internal("fjall write worker channel closed (worker thread gone)".to_string());
    let permit = match tx.try_reserve() {
        Ok(permit) => permit,
        Err(mpsc::error::TrySendError::Closed(())) => return Err(closed()),
        Err(mpsc::error::TrySendError::Full(())) => {
            #[cfg(test)]
            write_worker_test_seam::notify_submit_full_for_tests();
            tx.reserve().await.map_err(|_| closed())?
        }
    };
    let (reply_tx, reply_rx) = oneshot::channel();
    permit.send(build(reply_tx));
    #[cfg(test)]
    write_worker_test_seam::notify_job_published_for_tests();
    admitted();
    match reply_rx.await {
        Ok(result) => result,
        Err(_) => Err(DbError::Internal(
            "fjall write worker dropped reply (worker thread gone)".to_string(),
        )),
    }
}

impl Drop for WriteWorker {
    fn drop(&mut self) {
        // Close the queue FIRST so a running thread drains it and exits.
        drop(self.tx.take());
        let handle = self.shared.lock().handle.take();
        if let Some(handle) = handle {
            // A panic inside the worker would surface here as an `Err`; ignore
            // it rather than double-panic during unwind.
            join_off_the_runtime(handle);
        }
    }
}

/// Join a thread that may still be writing. A multi-thread runtime first hands
/// this worker's other tasks to another thread.
pub(super) fn join_off_the_runtime(handle: JoinHandle<()>) {
    let on_worker =
        Handle::try_current().is_ok_and(|rt| rt.runtime_flavor() == RuntimeFlavor::MultiThread);
    let join = move || {
        let _ = handle.join();
    };
    if on_worker {
        task::block_in_place(join);
    } else {
        join();
    }
}

/// Execute `insert` synchronously on the worker thread. Mirrors the exact
/// logic the old per-op `spawn_blocking` closure ran.
fn exec_insert(keyspace: &Keyspace, value: Bytes) -> DbResult<RecordKey> {
    // RecordId::new uses a timestamp and 64-bit Xoshiro random tail; see
    // the canonical RecordId type. No collision probe is made: uniqueness is
    // probabilistic and a collision overwrites the existing value. Under an
    // equal-timestamp, independent uniform-tail model, a pair collides with
    // probability 2^-64; this is not a uniform random 128-bit identifier.
    let id = RecordId::new();
    let key = RecordKey::from_slice(id.as_bytes());
    keyspace
        .insert(&key[..], &*value)
        .map_err(|e| DbError::Storage(e.to_string()))?;
    Ok(key)
}

/// Execute `transact` synchronously on the worker thread — native atomic
/// `OwnedWriteBatch` commit.
///
/// RV-STORAGE-EC3A171B: fjall < 3.1.7 discarded `journal_writer.write_batch`'s
/// Result inside `WriteBatch::commit`, so a batch could be acknowledged with
/// an incomplete journal suffix. fjall >= 3.1.7 propagates the error and
/// poisons the database; the locked version is pinned by
/// `journal_error_lock_tests` so a lockfile downgrade fails CI.
fn exec_transact(db: &Arc<Database>, keyspace: &Keyspace, ops: Vec<KvOp>) -> DbResult<()> {
    let mut batch = db.batch();
    for op in ops {
        match op {
            KvOp::Set(k, v) => batch.insert(keyspace, k.as_ref(), v.as_ref()),
            KvOp::Remove(k) => batch.remove(keyspace, k.as_ref()),
        }
    }
    batch
        .commit()
        .map_err(|e| DbError::Storage(format!("Fjall batch commit: {}", e)))?;
    Ok(())
}
