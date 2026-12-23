//! Release of a transaction's Level-3 record locks when the future that owns
//! the transaction is dropped before anyone else took responsibility for them.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_storage::types::RecordKey;
use shamir_tx::{IsolationLevel, MvccStore, TxContext};
use shamir_types::types::common::THasher;
use tokio::runtime::Handle;

use crate::tx::commit::core::RepoCore;
use crate::tx::commit::release_pessimistic_locks;

/// Borrows a transaction and releases its record locks on a detached task if
/// dropped while armed. Free when no key is locked.
#[must_use = "dropping the guard releases the locks"]
pub struct TxLockGuard<'a> {
    tx: &'a mut TxContext,
    repo: &'a RepoCore,
    /// Taken at arming for Level-3 only: a drop may run off the runtime.
    runtime: Option<Handle>,
    armed: bool,
}

impl<'a> TxLockGuard<'a> {
    pub fn new(tx: &'a mut TxContext, repo: &'a RepoCore) -> Self {
        let runtime = match tx.isolation {
            IsolationLevel::Pessimistic => Handle::try_current().ok(),
            _ => None,
        };
        Self {
            tx,
            repo,
            runtime,
            armed: true,
        }
    }

    /// Releases the locks inline; stays armed until the release finished.
    pub async fn release(mut self) {
        release_pessimistic_locks(self.tx, self.repo).await;
        self.armed = false;
    }

    /// The caller takes the locks over.
    pub fn disarm(mut self) {
        self.armed = false;
    }
}

impl Deref for TxLockGuard<'_> {
    type Target = TxContext;

    fn deref(&self) -> &TxContext {
        self.tx
    }
}

impl DerefMut for TxLockGuard<'_> {
    fn deref_mut(&mut self) -> &mut TxContext {
        self.tx
    }
}

impl Drop for TxLockGuard<'_> {
    fn drop(&mut self) {
        if !self.armed || self.tx.locked_keys.is_empty() {
            return;
        }
        let Some(locks) = LockSnapshot::capture(self.tx, self.repo) else {
            return;
        };
        match self.runtime.take().or_else(|| Handle::try_current().ok()) {
            Some(runtime) => {
                // fire-and-forget: `Drop` cannot await; the release owns its stores.
                drop(runtime.spawn(async move {
                    locks.release().await;
                }));
            }
            None => log::warn!(
                "dropped transaction found no runtime: its record locks stay until restart"
            ),
        }
    }
}

/// Owns cleanup stores independently of the sole foreground repo clone.
pub(crate) struct LockSnapshot {
    tx_version: u64,
    tables: Vec<(Arc<MvccStore>, Vec<RecordKey>)>,
}

impl LockSnapshot {
    pub(crate) fn capture(tx: &TxContext, repo: &RepoCore) -> Option<Self> {
        if tx.isolation != IsolationLevel::Pessimistic {
            return None;
        }
        // Accepted O(number of locks) cost ONLY for Level-3's owned snapshot.
        // No scc length scan; no bucket guard survives into asynchronous cleanup.
        let mut by_table: TFxMap<u64, Vec<RecordKey>> = TFxMap::with_hasher(THasher::default());
        tx.locked_keys.iter_sync(|(token, key), _| {
            by_table.entry(*token).or_default().push(key.clone());
            true
        });
        let mut tables = Vec::with_capacity(by_table.len());
        for (token, keys) in by_table {
            let mvcc = repo
                .per_table_mvcc()
                .read_sync(&token, |_, mvcc| Arc::clone(mvcc));
            if let Some(mvcc) = mvcc {
                tables.push((mvcc, keys));
            }
        }
        Some(Self {
            tx_version: tx.tx_id.0,
            tables,
        })
    }

    pub(crate) async fn release(self) {
        for (mvcc, keys) in self.tables {
            mvcc.release_locks(self.tx_version, &keys).await;
        }
    }
}
