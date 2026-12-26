//! Admitted table-membership mutations on [`RepoInstance`].

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::Repo;
use std::future::Future;

use super::RepoInstance;
use crate::repo::changelog_store::write_domain::RepoWritePermit;
use crate::table::{TableConfig, TableManager};

impl RepoInstance {
    /// Every admitted registration goes through THIS incarnation decision:
    /// an ID-less recreation must not attach to physical history left by a
    /// dropped registration. Preserve only the registered table's store ID
    /// — the caller's own options (e.g. `enable_indexes`) always win; the
    /// registered entry's other options are NOT inherited. Otherwise probe
    /// the mapped legacy history name without creating it, and allocate a
    /// fresh incarnation only when stale history is actually present. A
    /// truly new/cold registration stays ID-less and keeps legacy setup
    /// rules. Startup catalogued configs enter through the `RepoConfig`
    /// constructors instead, so their explicit persisted IDs (seed resume
    /// included) are untouched.
    async fn resolve_incarnation(&self, config: TableConfig) -> DbResult<TableConfig> {
        if config.store_id.is_some() {
            return Ok(config);
        }
        if let Some(existing) = self.table_config(&config.name) {
            if let Some(id) = existing.store_id {
                return Ok(config.with_store_id(id));
            }
            return Ok(config);
        }
        let history_name = crate::table::table_store_names(&config.name, None).history;
        if self
            .core
            .repo()
            .store_get_existing(&history_name)
            .await?
            .is_some()
        {
            Ok(config.with_new_store_id())
        } else {
            Ok(config)
        }
    }

    pub async fn add_table_admitted(
        &self,
        config: TableConfig,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        self.core
            .durability_handle()
            .write_domain
            .debug_check_permit(permit);
        self.check_table_rename_fence(&config.name)?;
        let config = self.resolve_incarnation(config).await?;
        config.validate_store_name()?;
        self.add_table(config, permit);
        Ok(())
    }

    /// Register a new table and open it with `prepare` applied before any
    /// lookup can reach it. A failed or cancelled call leaves the name
    /// unregistered.
    pub async fn add_table_prepared_admitted<F, Fut>(
        &self,
        config: TableConfig,
        permit: &RepoWritePermit,
        prepare: F,
    ) -> DbResult<()>
    where
        F: FnOnce(TableManager) -> Fut + Send,
        Fut: Future<Output = DbResult<()>> + Send,
    {
        let name = config.name.clone();
        if self.has_table(&name) {
            return Err(DbError::Validation(format!(
                "Table '{name}' already exists"
            )));
        }
        self.add_table_admitted(config, permit).await?;
        let mut pending = Unregister {
            repo: self,
            name: &name,
            permit,
            armed: true,
        };
        self.core
            .open_table_prepared(&name, permit, prepare)
            .await?;
        pending.armed = false;
        // A rebuild between registration and publication missed this table.
        self.core.fk_reverse_cache().invalidate();
        Ok(())
    }

    // No internal await today; PR6b-2c moves admitted store I/O behind this
    // gate, so the async signature is deliberate.
    #[allow(clippy::unused_async)]
    // No internal await today; PR6b-2c moves admitted store I/O behind this
    // gate, so the async signature is deliberate.
    #[allow(clippy::unused_async)]
    pub async fn remove_table_admitted(
        &self,
        table_name: &str,
        permit: &RepoWritePermit,
    ) -> DbResult<bool> {
        self.core
            .durability_handle()
            .write_domain
            .debug_check_permit(permit);
        self.check_table_rename_fence(table_name)?;
        Ok(self.remove_table(table_name, permit))
    }
}

/// Removes a registration whose preparation did not finish.
struct Unregister<'a> {
    repo: &'a RepoInstance,
    name: &'a str,
    permit: &'a RepoWritePermit,
    armed: bool,
}

impl Drop for Unregister<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.repo.remove_table(self.name, self.permit);
        }
    }
}
