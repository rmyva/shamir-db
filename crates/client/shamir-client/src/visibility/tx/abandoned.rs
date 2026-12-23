use std::sync::atomic::{AtomicUsize, Ordering};

use shamir_collections::THasher;
use shamir_query_types::wire::DbRequest;

use crate::Client;

/// Handles of transaction scopes dropped without commit or rollback. Drop
/// cannot await, so the client rolls them back before its next request.
#[derive(Default)]
pub(crate) struct AbandonedTransactions {
    /// Handle to database.
    handles: scc::HashMap<u64, String, THasher>,
    count: AtomicUsize,
    /// Held across the rollback, so a later request cannot overtake it: the
    /// server runs requests concurrently and allows one open transaction per
    /// session.
    flushing: tokio::sync::Mutex<()>,
}

impl AbandonedTransactions {
    pub(crate) fn push(&self, tx_handle: u64, db: String) {
        if self.handles.insert_sync(tx_handle, db).is_ok() {
            self.count.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.count.load(Ordering::Acquire) == 0
    }
}

impl Client {
    /// Best effort: a refusal means the server already ended the transaction,
    /// and a lost connection leaves it to the server's lifetime limit. An
    /// entry leaves the queue only after its reply, so a cancelled caller
    /// leaves the rollback to the next request.
    pub(crate) async fn roll_back_abandoned(&self) {
        let _flushing = self.abandoned.flushing.lock().await;
        let mut queued = Vec::new();
        self.abandoned.handles.iter_sync(|tx_handle, db| {
            queued.push((*tx_handle, db.clone()));
            true
        });
        for (tx_handle, db) in queued {
            let request = DbRequest::TxRollback { db, tx_handle };
            let _ = self.send_with_grants(&request).await;
            if self.abandoned.handles.remove_sync(&tx_handle).is_some() {
                self.abandoned.count.fetch_sub(1, Ordering::Release);
            }
        }
    }
}
