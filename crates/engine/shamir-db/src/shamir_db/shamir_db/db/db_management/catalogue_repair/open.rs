//! Opening the catalogued repositories at start.

use std::collections::BTreeMap;

use shamir_collections::TFxMap;
use shamir_engine::db_instance::db_instance::DbInstance;
use shamir_engine::db_instance::replay_to::DroppedTable;
use shamir_engine::function::EnvPolicy;
use shamir_engine::repo::durability_policy::{effective_wal_segment_bytes, resolve};

use super::lost::lost_part;
use crate::engine::repo::{DurabilityPolicy, RepoConfig};
use crate::shamir_db::repo_durability::durability_from_record;
use crate::shamir_db::shamir_db::catalog::group_tables_by_repo;
use crate::shamir_db::shamir_db::ShamirDb;
use crate::shamir_db::system_store::table_config_from_catalogue_record;
use crate::shamir_db::SystemStoreConfig;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};
use tokio::task::JoinSet;

#[cfg(test)]
pub(super) mod probe;

/// Repositories opened side by side at start. Each one replays its journal
/// through memory, so this bounds memory too.
const OPEN_AT_ONCE: usize = 4;

/// One catalogue row, prepared for opening.
struct Opening {
    /// Position in the catalogue: the failure reported is the first one there.
    position: usize,
    name: String,
    engine: String,
    path: Option<String>,
    record: QueryValue,
    db: DbInstance,
    config: RepoConfig,
    dropped: Vec<DroppedTable>,
}

