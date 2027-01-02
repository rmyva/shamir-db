//! `TableResolver` implementation for `ShamirDb`.

use super::scope_pin::{NamePins, PinnedRepos};
use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::table::TableManager;
use crate::query::batch::{BatchError, BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::DbResult;
use shamir_engine::repo::instance::support::metrics::QueryMetrics;
use shamir_funclib::scalar_resolver::ScalarResolver;
use std::sync::Arc;

/// TableResolver that resolves TableRef within a DbInstance.
///
/// Injects the global `ValidatorRegistry` (S3) into every resolved
/// `TableManager` so the write path can run validators.
pub(super) struct DbTableResolver {
    pub(super) db: DbInstance,
    pub(super) validators: std::sync::Arc<crate::engine::validator::ValidatorRegistry>,
    /// Instances of the request's declared scopes; they shadow `db`.
    pub(super) pinned: PinnedRepos,
    /// What the table names held when the request was authorized.
    pub(super) names: NamePins,
}

#[async_trait::async_trait]
impl TableResolver for DbTableResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        let mut table = match self.pinned.get(&table_ref.repo) {
            Some(repo) => repo.get_table(&table_ref.table).await?,
            None => self.db.get_table(&table_ref.repo, &table_ref.table).await?,
        };
        table.set_validator_registry(self.validators.clone());
        table
            .set_scalar_resolver(ScalarResolver::new(std::sync::Arc::clone(
                self.db.scalars(),
            )))
            .await;
        Ok(table)
    }

    /// Same as [`DbTableResolver::resolve`] but routes through
    /// `DbInstance::get_table_unfenced` — the rename-in-doubt name fence is
    /// bypassed so read-only declaration walks still resolve a fenced source.
    async fn resolve_unfenced(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        let mut table = match self.pinned.get(&table_ref.repo) {
            Some(repo) => repo.get_table_unfenced(&table_ref.table).await?,
            None => {
                self.db
                    .get_table_unfenced(&table_ref.repo, &table_ref.table)
                    .await?
            }
        };
        table.set_validator_registry(self.validators.clone());
        table
            .set_scalar_resolver(ScalarResolver::new(std::sync::Arc::clone(
                self.db.scalars(),
            )))
            .await;
        Ok(table)
    }

    fn scalar_resolver(&self) -> ScalarResolver {
        ScalarResolver::new(std::sync::Arc::clone(self.db.scalars()))
    }
}

#[async_trait::async_trait]
impl BatchResolver for DbTableResolver {
    fn pin_repo(&self, repo_name: &str) -> DbResult<Option<Box<dyn BatchResolver>>> {
        if self.pinned.get(repo_name).is_some() {
            return Ok(None);
        }
        let repo = self.db.get_repo(repo_name).ok_or_else(|| {
            crate::DbError::NotFound(format!("Repository '{}' not found", repo_name))
        })?;
        let pinned = self.pinned.with_pinned_repo(repo_name, repo);
        Ok(Some(Box::new(Self {
            db: self.db.clone(),
            validators: Arc::clone(&self.validators),
            pinned: pinned.clone(),
            names: self.names.with_repos(pinned),
        })))
    }

    #[cfg(test)]
    async fn transaction_opened(&self, _repo_name: &str, tx_id: u64) {
        if let Ok(id) = super::db_tx::TX_BATCH_TX_ID.try_with(Clone::clone) {
            id.store(tx_id, std::sync::atomic::Ordering::Release);
        }
        if let Ok(pause) = super::db_tx::TX_EXECUTE_PIN_PAUSE.try_with(Arc::clone) {
            pause.park().await;
        }
    }

    #[cfg(test)]
    async fn before_temporal_drain(&self, _repo_name: &str) {
        if let Ok((pause, _)) = super::db_tx::TX_TEMPORAL_DRAIN_PAUSE.try_with(Clone::clone) {
            pause.park().await;
        }
    }

    fn table_read_exists(&self, _db_name: &str, repo_name: &str, table_name: &str) -> Option<bool> {
        self.pinned
            .resolve(&self.db, repo_name)
            .map(|repo| repo.has_table(table_name))
    }

    async fn resolve_repo(&self, repo_name: &str) -> DbResult<shamir_engine::tx::RepoCore> {
        let repo = self.pinned.resolve(&self.db, repo_name).ok_or_else(|| {
            crate::DbError::NotFound(format!("Repository '{}' not found", repo_name))
        })?;
        #[cfg(test)]
        if let Ok((_, observed)) = super::db_tx::TX_TEMPORAL_DRAIN_PAUSE.try_with(Clone::clone) {
            observed.store(
                Arc::as_ptr(repo.write_domain()) as usize,
                std::sync::atomic::Ordering::Release,
            );
        }
        Ok(repo.core().clone())
    }

    fn name_still_authorized(&self, table_ref: &TableRef, table: &TableManager) -> bool {
        self.names
            .is_current(&table_ref.repo, &table_ref.table, table)
    }

    async fn authorize_moved_name(
        &self,
        table_ref: &TableRef,
        table: &TableManager,
    ) -> Result<(), BatchError> {
        self.names
            .reauthorize(&table_ref.repo, &table_ref.table, table)
            .await
    }

    fn query_metrics(&self, repo_name: &str) -> Option<Arc<dyn QueryMetrics>> {
        match self.pinned.get(repo_name) {
            Some(repo) => Some(Arc::clone(repo.query_metrics()) as Arc<dyn QueryMetrics>),
            None => self.db.query_metrics(repo_name),
        }
    }
}
