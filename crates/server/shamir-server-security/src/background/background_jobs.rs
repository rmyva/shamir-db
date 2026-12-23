use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::job_kind::JobKind;
use super::unsettled_jobs::UnsettledJobs;

/// Top bit of `state`: new jobs are refused.
const CLOSED: usize = 1 << (usize::BITS - 1);

/// Lock-free registry of running jobs. A job holds one [`JobGuard`] until the
/// job itself ends, not merely until its caller stops waiting for it.
#[derive(Debug, Default)]
pub struct BackgroundJobs {
    /// The admission latch and the live job count in one word, so no new job
    /// is admitted once `close` returned.
    state: AtomicUsize,
    by_kind: [AtomicUsize; JobKind::ALL.len()],
    ended: Notify,
}

impl BackgroundJobs {
    /// Admit a new job; `None` once [`Self::close`] ran.
    pub fn try_start(self: &Arc<Self>, kind: JobKind) -> Option<JobGuard> {
        // The kind is counted first, so a live job always has a name.
        self.by_kind[kind as usize].fetch_add(1, Ordering::AcqRel);
        let admitted = self
            .state
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state & CLOSED == 0).then_some(state + 1)
            })
            .is_ok();
        if !admitted {
            self.by_kind[kind as usize].fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(JobGuard {
            jobs: Arc::clone(self),
            kind,
        })
    }

    /// Count a job that finishes work already accepted: admitted also after
    /// [`Self::close`], because refusing it would drop that work.
    pub fn start_cleanup(self: &Arc<Self>, kind: JobKind) -> JobGuard {
        self.by_kind[kind as usize].fetch_add(1, Ordering::AcqRel);
        self.state.fetch_add(1, Ordering::AcqRel);
        JobGuard {
            jobs: Arc::clone(self),
            kind,
        }
    }

    /// Refuse every later [`Self::try_start`]. Idempotent.
    pub fn close(&self) {
        self.state.fetch_or(CLOSED, Ordering::AcqRel);
    }

    /// How many jobs are running.
    pub fn live(&self) -> usize {
        self.state.load(Ordering::Acquire) & !CLOSED
    }

    /// Wait until no job is running, at most until `deadline`.
    ///
    /// cancel-safe: yes, only the wait is abandoned.
    pub async fn settle(&self, deadline: Instant) -> Result<(), UnsettledJobs> {
        let idle = async {
            loop {
                let ended = self.ended.notified();
                tokio::pin!(ended);
                ended.as_mut().enable();
                if self.live() == 0 {
                    return;
                }
                ended.await;
            }
        };
        if tokio::time::timeout_at(deadline, idle).await.is_ok() {
            return Ok(());
        }
        let kinds = JobKind::ALL
            .into_iter()
            .map(|kind| (kind, self.by_kind[kind as usize].load(Ordering::Acquire)))
            .filter(|(_, count)| *count > 0)
            .collect();
        if self.live() == 0 {
            return Ok(());
        }
        Err(UnsettledJobs { kinds })
    }
}

/// One running job; dropping it (also while unwinding) reports the end.
#[derive(Debug)]
pub struct JobGuard {
    jobs: Arc<BackgroundJobs>,
    kind: JobKind,
}

impl JobGuard {
    /// `job` with this guard released only after `job` and everything it
    /// captured are gone.
    pub fn cover_blocking<T, F: FnOnce() -> T>(self, job: F) -> impl FnOnce() -> T {
        move || {
            let output = job();
            drop(self);
            output
        }
    }

    /// The async form of [`Self::cover_blocking`].
    pub async fn cover<F: Future>(self, job: F) -> F::Output {
        let output = job.await;
        drop(self);
        output
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        let before = self.jobs.state.fetch_sub(1, Ordering::AcqRel);
        self.jobs.by_kind[self.kind as usize].fetch_sub(1, Ordering::AcqRel);
        if before & !CLOSED == 1 {
            self.jobs.ended.notify_waiters();
        }
    }
}