type Failure = (usize, String, DbError);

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
    /// replays into them. Repositories open side by side; one that fails does
    /// not stop the others, and the error returned is that of the first failed
    /// row of the catalogue.
    pub(in crate::shamir_db::shamir_db) async fn open_repositories(
        &self,
        table_records: &[QueryValue],
        hold_orphans: bool,
    ) -> DbResult<()> {
        let repo_records = self.system_store.load_repositories().await?;
        let tables_by_repo = group_tables_by_repo(table_records, || {});
        let mut dropped_by_repo = self.system_store.dropped_tables_by_repo().await?;
        let mut by_name_only = Vec::new();
        let mut failures: Vec<Failure> = Vec::new();
        // Rows naming one directory contend for its lock: they open in turn.
        let mut queue: Vec<Vec<Opening>> = Vec::new();
        let mut queue_of_path: TFxMap<String, usize> = TFxMap::default();
        for (position, rec) in repo_records.iter().enumerate() {
            let prepared = self.prepare_repository(
                position,
                rec,
                &tables_by_repo,
                &mut dropped_by_repo,
                &mut by_name_only,
                hold_orphans,
            );
            match prepared {
                Ok(Some(opening)) => match opening.path.clone() {
                    Some(path) => {
                        let at = *queue_of_path.entry(path).or_insert(queue.len());
                        if at == queue.len() {
                            queue.push(Vec::new());
                        }
                        queue[at].push(opening);
                    }
                    None => queue.push(vec![opening]),
                },
                Ok(None) => {}
                Err(error) => failures.push((position, String::new(), error)),
            }
        }

        let mut waiting = queue.into_iter();
        let mut running = JoinSet::new();
        loop {
            while running.len() < OPEN_AT_ONCE {
                let Some(openings) = waiting.next() else {
                    break;
                };
                running.spawn(self.clone().open_in_turn(openings));
            }
            match running.join_next().await {
                Some(Ok(failed)) => failures.extend(failed),
                // Nothing aborts these tasks, so this is a panic.
                Some(Err(error)) => std::panic::resume_unwind(error.into_panic()),
                None => break,
            }
        }

        failures.sort_by_key(|failure| failure.0);
        let mut failures = failures.into_iter();
        if let Some((_, _, first)) = failures.next() {
            for (_, name, error) in failures {
                log::error!("shamir_db::init: repository '{name}' also failed to open: {error}");
            }
            return Err(first);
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

    /// Everything about one row that reads only the catalogue. `None`: the row
    /// is left closed.
    fn prepare_repository(
        &self,
        position: usize,
        rec: &QueryValue,
        tables_by_repo: &TFxMap<(&str, &str), Vec<&QueryValue>>,
        dropped_by_repo: &mut BTreeMap<(String, String), Vec<DroppedTable>>,
        by_name_only: &mut Vec<String>,
        hold_orphans: bool,
    ) -> DbResult<Option<Opening>> {
        let db_name = rec["db_name"].as_str().ok_or_else(|| {
            DbError::Internal("repository catalogue row is missing db_name".to_string())
        })?;
        let repo_name = rec["repo_name"].as_str().ok_or_else(|| {
            DbError::Internal("repository catalogue row is missing repo_name".to_string())
        })?;
        let engine = rec["engine"].as_str().unwrap_or("in_memory");
        let path = rec["path"].as_str();

        // Clone the `DbInstance` out of the registry (cheap Arc): no DashMap
        // shard guard is held while the repository opens.
        let Some(db) = self.get_db(db_name) else {
            let repair = format!(
                "repository '{db_name}/{repo_name}' has no parent database; \
                 `shamir-server doctor --db {db_name} --apply` restores the database record"
            );
            if !hold_orphans {
                return Err(DbError::Internal(repair));
            }
            log::error!("{repair}. It is not opened.");
            return Ok(None);
        };
        let Some(factory) = Self::factory_from_meta(engine, path) else {
            log::warn!(
                "shamir_db::init: skipping repository '{}/{}' (backend='{}', path={:?}): no factory available",
                db_name,
                repo_name,
                engine,
                path
            );
            return Ok(None);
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
        let dropped = dropped_by_repo
            .remove(&(db_name.to_string(), repo_name.to_string()))
            .unwrap_or_default();
        Ok(Some(Opening {
            position,
            name: format!("{db_name}/{repo_name}"),
            engine: engine.to_string(),
            path: path.map(str::to_string),
            record: rec.clone(),
            db,
            config,
            dropped,
        }))
    }

    /// Open rows one after another, returning those that failed.
    async fn open_in_turn(self, openings: Vec<Opening>) -> Vec<Failure> {
        let mut failures = Vec::new();
        for opening in openings {
            let position = opening.position;
            let name = opening.name.clone();
            #[cfg(test)]
            let path = opening.path.clone();
            #[cfg(test)]
            probe::before(path.as_deref()).await;
            let opened = Box::pin(self.open_repository(opening)).await;
            #[cfg(test)]
            probe::finished(path.as_deref(), opened.is_ok());
            if let Err(error) = opened {
                failures.push((position, name, error));
            }
        }
        failures
    }

    /// Writes only to the repository's own stores.
    async fn open_repository(&self, opening: Opening) -> DbResult<()> {
        // Opening would create it empty: it stays closed, the others open.
        if let Some(missing) = lost_part(&opening.record).await {
            log::error!(
                "repository '{}' is not opened: '{}' is missing. Restore it, or accept the \
                 loss with `shamir-server doctor --accept-loss --apply`",
                opening.name,
                missing.display()
            );
            return Ok(());
        }
        // Fail closed, before registry insertion, including J load
        // and gap/J persistence failures. Do not silently skip repos.
        self.seed_boot_gate(&opening.engine, opening.path.as_deref())
            .await?;
        // S5c-X PR1b part 2: a stored per-repo durability
        // override takes precedence over the server default at
        // boot. A corrupt override fails init LOUDLY (fail
        // closed) — it never silently degrades to the default.
        let policy = match durability_from_record(&opening.record)? {
            Some(over) => resolve(
                &self.durability_policy(),
                Some(&over),
                effective_wal_segment_bytes(),
            )?,
            None => self.durability_policy(),
        };
        opening
            .db
            .add_repo_after_drops(opening.config, &opening.dropped, policy)
            .await
    }
}
