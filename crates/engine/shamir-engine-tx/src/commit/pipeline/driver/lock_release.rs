//! Release of a transaction's Level-3 record locks when the future that owns
//! the transaction is dropped before anyone else took responsibility for them.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_storage::types::RecordKey;
use shamir_tx::{IsolationLevel, MvccStore, RepoMvccStores, TxContext};
use shamir_types::types::common::THasher;
use tokio::runtime::Handle;

use crate::tx::commit::core::RepoCore;

/// Borrows a transaction and releases its record locks on a detached task if
/// dropped while armed. Free when no key is locked.
#[must_use = "dropping the guard releases the locks"]
pub struct TxLockGuard<'a> {
    tx: &'a mut TxContext,
    /// The ORIGINAL store binding of the transaction (captured at
    /// `begin_tx`): a rename re-keys the repo but shares the map, and the
    /// binding's `Arc`s keep the stores alive past any name change.
    stores: Option<RepoMvccStores>,
    /// Taken at arming for Level-3 only: a drop may run off the runtime.
    runtime: Option<Handle>,
    armed: bool,
}

impl<'a> TxLockGuard<'a> {
    pub fn new(tx: &'a mut TxContext, repo: &'a RepoCore) -> Self {
        Self::from_binding_stores(tx, Some(repo.per_table_mvcc().clone()))
    }

    /// Arms the guard over the transaction's OWN origin binding, so the
    /// release stays possible when the repo no longer resolves by name (or
    /// resolves to a different repo). Free when the tx has no binding.
    pub fn from_binding(tx: &'a mut TxContext) -> Self {
        // Clone the binding BEFORE the tx is mutably borrowed.
        let stores = tx.lock_stores().cloned();
        Self::from_binding_stores(tx, stores)
    }

    fn from_binding_stores(tx: &'a mut TxContext, stores: Option<RepoMvccStores>) -> Self {
        let runtime = match tx.isolation {
            IsolationLevel::Pessimistic => Handle::try_current().ok(),
            _ => None,
        };
        Self {
            tx,
            stores,
            runtime,
            armed: true,
        }
    }

    /// Releases the locks inline; stays armed until the release finished.
    pub async fn release(mut self) {
        if let Some(stores) = self.stores.as_ref() {
            if let Some(locks) = LockSnapshot::capture(self.tx, stores) {
                locks.release().await;
            }
        }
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
        let Some(stores) = self.stores.as_ref() else {
            return;
        };
        let Some(locks) = LockSnapshot::capture(self.tx, stores) else {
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
    pub(crate) fn capture(tx: &TxContext, stores: &RepoMvccStores) -> Option<Self> {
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
            let mvcc = stores.read_sync(&token, |_, mvcc| Arc::clone(mvcc));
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
