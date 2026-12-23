//! Opening the catalogued repositories at start.

use shamir_engine::function::EnvPolicy;
use shamir_engine::repo::durability_policy::{effective_wal_segment_bytes, resolve};

use crate::engine::repo::{DurabilityPolicy, RepoConfig};
use crate::shamir_db::repo_durability::durability_from_record;
use crate::shamir_db::shamir_db::catalog::group_tables_by_repo;
use crate::shamir_db::shamir_db::ShamirDb;
use crate::shamir_db::system_store::table_config_from_catalogue_record;
use crate::shamir_db::SystemStoreConfig;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

impl ShamirDb {
    /// [`init_with_durability`](Self::init_with_durability) for a server and
    /// for offline repair: a repository row without its database does not stop
    /// the start. Such a repository is not opened; see
    /// [`held_out_repositories`](Self::held_out_repositories).
    pub async fn init_holding_orphans(
        config: SystemStoreConfig,
        policy: DurabilityPolicy,
    ) -> DbResult<Self> {
        Self::init_inner(config, EnvPolicy::default(), false, policy, true).await
    }

    /// Register every catalogued repository, its tables first, so recovery
    /// replays into them.
    pub(in crate::shamir_db::shamir_db) async fn open_repositories(
        &self,
        table_records: &[QueryValue],
        hold_orphans: bool,
    ) -> DbResult<()> {
        let repo_records = self.system_store.load_repositories().await?;
        let tables_by_repo = group_tables_by_repo(table_records, || {});
        let dropped_by_repo = self.system_store.dropped_tables_by_repo().await?;
        let mut by_name_only = Vec::new();
        for rec in &repo_records {
            let db_name = rec["db_name"].as_str().ok_or_else(|| {
                DbError::Internal("repository catalogue row is missing db_name".to_string())
            })?;
            let repo_name = rec["repo_name"].as_str().ok_or_else(|| {
                DbError::Internal("repository catalogue row is missing repo_name".to_string())
            })?;
            let engine = rec["engine"].as_str().unwrap_or("in_memory");
            let path = rec["path"].as_str();

            // Clone the `DbInstance` out of the registry (cheap Arc) so we
            // do NOT hold the DashMap shard guard across the `add_repo` /
            // recovery awaits below.
            let Some(db) = self.get_db(db_name) else {
                let repair = format!(
                    "repository '{db_name}/{repo_name}' has no parent database; \
                     `shamir-server doctor --db {db_name} --apply` restores the database record"
                );
                if !hold_orphans {
                    return Err(DbError::Internal(repair));
                }
                log::error!("{repair}. It is not opened.");
                continue;
            };
            let Some(factory) = Self::factory_from_meta(engine, path) else {
                log::warn!(
                    "shamir_db::init: skipping repository '{}/{}' (backend='{}', path={:?}): no factory available",
                    db_name,
                    repo_name,
                    engine,
                    path
                );
                continue;
            };
            let mut config = RepoConfig::new(repo_name, factory);
            if let Some(tables) = tables_by_repo.get(&(db_name, repo_name)) {
                for trec in tables {
                    if let Some(name) = trec["table_name"].as_str() {
                        let table_config = table_config_from_catalogue_record(name, trec)?;
                        if table_config.store_id.is_none() {
                            by_name_only.push(format!("{db_name}/{repo_name}/{name}"));
                        }
                        config = config.add_table(table_config);
                    }
                }
            }
            // Fail closed, before registry insertion, including J load
            // and gap/J persistence failures. Do not silently skip repos.
            self.seed_boot_gate(engine, path).await?;
            // S5c-X PR1b part 2: a stored per-repo durability
            // override takes precedence over the server default at
            // boot. A corrupt override fails init LOUDLY (fail
            // closed) — it never silently degrades to the default.
            let policy = match durability_from_record(rec)? {
                Some(over) => resolve(
                    &self.durability_policy(),
                    Some(&over),
                    effective_wal_segment_bytes(),
                )?,
                None => self.durability_policy(),
            };
            let dropped = dropped_by_repo
                .get(&(db_name.to_string(), repo_name.to_string()))
                .map_or(&[][..], Vec::as_slice);
            db.add_repo_after_drops(config, dropped, policy).await?;
        }
        if !by_name_only.is_empty() {
            log::warn!(
                "tables without a store id apply journal entries by name: {}. \
                 Rename each away and back to give it one.",
                by_name_only.join(", ")
            );
        }
        Ok(())
    }
}
