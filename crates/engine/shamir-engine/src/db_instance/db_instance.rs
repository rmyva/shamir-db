use super::super::table::{TableConfig, TableManager};
use super::replay_to::{retired_names, DroppedTable};
use crate::repo::{DurabilityPolicy, ReleasedTable, RepoConfig, RepoInstance, RepoWritePermit};
use dashmap::DashMap;
use shamir_funclib::scalar_resolver::UserScalarLayer;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::Repo;
use shamir_types::types::common::THasher;
use shamir_types::types::value::InnerValue;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Manages multiple repositories.
///
/// Trusted native-embedding surface: raw operations do not authorize an actor.
/// For untrusted requests use facade execution with
/// [`crate::query::batch::Authorized`] and the `shamir-db` live ACL gate.
#[derive(Clone)]
pub struct DbInstance {
    repos: Arc<DashMap<String, RepoInstance, THasher>>,
    /// Per-DB user-registered scalar functions. Shared via Arc so all
    /// clones of this DbInstance see registrations.
    scalars: Arc<UserScalarLayer>,
}

impl Default for DbInstance {
    fn default() -> Self {
        Self::new()
    }
}

impl DbInstance {
    pub fn new() -> Self {
        Self {
            repos: Arc::new(DashMap::with_hasher(THasher::default())),
            scalars: Arc::new(UserScalarLayer::new()),
        }
    }

    /// Creates a DbInstance with pre-configured repos (async for factory creation)
    pub async fn with_repos(configs: Vec<RepoConfig>) -> DbResult<Self> {
        let instances: DashMap<String, RepoInstance, THasher> =
            DashMap::with_hasher(THasher::default());
        for config in configs {
            let name = config.name.clone();
            let instance =
                RepoInstance::from_factory(name.clone(), config.factory, config.tables).await?;
            instances.insert(name, instance);
        }

        Ok(Self {
            repos: Arc::new(instances),
            scalars: Arc::new(UserScalarLayer::new()),
        })
    }

    /// Add a new repository asynchronously
    pub async fn add_repo(&self, config: RepoConfig) -> DbResult<()> {
        self.add_repo_with_durability(config, DurabilityPolicy::default())
            .await
    }

    /// Validate and install the policy before recovery and registry publication.
    pub async fn add_repo_with_durability(
        &self,
        config: RepoConfig,
        policy: DurabilityPolicy,
    ) -> DbResult<()> {
        // Includes facade, config-driven and system-store callers.
        let instance = Self::build_repo(config, policy).await?;
        self.install_repo(instance);
        Ok(())
    }

    /// Open a repository without registering it, for a caller that has rows to
    /// save first. It is recovered and certified when returned.
    pub async fn build_repo(
        config: RepoConfig,
        policy: DurabilityPolicy,
    ) -> DbResult<RepoInstance> {
        RepoInstance::from_factory_with_durability(
            config.name.clone(),
            config.factory,
            config.tables,
            policy,
        )
        .await
    }

    /// [`Self::add_repo_with_durability`] for a repository with tables dropped
    /// or renamed away, whose writes its journal may still carry.
    pub async fn add_repo_after_drops(
        &self,
        config: RepoConfig,
        dropped: &[DroppedTable],
        policy: DurabilityPolicy,
    ) -> DbResult<()> {
        let retired = retired_names(&config.tables, dropped);
        let instance = RepoInstance::from_factory_retiring(
            config.name.clone(),
            config.factory,
            config.tables,
            retired,
            policy,
        )
        .await?;
        self.install_repo(instance);
        Ok(())
    }

    /// Register a repository opened by [`Self::build_repo`], replacing one of
    /// the same name.
    pub fn install_repo(&self, instance: RepoInstance) {
        if let Some(previous) = self.repos.insert(instance.name().to_string(), instance) {
            previous.write_domain().announce_replaced();
        }
    }

    /// Publish a privately initialized repository while holding its write permit.
    /// Existing names are never replaced.
    pub fn publish_repo_admitted(
        &self,
        instance: RepoInstance,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        instance.write_domain().debug_check_permit(permit);
        let name = instance.name().to_string();
        match self.repos.entry(name.clone()) {
            dashmap::mapref::entry::Entry::Vacant(entry) => {
                entry.insert(instance);
                Ok(())
            }
            dashmap::mapref::entry::Entry::Occupied(_entry) => Err(DbError::Conflict(format!(
                "Repository '{}' already exists",
                name
            ))),
        }
    }

    /// Get a table from a specific repository.
    ///
    /// This raw handle is for trusted embedding and performs no actor authorization.
    pub async fn get_table(&self, repo_name: &str, table_name: &str) -> DbResult<TableManager> {
        // Clone the `RepoInstance` out and DROP the DashMap shard guard
        // BEFORE the delegated `.await` — same guard-across-await hazard
        // (and fix) as `RepoInstance::get_table` (repo/repo_instance.rs)
        // and `DbInstance::get_repo` below. A cold `get_table` runs
        // `TableManager::create` (store opens, index loads, possible
        // repair) under this call; holding the shard's synchronous
        // `RwLock` guard across it would block any concurrent
        // `add_repo`/`remove_repo`/`rename_repo` on the same shard.
        let repo_manager = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;

        repo_manager.get_table(table_name).await
    }

