//! Admitted table-membership mutations on [`RepoInstance`].

use shamir_storage::error::{DbError, DbResult};
use std::future::Future;

use super::RepoInstance;
use crate::repo::changelog_store::write_domain::RepoWritePermit;
use crate::table::{TableConfig, TableManager};

impl RepoInstance {
    // No internal await today; PR6b-2c moves admitted store I/O behind this
    // gate, so the async signature is deliberate.
    #[allow(clippy::unused_async)]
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
