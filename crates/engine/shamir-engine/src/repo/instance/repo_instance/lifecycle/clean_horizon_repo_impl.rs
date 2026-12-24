#[cfg(test)]
use shamir_storage::error::DbResult;
#[cfg(test)]
#[cfg(feature = "fjall")]
use shamir_storage::types::Repo;
#[cfg(test)]
use shamir_storage::types::Store;

#[cfg(test)]
use crate::repo::journal::backend::durability_handle::retention_gate::RetentionGate;
#[cfg(test)]
use std::sync::Arc;
#[cfg(all(test, feature = "fjall"))]
use std::time::Duration;

use super::super::RepoInstance;

impl RepoInstance {
    #[cfg(all(test, feature = "fjall"))]
    pub(crate) async fn changelog_store_for_test(&self) -> DbResult<Arc<dyn Store>> {
        self.core.repo().store_get("__changelog__").await
    }

    #[cfg(all(test, feature = "fjall"))]
    pub(crate) fn set_wal_segment_bytes_for_test(&mut self, bytes: u64) {
        self.core.set_wal_segment_bytes(bytes);
    }

    /// Drop this handle and wait until the drain task let go of the store: the
    /// event a reopen of the same directory depends on.
    #[cfg(all(test, feature = "fjall"))]
    pub(crate) async fn close_for_reopen(self) {
        let drainer = self.core.horizon().drainer_cell().get().map(Arc::downgrade);
        drop(self);
        if let Some(drainer) = drainer {
            let left = tokio::time::timeout(Duration::from_secs(30), async {
                while drainer.upgrade().is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await;
            assert!(left.is_ok(), "the drain task leaves with its repository");
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn disable_background_drainer_for_test(&self) {
        self.core
            .background_drainer_disabled
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Downstream tests that drive `drain_all` themselves.
    #[cfg(feature = "test-util")]
    #[doc(hidden)]
    pub fn disable_background_drainer_for_test_support(&self) {
        self.disable_background_drainer_for_test();
    }

    #[cfg(test)]
    pub(crate) fn wal_retention_gate(&self) -> &Arc<RetentionGate> {
        self.core.wal_retention_gate()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn wal_retention_refuse_writes(&self) -> bool {
        self.core.wal_retention_refuse_writes()
    }

    pub fn wal_retention_metrics(&self) -> [u64; 5] {
        self.core.durability_handle().wal_retention_metrics()
    }
}