    /// Get a table from a specific repository, bypassing the rename name fence.
    ///
    /// Same raw trusted handle as [`DbInstance::get_table`] — it deliberately
    /// bypasses the rename name fence for read-only declaration walks (FK
    /// reverse-cache scan, shutdown flush, seed walks) that must not fail on
    /// a source name left fenced by a rename in doubt.
    pub async fn get_table_unfenced(
        &self,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<TableManager> {
        // Clone the `RepoInstance` out and DROP the DashMap shard guard
        // BEFORE the delegated `.await` — same guard-across-await hazard
        // (and fix) as `get_table` above.
        let repo_manager = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;

        repo_manager.get_table_unfenced(table_name).await
    }

    /// List all repository names
    pub fn list_repos(&self) -> Vec<String> {
        self.repos.iter().map(|r| r.key().clone()).collect()
    }

    /// List all tables in a repository
    pub fn list_tables(&self, repo_name: &str) -> DbResult<Vec<String>> {
        let repo_manager = self
            .repos
            .get(repo_name)
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;

        Ok(repo_manager.list_table_names())
    }

    /// Check if a repository exists
    pub fn has_repo(&self, repo_name: &str) -> bool {
        self.repos.contains_key(repo_name)
    }

    /// Check if a table exists in a repository
    pub fn has_table(&self, repo_name: &str, table_name: &str) -> bool {
        self.repos
            .get(repo_name)
            .map(|repo| repo.has_table(table_name))
            .unwrap_or(false)
    }

    /// Get total number of repositories
    pub fn repo_count(&self) -> usize {
        self.repos.len()
    }

    /// Get total number of tables across all repositories
    pub fn table_count(&self) -> usize {
        self.repos.iter().map(|r| r.table_count()).sum()
    }

    /// Get a repository instance directly.
    ///
    /// This raw handle is for trusted embedding and performs no actor authorization.
    pub fn get_repo(&self, repo_name: &str) -> Option<RepoInstance> {
        self.repos.get(repo_name).map(|r| r.clone())
    }

    /// Clone only the repository telemetry sink without cloning the
    /// `RepoInstance` handle (and its owned name) on per-operation lookups.
    pub fn query_metrics(
        &self,
        repo_name: &str,
    ) -> Option<Arc<dyn shamir_engine_query::query::filter::read_budget::QueryMetrics>> {
        self.repos.get(repo_name).map(|repo| {
            Arc::clone(repo.query_metrics())
                as Arc<dyn shamir_engine_query::query::filter::read_budget::QueryMetrics>
        })
    }

    /// Remove a repository from the instance
    pub async fn remove_repo(&self, repo_name: &str) -> bool {
        let removed = self.repos.remove(repo_name);
        if let Some((_, instance)) = &removed {
            instance.write_domain().announce_removed();
        }
        removed.is_some()
    }

    /// Re-key a repository from `from` to `to` in the logical registry
    /// (Phase F.3 — RENAME REPO).
    ///
    /// The `RepoInstance` is removed from its old key, its `name` field is
    /// updated to `to` via [`RepoInstance::with_name`], and it is re-inserted
    /// under the new key. **No per-table store copy happens**: table stores
    /// (`__data__<table>`, `__info__<table>`, `__history__<table>`) are keyed
    /// only by table name *inside* the repo, so the tables travel with the
    /// repo under the new logical key at zero cost.
    ///
    /// Returns `false` if the source repo was not registered.
    pub fn rename_repo(&self, from: &str, to: &str) -> bool {
        if let Some((_, instance)) = self.repos.remove(from) {
            let renamed = instance.with_name(to.to_string());
            self.repos.insert(to.to_string(), renamed);
            instance.write_domain().announce_removed();
            true
        } else {
            false
        }
    }

    /// Announce every repository as removed: the database itself was dropped
    /// or renamed, so the names no longer lead to these instances.
    pub fn retired(self) -> Self {
        for repo in self.repos.iter() {
            repo.write_domain().announce_removed();
        }
        self
    }

    /// Access the per-DB user scalar layer for registration.
    pub fn scalars(&self) -> &Arc<UserScalarLayer> {
        &self.scalars
    }

    // ============================================================================
    // Table Management
    // ============================================================================

    /// Create a table in a repository under repository write admission.
    pub async fn create_table(&self, repo_name: &str, table_name: &str) -> DbResult<()> {
        self.create_table_checked(repo_name, table_name).await
    }

    /// S5c-X PR6b-2a: membership change under the repository write-admission
    /// permit. Resolves the repo, acquires its domain, then performs the
    /// admitted registration. Rejects with `DbError::Internal` while a write
    /// reservation is outstanding (`RepoWriteError::Reserved`).
    pub async fn create_table_checked(&self, repo_name: &str, table_name: &str) -> DbResult<()> {
        self.create_table_checked_with_config(repo_name, TableConfig::new(table_name))
            .await
    }

    /// S5c-X PR6b-2a: like [`create_table_checked`](Self::create_table_checked)
    /// but with a caller-supplied `TableConfig` (e.g. `with_indexes`).
    pub async fn create_table_checked_with_config(
        &self,
        repo_name: &str,
        config: TableConfig,
    ) -> DbResult<()> {
        // Clone the `RepoInstance` out and DROP the DashMap shard guard
        // BEFORE the admission `.await` — same pattern as `get_table` above.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        let permit =
            repo.write_domain().admit().await.map_err(|e| {
                DbError::Internal(format!("repository write admission failed: {e}"))
            })?;
        // An ID-less recreation must not attach to physical history left by
        // a dropped registration. Preserve only the registered table's
        // store ID — the caller's own options (e.g. `enable_indexes`)
        // always win; the registered entry's other options are NOT
        // inherited. Otherwise probe the mapped legacy history name
        // without creating it, and allocate a fresh incarnation only when
        // stale history is actually present. A truly new/cold registration
        // stays ID-less and keeps legacy setup rules.
        let config = if config.store_id.is_none() {
            if let Some(existing) = repo.table_config(&config.name) {
                if let Some(id) = existing.store_id {
                    config.with_store_id(id)
                } else {
                    config
                }
            } else {
                let history_name = crate::table::table_store_names(&config.name, None).history;
                if repo
                    .core()
                    .repo()
                    .store_get_existing(&history_name)
                    .await?
                    .is_some()
                {
                    config.with_new_store_id()
                } else {
                    config
                }
            }
        } else {
            config
        };
        config.validate_store_name()?;
        repo.add_table_admitted(config, &permit).await
    }

    /// Drop a table from a repository under repository write admission.
    pub async fn drop_table(&self, repo_name: &str, table_name: &str) -> DbResult<bool> {
        self.drop_table_checked(repo_name, table_name).await
    }

    /// S5c-X PR6b-2a: membership removal under the repository
    /// write-admission permit. See
    /// [`create_table_checked`](Self::create_table_checked).
    pub async fn drop_table_checked(&self, repo_name: &str, table_name: &str) -> DbResult<bool> {
        // Drop the DashMap shard guard before the admission `.await`.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        let permit =
            repo.write_domain().admit().await.map_err(|e| {
                DbError::Internal(format!("repository write admission failed: {e}"))
            })?;
        let _quiesced = repo.quiesce_table(table_name, &permit).await;
        repo.remove_table_admitted(table_name, &permit).await
    }

    /// `drop_table_checked` that reports what the table leaves behind.
    pub async fn drop_table_releasing(
        &self,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<Option<ReleasedTable>> {
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        let permit =
            repo.write_domain().admit().await.map_err(|e| {
                DbError::Internal(format!("repository write admission failed: {e}"))
            })?;
        let _quiesced = repo.quiesce_table(table_name, &permit).await;
        repo.release_table_admitted(table_name, &permit)
    }

    // ============================================================================
    // Index Management API (routing to RepoInstance)
    // ============================================================================

    /// Create a regular index on a table.
    pub async fn create_index(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
        paths: &[&str],
    ) -> DbResult<()> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above. `create_index` runs an entire online backfill
        // under this call.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.create_index(table_name, index_name, paths).await
    }

    /// Create a unique index on a table.
    pub async fn create_unique_index(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
        paths: &[&str],
    ) -> DbResult<()> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above. `create_unique_index` runs an entire online
        // backfill under this call.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.create_unique_index(table_name, index_name, paths)
            .await
    }

    /// Drop a regular index from a table.
    pub async fn drop_index(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
    ) -> DbResult<bool> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above. `drop_index` runs an entire online backfill
        // (rebuild of dependent state) under this call.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.drop_index(table_name, index_name).await
    }

    /// Drop a unique index from a table.
    pub async fn drop_unique_index(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
    ) -> DbResult<bool> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.drop_unique_index(table_name, index_name).await
    }

    /// Check if a regular index exists.
    pub async fn index_exists(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
    ) -> DbResult<bool> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.index_exists(table_name, index_name).await
    }

    /// Check if a unique index exists.
    pub async fn unique_index_exists(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
    ) -> DbResult<bool> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.unique_index_exists(table_name, index_name).await
    }

    /// Look up records by index value.
    pub async fn lookup_by_index(
        &self,
        repo_name: &str,
        table_name: &str,
        index_name: &str,
        values: &[InnerValue],
    ) -> DbResult<BTreeSet<shamir_types::types::record_id::RecordId>> {
        // Drop the shard guard before the `.await` — see `get_table`'s
        // comment above.
        let repo = self
            .repos
            .get(repo_name)
            .map(|r| r.clone())
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.lookup_by_index(table_name, index_name, values).await
    }
}
