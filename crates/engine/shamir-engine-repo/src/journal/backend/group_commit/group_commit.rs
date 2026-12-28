use std::future::Future;
use std::sync::Arc;
use tokio::sync::{oneshot, watch, Mutex};

use futures::FutureExt;
use shamir_storage::error::{DbError, DbResult};

const LEADER_LOST: &str = "group-commit leader task lost";

/// Batches concurrent durability flushes so the underlying flush+fsync runs
/// once per group, not once per caller — without weakening durability: every
/// caller returns only after a flush that BEGAN after it registered, so its
/// already-buffered writes are persisted.
#[derive(Default)]
pub struct GroupCommit {
    state: Mutex<GcState>,
}

#[derive(Default)]
struct GcState {
    /// Receiver of the current leader's lifetime watch. `Some` while a
    /// leader is elected; the matching sender lives in the leader task, so
    /// `has_changed().is_err()` means the leader task was DESTROYED
    /// (runtime shutdown, `abort()`, a panic outside the `catch_unwind`
    /// guard) without releasing leadership.
    leader: Option<watch::Receiver<()>>,
    waiters: Vec<oneshot::Sender<Result<(), String>>>,
}

impl GroupCommit {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `flush` (the per-repo flush+fsync) under group-commit batching.
    /// `flush` may be invoked multiple times (one per batch round) but NEVER
    /// concurrently. Concurrent callers piling up during a flush are served by
    /// the next single flush.
    ///
    /// **Cancellation safety (audit §2.1, top-5 #5):** the leader loop runs
    /// in a detached `tokio::task` spawned here, NOT inline on the caller's
    /// task. If the caller's future is dropped, only THIS caller's wait on
    /// its `oneshot` is abandoned — the spawned leader task keeps running.
    ///
    /// **Leader destruction:** if the leader TASK itself dies, its lifetime
    /// watch sender drops, closing the channel. A caller waiting on the dead
    /// leader gets an error (the interrupted flush's durability outcome is
    /// unknown — never a fake success); the next `run()` on the same
    /// `Arc<GroupCommit>` clears the stale entry under the state lock and
    /// elects a fresh leader — never a parallel flush, and no hang.
    ///
    /// Requires `self: Arc<Self>` and a `'static + Send` `flush` so the
    /// spawned task owns them without borrowing the caller's task.
    pub async fn run<F, Fut>(self: Arc<Self>, flush: F) -> DbResult<()>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = DbResult<()>> + Send + 'static,
    {
        let (mut rx, mut death, elected) = self.register().await;
        if let Some(lifetime) = elected {
            tokio::spawn(leader_loop(Arc::clone(&self), flush, lifetime));
        }

        // Reply first; the leader's lifetime watch is the death signal.
        tokio::select! {
            biased;
            res = &mut rx => recv_res(res),
            _ = death.changed() => match rx.try_recv() {
                Ok(inner) => recv_inner(inner),
                Err(_) => Err(DbError::Internal(LEADER_LOST.into())),
            },
        }
    }

    /// Register under the state lock: fail and clear a destroyed leader's
    /// stale entry first, then either join the live leader or elect this
    /// caller (returning the lifetime sender it must move into the leader
    /// task, BEFORE the spawn, so every exit path closes the watch).
    async fn register(
        &self,
    ) -> (
        oneshot::Receiver<Result<(), String>>,
        watch::Receiver<()>,
        Option<watch::Sender<()>>,
    ) {
        let mut s = self.state.lock().await;
        if s.leader
            .as_ref()
            .is_some_and(|leader| leader.has_changed().is_err())
        {
            for w in std::mem::take(&mut s.waiters) {
                let _ = w.send(Err(LEADER_LOST.to_string()));
            }
            s.leader = None;
        }
        let (tx, rx) = oneshot::channel();
        s.waiters.push(tx);
        match &s.leader {
            Some(leader) => (rx, leader.clone(), None),
            None => {
                let (lifetime, death) = watch::channel(());
                s.leader = Some(death.clone());
                (rx, death, Some(lifetime))
            }
        }
    }

    /// Test-only: whether a live leader is currently elected.
    #[cfg(test)]
    pub async fn is_leader_busy(&self) -> bool {
        self.state
            .lock()
            .await
            .leader
            .as_ref()
            .is_some_and(|leader| leader.has_changed().is_ok())
    }
}

/// Extract a human-readable message from a caught panic payload. Panics
/// raised via `panic!("...")` / `.expect("...")` carry `&str` or `String`;
/// anything else (a custom payload type) falls back to a fixed label.
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// The leader loop body, factored out so it can be `tokio::spawn`'d as a
/// detached task. Flushes for the current batch, then for any newcomers that
/// arrived during the flush, until no waiters remain — then clears
/// leadership (`leader = None`) under the same lock as the empty
/// observation so a late pusher is either seen by us or wins leadership
/// itself (never stranded). `_lifetime` keeps the leader's watch open for
/// exactly the task's duration: dropping it (any exit path) closes the
/// channel — the destruction signal.
async fn leader_loop<F, Fut>(this: Arc<GroupCommit>, flush: F, _lifetime: watch::Sender<()>)
where
    F: Fn() -> Fut,
    Fut: Future<Output = DbResult<()>>,
{
    loop {
        let batch: Vec<_> = {
            let mut s = this.state.lock().await;
            std::mem::take(&mut s.waiters)
        };

        // Panic-safety: a panic inside `flush()` is converted into an `Err`
        // so waiters get a real error and the loop releases leadership
        // normally. A panic that escapes this guard (or task destruction) is
        // detected by the closed lifetime watch instead.
        let res: DbResult<()> = match std::panic::AssertUnwindSafe(async { flush().await })
            .catch_unwind()
            .await
        {
            Ok(inner) => inner,
            Err(payload) => {
                let msg = panic_payload_message(&payload);
                log::error!("group-commit flush() panicked: {msg}");
                Err(DbError::Internal(format!(
                    "group-commit flush panicked: {msg}"
                )))
            }
        };
        let err_msg = res.as_ref().err().map(|e| e.to_string());

        for w in batch {
            let _ = w.send(match &err_msg {
                Some(m) => Err(m.clone()),
                None => Ok(()),
            });
        }

        let mut s = this.state.lock().await;
        if s.waiters.is_empty() {
            s.leader = None;
            break;
        }
        // else: keep leadership, loop to flush for the newcomers.
    }
}

fn recv_inner(inner: Result<(), String>) -> DbResult<()> {
    inner.map_err(DbError::Internal)
}

fn recv_res(res: Result<Result<(), String>, oneshot::error::RecvError>) -> DbResult<()> {
    match res {
        Ok(inner) => recv_inner(inner),
        Err(_) => Err(DbError::Internal("group-commit flush task dropped".into())),
    }
}
