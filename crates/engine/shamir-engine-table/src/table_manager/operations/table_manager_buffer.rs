use std::sync::Arc;

use shamir_engine_repo::RepoWritePermit;
use shamir_storage::error::DbResult;
use shamir_storage::storage_membuffer::MemBufferConfig;
use shamir_storage::types::Store;

use crate::buffer_config;
use crate::table_manager::TableManager;

impl TableManager {
    /// Read the persisted buffer config, if any. Returns `None`
    /// when no DDL has set one — the store still uses whatever
    /// default the factory wrapped them with.
    pub async fn get_buffer_config(&self) -> DbResult<Option<MemBufferConfig>> {
        buffer_config::load(&self.info_store).await
    }

    /// The store holding the records: the version log of an MVCC table.
    fn records_store(&self) -> &Arc<dyn Store> {
        match &self.mvcc_store {
            Some(mvcc) => mvcc.history_store(),
            None => self.table.data_store(),
        }
    }

    /// Whether a buffer configuration has anything to act on for the records.
    pub fn records_are_buffered(&self) -> bool {
        self.records_store().accepts_buffer_config()
    }

    /// Hot-apply `cfg` to the records store and `__info__`.
    pub(crate) async fn apply_buffer_config_to_stores(
        &self,
        cfg: &MemBufferConfig,
    ) -> DbResult<()> {
        self.records_store().apply_buffer_config(cfg).await?;
        self.info_store.apply_buffer_config(cfg).await
    }

    /// Persist a buffer config and hot-apply it to both stores.
    /// Idempotent — replays cleanly across restarts because the
    /// persisted value is reloaded on `TableManager::create`.
    ///
    /// S5c-X: buffer-config persistence mutates the shared info-twin, so it
    /// pays repository admission like every other DDL/registry write
    /// (closing the last table-layer bypass).
    ///
    /// cancel-safe: NO — persist → apply on records store → apply on
    /// info store. Cancellation between persist and apply leaves
    /// the live store config out of sync with the persisted value
    /// until the next restart (idempotent reload converges). Do NOT
    /// call under `tokio::select!` / `tokio::time::timeout`.
    pub async fn set_buffer_config(&self, cfg: &MemBufferConfig) -> DbResult<()> {
        let permit = self.admit().await?;
        self.set_buffer_config_admitted(cfg, &permit).await
    }

    /// S5c-X admitted twin — caller already holds repo admission.
    #[doc(hidden)]
    pub async fn set_buffer_config_admitted(
        &self,
        cfg: &MemBufferConfig,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        self.write_domain.debug_check_permit(permit);
        self.ensure_attached()?;
        buffer_config::save(&self.info_store, cfg).await?;
        self.apply_buffer_config_to_stores(cfg).await
    }

    /// Partial-update flavour: read the current persisted config
    /// (falling back to `MemBufferConfig::default()` if none was
    /// set), apply the closure to produce the new value, then
    /// persist and hot-apply. Convenient for "bump just one
    /// knob" DDL like `ALTER TABLE ... SET buffer.ttl_ms = ...`.
    ///
    /// S5c-X: admits ONCE for the whole read-modify-write (the admitted
    /// twin keeps the persist+apply sequence inside the same critical
    /// section — no double admission).
    pub async fn alter_buffer_config<F>(&self, mutate: F) -> DbResult<MemBufferConfig>
    where
        F: FnOnce(&mut MemBufferConfig),
    {
        let permit = self.admit().await?;
        let mut cfg = self.get_buffer_config().await?.unwrap_or_default();
        mutate(&mut cfg);
        self.set_buffer_config_admitted(&cfg, &permit).await?;
        Ok(cfg)
    }
}
