//! Stops a pessimistic read between the check that picked a row and the lock
//! on it, so a test can change the row exactly there.

use std::sync::{Arc, OnceLock};

use shamir_types::types::record_id::RecordId;
use tokio::sync::Barrier;

/// The read meets the test twice on `barrier`, for its first row only: once
/// when it stops, once to go on.
pub(crate) struct ReadLockPause {
    pub(crate) barrier: Barrier,
    pub(crate) row: OnceLock<RecordId>,
}

tokio::task_local! {
    /// Set by a test around the read it wants stopped.
    pub(crate) static READ_LOCK_PAUSE: Arc<ReadLockPause>;
}

pub(crate) async fn pause_before_lock(id: RecordId) {
    let Ok(pause) = READ_LOCK_PAUSE.try_with(Arc::clone) else {
        return;
    };
    if pause.row.set(id).is_ok() {
        pause.barrier.wait().await;
        pause.barrier.wait().await;
    }
}
