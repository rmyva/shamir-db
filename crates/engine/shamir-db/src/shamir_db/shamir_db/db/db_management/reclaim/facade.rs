//! What repository and table DDL asks of the removal of dropped data.

use std::path::{Path, PathBuf};

use shamir_engine::db_instance::replay_to::DroppedTable;
use shamir_types::types::record_id::RecordId;
use tokio::sync::OwnedRwLockReadGuard;

use crate::engine::repo::{ReleaseProbe, RepoInstance};
use crate::shamir_db::shamir_db::ShamirDb;
use crate::{DbError, DbResult};

use super::claim::RepoClaim;
use super::pending::PendingRemoval;
use super::reclaimer::Release;
use super::repo_dirs;

// Records of one repository below which its journal is not read.
const COMPACT_FROM: usize = 32;

impl ShamirDb {
    /// `(repository, directory)` of every catalogued repository of `db_name`.
    pub(in crate::shamir_db) async fn catalogued_repos(
        &self,
        db_name: &str,
    ) -> DbResult<Vec<(String, Option<PathBuf>)>> {
        Ok(self
            .system_store
            .load_repositories()
            .await?
            .iter()
            .filter(|row| row["db_name"].as_str() == Some(db_name))
            .filter_map(|row| {
                let name = row["repo_name"].as_str()?.to_string();
                Some((name, repo_dirs::row_dir(row)))
            })
            .collect())
    }

    pub(in crate::shamir_db) async fn catalogued_repo_dir(
        &self,
        db_name: &str,
        repo_name: &str,
    ) -> DbResult<Option<PathBuf>> {
        Ok(self
            .system_store
            .load_repository_record(db_name, repo_name)
            .await?
            .as_ref()
            .and_then(repo_dirs::row_dir))
    }

    /// Record the directories of repositories about to be dropped.
    pub(in crate::shamir_db) async fn release_repo_dirs(
        &self,
        db_name: &str,
        repos: &[(String, Option<PathBuf>)],
    ) -> DbResult<Release> {
        let db = self.get_db(db_name);
        let mut jobs = Vec::new();
        for (repo_name, dir) in repos {
            let Some(dir) = dir else {
                continue;
            };
            if !self.reclaimer.manages(dir) {
                log::warn!(
                    "repository '{db_name}/{repo_name}': {} is outside the data directory \
                     and is not removed",
                    dir.display()
                );
                continue;
            }
            let waits = db
                .as_ref()
                .and_then(|db| db.get_repo(repo_name))
                .and_then(|repo| repo.release_probe())
                .into_iter()
                .collect::<Vec<_>>();
            jobs.push((PendingRemoval::directory(dir.clone()), waits));
        }
        self.reclaimer.release(jobs).await
    }

    /// Record table stores about to be dropped, or being created.
    pub(in crate::shamir_db) async fn release_table_stores(
        &self,
        db_name: &str,
        repo_name: &str,
        stores: &[String],
    ) -> DbResult<Release> {
        let dir = self.catalogued_repo_dir(db_name, repo_name).await?;
        let jobs = dir
            .iter()
            .flat_map(|dir| {
                stores.iter().map(move |store| {
                    let item = PendingRemoval::store(dir.clone(), store.clone());
                    (item, Vec::new())
                })
            })
            .collect();
        self.reclaimer.release(jobs).await
    }

    /// Whether this creates a NEW repository rather than reopening the one the
    /// catalogue holds; refuses a directory that still has other data.
    pub(in crate::shamir_db) async fn admit_repo_dir(
        &self,
        db_name: &str,
        repo_name: &str,
        live: bool,
        dir: Option<&Path>,
    ) -> DbResult<bool> {
        let own = self
            .system_store
            .load_repository_record(db_name, repo_name)
            .await?;
        let reopened = own
            .as_ref()
            .is_some_and(|row| match (repo_dirs::row_dir(row), dir) {
                (Some(saved), Some(dir)) => repo_dirs::same_dir(&saved, dir),
                (None, None) => live,
                _ => false,
            });
        if reopened {
            return Ok(false);
        }
        let Some(dir) = dir else {
            return Ok(!live);
        };
        for row in self.system_store.load_repositories().await? {
            let (db, repo) = (row["db_name"].as_str(), row["repo_name"].as_str());
            if (db, repo) != (Some(db_name), Some(repo_name))
                && repo_dirs::row_dir(&row).is_some_and(|other| repo_dirs::overlaps(&other, dir))
            {
                return Err(DbError::Conflict(format!(
                    "the directory given for '{db_name}/{repo_name}' belongs to repository \
                     '{}/{}'",
                    db.unwrap_or_default(),
                    repo.unwrap_or_default()
                )));
            }
        }
        if self.reclaimer.is_pending(dir).await {
            return Err(DbError::Conflict(format!(
                "the directory given for '{db_name}/{repo_name}' is still being removed after \
                 a drop"
            )));
        }
        if self.reclaimer.manages(dir) && repo_dirs::holds_data(dir).await {
            return Err(DbError::Conflict(format!(
                "the directory given for '{db_name}/{repo_name}' holds data of an earlier \
                 repository"
            )));
        }
        Ok(true)
    }

