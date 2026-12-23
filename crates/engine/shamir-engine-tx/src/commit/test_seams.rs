//! Test seams held by `RepoCore` and armed by the facade's tests.

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use shamir_storage::error::{DbError, DbResult};
use tokio::sync::Notify;

/// Per-repo, one-shot hooks: no global arm windows shared by parallel tests.
#[derive(Default)]
pub struct JournalPublishHook {
    pub broadcast_armed: AtomicBool,
    pub init_failures: AtomicU64,
    pub init_snapshot_armed: AtomicBool,
    pub reached: Notify,
    pub resume: Notify,
}

/// Per-instance, one-shot setup seam; Notify has one waiter per direction.
/// `notify_one` stores a permit even if the receiver has not polled yet.
pub struct TableInitHook {
    pub entered: Notify,
    pub resume: Notify,
    fail: bool,
}

impl TableInitHook {
    pub fn new(fail: bool) -> Arc<Self> {
        Arc::new(Self {
            entered: Notify::new(),
            resume: Notify::new(),
            fail,
        })
    }

    pub(crate) async fn run(&self) -> DbResult<()> {
        if self.fail {
            return Err(DbError::Internal("B09 injected setup failure".into()));
        }
        self.entered.notify_one();
        self.resume.notified().await;
        Ok(())
    }
}
