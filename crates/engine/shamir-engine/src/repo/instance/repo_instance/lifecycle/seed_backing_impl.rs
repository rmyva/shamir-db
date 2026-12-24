use std::sync::Arc;

use shamir_storage::error::DbResult;
use shamir_storage::types::{Repo, Store};

use crate::repo::{BoxRepo, HoldPull, RepoInstance, SeedFollower, SeedHold};

const SEED_SCHEMA_STORE: &str = "__seed_schema__";

impl RepoInstance {
    /// Shared handle to the backing repository, for the seed publication gate.
    pub fn seed_backing_repo(&self) -> BoxRepo {
        self.core.repo().clone()
    }

    /// Stop the journal writer of an installation image before it is dropped.
    pub async fn seed_stop_journal_writer(&self) -> DbResult<()> {
        self.changefeed().await?.feed.shutdown_and_wait().await
    }

    /// Apply one replication pull to the follower's journal hold.
    pub async fn track_journal_hold(
        &self,
        follower: &SeedFollower,
        seed_digest: Option<&str>,
        from_version: u64,
    ) -> DbResult<()> {
        // A live replica holds the journal against the age limit.
        self.core
            .durability_handle()
            .live_replicas
            .record(&follower.hold_id(), from_version);
        let info = self.tx_info_store().await?;
        let head = self.consistent_version().await?;
        // A caught-up follower without a hold has nothing to change.
        if from_version > head && SeedHold::load(&info, &follower.hold_id()).await?.is_none() {
            return Ok(());
        }
        let _holds = self.core.durability_handle().seed_hold_mutex.lock().await;
        // Under the lock: retention certifies a gap while holding it.
        let gap = self.certified_gap_interval().await?;
        let cut = self.journal_cut_horizon().await?;
        let gap_through = gap
            .map(|(_, through)| through)
            .max((cut > 0).then_some(cut));
        let pull = HoldPull {
            follower,
            seed_digest,
            from_version,
            head,
            gap_through,
            now_ms: SeedHold::now_ms(),
        };
        SeedHold::track(&info, &pull).await
    }

    /// The journal holds in force.
    pub async fn journal_holds(&self) -> DbResult<Vec<SeedHold>> {
        let info = self.tx_info_store().await?;
        let _holds = self.core.durability_handle().seed_hold_mutex.lock().await;
        SeedHold::sweep(&info, SeedHold::now_ms()).await
    }

    /// Cancel a journal hold; `None` if `id` names none in force.
    pub async fn cancel_journal_hold(&self, id: &str) -> DbResult<Option<SeedHold>> {
        let info = self.tx_info_store().await?;
        let _holds = self.core.durability_handle().seed_hold_mutex.lock().await;
        SeedHold::cancel(&info, id, SeedHold::now_ms()).await
    }

    /// Staged seed schema store of this installation image.
    pub async fn seed_schema_store(&self) -> DbResult<Arc<dyn Store>> {
        self.core.repo().store_get(SEED_SCHEMA_STORE).await
    }
}