    /// Guard the directory of a new repository; `None` outside the data directory.
    pub(in crate::shamir_db) async fn claim_repo_dir(
        &self,
        dir: PathBuf,
    ) -> DbResult<Option<RepoClaim>> {
        if !self.reclaimer.manages(&dir) {
            return Ok(None);
        }
        let item = PendingRemoval::claim(dir);
        let release = self.reclaimer.release(vec![(item, Vec::new())]).await?;
        Ok(Some(RepoClaim::new(release)))
    }

    /// `db_dir/<repo>`, or a numbered sibling while that one is taken, so a new
    /// repository never opens an old directory.
    pub(in crate::shamir_db) async fn fresh_repo_dir(
        &self,
        db_dir: &Path,
        repo_name: &str,
    ) -> DbResult<PathBuf> {
        let rows = self.system_store.load_repositories().await?;
        for attempt in 1..1000u32 {
            let dir = match attempt {
                1 => db_dir.join(repo_name),
                n => db_dir.join(format!("{repo_name}~{n}")),
            };
            let owned = rows
                .iter()
                .filter_map(repo_dirs::row_dir)
                .any(|other| repo_dirs::overlaps(&other, &dir));
            if !owned && !self.reclaimer.is_pending(&dir).await && !repo_dirs::is_taken(&dir).await
            {
                return Ok(dir);
            }
        }
        Err(DbError::Conflict(format!(
            "no free directory for repository '{repo_name}'"
        )))
    }

    /// Remove the catalogue rows, validator bindings and schema validators of the
    /// tables of `db_name` (of one repository when named). Children go before
    /// their parent's row, so a crash leaves no row without an owner; a new
    /// repository also clears what an earlier one of its name left behind.
    pub(in crate::shamir_db) async fn forget_tables(
        &self,
        db_name: &str,
        repo_name: Option<&str>,
    ) -> DbResult<()> {
        for row in self.system_store.load_tables().await? {
            let (Some(db), Some(repo), Some(table)) = (
                row["db_name"].as_str(),
                row["repo_name"].as_str(),
                row["table_name"].as_str(),
            ) else {
                continue;
            };
            if db != db_name || repo_name.is_some_and(|wanted| wanted != repo) {
                continue;
            }
            let table_ref = Self::table_ref_str(db, repo, table);
            for (id, name) in &self.validators.unbind_all_for_table(&table_ref) {
                self.persist_validator_bound_in(name, id).await;
            }
            self.drop_schema_validator(db, repo, table);
            self.system_store.remove_table(db, repo, table).await?;
        }
        Ok(())
    }

    /// Record the stores of a rename, old and new, before its copy. Nothing is
    /// removed until [`settle_rename_stores`](Self::settle_rename_stores); a
    /// crash leaves it to the next start, which keeps the side the catalogue
    /// names.
    pub(in crate::shamir_db) async fn note_rename_stores(
        &self,
        db_name: &str,
        repo_name: &str,
        stores: &[String],
    ) -> DbResult<()> {
        self.release_table_stores(db_name, repo_name, stores)
            .await?
            .defer();
        Ok(())
    }

    /// The rename ended one way or the other: remove the stores the catalogue
    /// does not name once `probes` are gone. The other side is the live
    /// table's: a later drop releases it, waiting for its own readers. An
    /// unresolved rename keeps both sides until the next start.
    pub(in crate::shamir_db) async fn settle_rename_stores(
        &self,
        (db_name, repo_name): (&str, &str),
        repo: &RepoInstance,
        stores: &[String],
        probes: &[ReleaseProbe],
    ) {
        if repo.has_rename_in_doubt() {
            return;
        }
        let gone = match self.withdraw_named_stores(db_name, repo_name, stores).await {
            Ok(gone) => gone,
            // The record stays; the next start reads the catalogue again.
            Err(error) => {
                log::warn!("rename in '{db_name}/{repo_name}': {error}");
                return;
            }
        };
        match self.release_table_stores(db_name, repo_name, &gone).await {
            Ok(mut release) if !release.records_nothing() => release.wait_for(probes),
            // Kept in memory: nothing is recorded, and a reader keeps its handle.
            Ok(_) => {
                for store in &gone {
                    if let Err(error) = repo.delete_unused_store(store).await {
                        log::warn!("rename in '{db_name}/{repo_name}': {error}");
                    }
                }
            }
            Err(error) => log::warn!("rename in '{db_name}/{repo_name}': {error}"),
        }
    }

    /// The `stores` no catalogue row names. Removals recorded for the named
    /// ones are withdrawn.
    async fn withdraw_named_stores(
        &self,
        db_name: &str,
        repo_name: &str,
        stores: &[String],
    ) -> DbResult<Vec<String>> {
        let (mut named, mut gone) = (Vec::new(), Vec::new());
        for store in stores {
            let is_named = self
                .reclaimer
                .catalogue_names_store(db_name, repo_name, store)
                .await?;
            if is_named {
                named.push(store.clone());
            } else {
                gone.push(store.clone());
            }
        }
        if let Some(dir) = self.catalogued_repo_dir(db_name, repo_name).await? {
            let items: Vec<_> = named
                .into_iter()
                .map(|store| PendingRemoval::store(dir.clone(), store))
                .collect();
            self.reclaimer.forget(&items).await;
        }
        Ok(gone)
    }

    /// Keeps backups from starting while `what` changes the catalogue and a
    /// repository together; refused, retryably, while one runs.
    pub(in crate::shamir_db) fn hold_off_backup(
        &self,
        what: &str,
    ) -> DbResult<OwnedRwLockReadGuard<()>> {
        self.reclaimer.begin_change().ok_or_else(|| {
            DbError::Conflict(format!(
                "{what}: an online backup is running, retry when it ends"
            ))
        })
    }

    /// Keeps backups from starting until a migration run ends, so that none of
    /// its steps is refused half way; refused, retryably, while one starts or runs.
    pub(in crate::shamir_db) fn hold_off_backup_for_migration(
        &self,
    ) -> DbResult<OwnedRwLockReadGuard<()>> {
        self.reclaimer.begin_migration().ok_or_else(|| {
            DbError::Conflict(
                "schema migration: an online backup is running, retry when it ends".to_string(),
            )
        })
    }

    /// [`Self::hold_off_backup_for_migration`] for the tests of other crates.
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub fn hold_off_backup_as_migration_for_test(&self) -> DbResult<OwnedRwLockReadGuard<()>> {
        self.hold_off_backup_for_migration()
    }

    /// The dropped-table records of repositories that are gone. A record left
    /// behind matches no repository, so a failure is only logged.
    pub(in crate::shamir_db) async fn forget_repo_records(
        &self,
        repos: &[(String, Option<PathBuf>)],
    ) {
        for dir in repos.iter().filter_map(|(_, dir)| dir.as_deref()) {
            if let Err(error) = self.reclaimer.forget_dropped_tables(dir).await {
                log::warn!("dropped data: clearing {}: {error}", dir.display());
            }
        }
    }

    /// Record a table about to be, or just, dropped or renamed away: the
    /// journal may still carry it, and a restore skips its writes.
    pub(in crate::shamir_db) async fn note_dropped_table(
        &self,
        route: (&str, &str),
        repo: &RepoInstance,
        table_name: &str,
        store_id: Option<RecordId>,
    ) -> DbResult<()> {
        let table = DroppedTable {
            name: table_name.to_string(),
            store_id,
            upto: repo.tx_gate().await?.version_allocation_high_water_mark(),
        };
        let listed = self.reclaimer.note_dropped_table(route, &table).await?;
        // Once the list has doubled: the journal is read rarely, the list stays flat.
        let due = |len: &usize| self.reclaimer.compaction_due(route, *len, COMPACT_FROM);
        if let Some(len) = listed.filter(due) {
            // Noted before the journal is read: one that cannot be read is not
            // read again at every drop.
            self.reclaimer.note_compacted(route, len);
            let compacted = self
                .reclaimer
                .compact_dropped_tables(route, repo, &table)
                .await;
            if let Err(error) = compacted {
                log::warn!("dropped data: compacting the dropped tables: {error}");
            }
        }
        Ok(())
    }

    /// Finish what an earlier run left of its drops: the table rows of dropped
    /// repositories, then the removal of their data.
    pub(in crate::shamir_db) async fn finish_drops_at_boot(&self) {
        if let Err(error) = self.finish_dropped_rows().await {
            log::warn!("dropped data: finishing the table rows failed: {error}");
        }
        self.reclaimer.finish_at_boot().await;
    }

    // Only repositories a drop recorded: a rename cut short also leaves table
    // rows without a repository row, and those are wanted.
    async fn finish_dropped_rows(&self) -> DbResult<()> {
        let recorded = self.reclaimer.dropped_rows().await?;
        for (db_name, repo_name) in &recorded {
            let row = self
                .system_store
                .load_repository_record(db_name, repo_name)
                .await?;
            if row.is_none() {
                self.forget_tables(db_name, Some(repo_name)).await?;
            }
        }
        self.reclaimer.forget_dropped_rows(&recorded).await;
        Ok(())
    }
}
