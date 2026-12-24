//! Removes dropped data once nothing uses it. The list is durable before the
//! catalogue forgets the data, so a removal cut short finishes at the next start.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use shamir_engine::db_instance::replay_to::DroppedTable;
use shamir_types::types::common::THasher;
#[cfg(all(test, feature = "fjall"))]
use tokio::sync::MutexGuard;
#[cfg(test)]
use tokio::sync::Notify;
use tokio::sync::{Mutex, OwnedRwLockReadGuard, RwLock};
use tokio::time::Instant;

use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::repo::{ReleaseProbe, RepoInstance};
use crate::engine::table::table_store_names;
use crate::shamir_db::system_store::{
    table_config_from_catalogue_record, DROPPED_ROWS, PENDING_REMOVALS,
};
use crate::shamir_db::SystemStore;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

use super::pending::PendingRemoval;
use super::repo_dirs;

const FIRST_RETRY: Duration = Duration::from_millis(10);
const MAX_RETRY: Duration = Duration::from_secs(5);

/// A removal and the handles it waits for.
pub(super) type Job = (PendingRemoval, Vec<ReleaseProbe>);

pub(in crate::shamir_db) struct Reclaimer {
    pub(super) system_store: SystemStore,
    dbs: Arc<DashMap<String, DbInstance, THasher>>,
    data_root: Option<PathBuf>,
    system_dir: Option<PathBuf>,
    // DDL and boot only; held across the save so saves stay ordered.
    pending: Mutex<Vec<PendingRemoval>>,
    // Backups share it; a removal takes it only when it is free.
    backups: Arc<RwLock<()>>,
    // Catalogue changes a backup must not copy in part share `changes`; a
    // starting backup takes it exclusively, then counts itself in `copying`.
    changes: Arc<RwLock<()>>,
    copying: Arc<()>,
    // A migration run shares it; a starting backup takes it before `changes`.
    migrations: Arc<RwLock<()>>,
    // Per repository, the length its last compaction left of the dropped tables.
    compacted: DashMap<(String, String), usize, THasher>,
    // Held shared by a removal and by a creation that may leave data to remove;
    // shutdown takes it exclusively once `stopped` refuses new removals.
    working: Arc<RwLock<()>>,
    stopped: AtomicBool,
    #[cfg(test)]
    flush_waits: Notify,
}

/// Recorded removals, started when this is dropped.
pub(in crate::shamir_db) struct Release {
    reclaimer: Arc<Reclaimer>,
    jobs: Vec<Job>,
}

impl Release {
    pub(super) fn reclaimer(&self) -> &Arc<Reclaimer> {
        &self.reclaimer
    }

    /// Nothing was recorded: the data is not kept on disk.
    pub(in crate::shamir_db) fn records_nothing(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Every recorded removal also waits for these.
    pub(in crate::shamir_db) fn wait_for(&mut self, probes: &[ReleaseProbe]) {
        for (_, waits) in &mut self.jobs {
            waits.extend_from_slice(probes);
        }
    }

    /// Leave the entries to the next start, which reads the catalogue as it
    /// survived.
    pub(super) fn defer(mut self) {
        self.jobs.clear();
    }

    /// The data is wanted after all: a creation finished.
    pub(in crate::shamir_db) async fn keep(mut self) {
        let items: Vec<_> = self.jobs.drain(..).map(|(item, _)| item).collect();
        self.reclaimer.forget(&items).await;
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        self.reclaimer.schedule(std::mem::take(&mut self.jobs));
    }
}

impl Reclaimer {
    pub(in crate::shamir_db) fn new(
        system_store: SystemStore,
        dbs: Arc<DashMap<String, DbInstance, THasher>>,
        data_root: Option<PathBuf>,
        system_dir: Option<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            system_store,
            dbs,
            data_root,
            system_dir,
            pending: Mutex::new(Vec::new()),
            backups: Arc::new(RwLock::new(())),
            changes: Arc::new(RwLock::new(())),
            copying: Arc::new(()),
            migrations: Arc::new(RwLock::new(())),
            compacted: DashMap::default(),
            working: Arc::new(RwLock::new(())),
            stopped: AtomicBool::new(false),
            #[cfg(test)]
            flush_waits: Notify::new(),
        })
    }

    pub(super) fn manages(&self, dir: &Path) -> bool {
        repo_dirs::is_managed(dir, self.data_root.as_deref()) && !self.is_system(dir)
    }

    fn is_system(&self, dir: &Path) -> bool {
        self.system_dir
            .as_deref()
            .is_some_and(|system| repo_dirs::overlaps(system, dir))
    }

    /// The directory is still waiting to be removed.
    pub(super) async fn is_pending(&self, dir: &Path) -> bool {
        self.pending
            .lock()
            .await
            .iter()
            .any(|item| item.store.is_none() && repo_dirs::overlaps(&item.dir, dir))
    }

    /// Record `jobs` durably; they run when the returned value is dropped.
    pub(super) async fn release(self: &Arc<Self>, jobs: Vec<Job>) -> DbResult<Release> {
        if !jobs.is_empty() {
            let mut pending = self.pending.lock().await;
            let mut next = pending.clone();
            for (item, _) in &jobs {
                if !next.contains(item) {
                    next.push(item.clone());
                }
            }
            self.save(&next).await?;
            *pending = next;
        }
        Ok(Release {
            reclaimer: Arc::clone(self),
            jobs,
        })
    }

    /// An entry left on disk by a failed save is harmless: it is checked
    /// against the catalogue again before anything is removed.
    pub(super) async fn forget(&self, items: &[PendingRemoval]) {
        let mut pending = self.pending.lock().await;
        let before = pending.len();
        pending.retain(|item| !items.contains(item));
        if pending.len() != before {
            if let Err(error) = self.save(&pending).await {
                log::warn!("dropped data: saving the pending list failed: {error}");
            }
        }
    }

    async fn save(&self, items: &[PendingRemoval]) -> DbResult<()> {
        let root = self.data_root.as_deref();
        let items = items.iter().map(|item| item.encode(root)).collect();
        self.system_store
            .save_drop_list(PENDING_REMOVALS, items)
            .await
    }

    /// Remember a dropped table for restores of its repository's journal.
    /// `Some`: the list of that repository changed and now holds so many.
    pub(super) async fn note_dropped_table(
        &self,
        route: (&str, &str),
        table: &DroppedTable,
    ) -> DbResult<Option<usize>> {
        let _ordered = self.pending.lock().await;
        self.system_store.record_dropped_table(route, table).await
    }

    /// Whether the dropped tables of `route`, now `len` records, are due for
    /// compaction: at least `least`, and twice what the last one left.
    pub(super) fn compaction_due(&self, route: (&str, &str), len: usize, least: usize) -> bool {
        let key = (route.0.to_string(), route.1.to_string());
        // A list shorter than what was left is not the one that was compacted.
        self.compacted.remove_if(&key, |_, left| len < *left);
        let left = self.compacted.get(&key).map_or(0, |left| *left);
        len >= least.max(left.saturating_mul(2))
    }

    pub(super) fn note_compacted(&self, route: (&str, &str), left: usize) {
        let key = (route.0.to_string(), route.1.to_string());
        self.compacted.insert(key, left);
    }

    /// Drop the records, `keep` aside, of tables the journal of `repo` holds
    /// no operation of: it was truncated past them, or they never wrote.
    pub(super) async fn compact_dropped_tables(
        &self,
        route: (&str, &str),
        repo: &RepoInstance,
        keep: &DroppedTable,
    ) -> DbResult<()> {
        // Listed before the journal is read: a later record is not judged.
        let listed = self.system_store.dropped_tables_of(route).await?;
        let journal = repo.repo_wal().await?.recover().await?;
        let total = listed.len();
        let gone: Vec<_> = listed
            .into_iter()
            .filter(|table| table != keep)
            .filter(|table| !journal.iter().any(|entry| table.is_journaled_in(entry)))
            .collect();
        self.note_compacted(route, total - gone.len());
        if gone.is_empty() {
            return Ok(());
        }
        let _ordered = self.pending.lock().await;
        self.system_store.remove_dropped_tables(route, &gone).await
    }

    /// Repositories `(db, repo)` whose table rows are still to be removed.
    pub(in crate::shamir_db) async fn dropped_rows(&self) -> DbResult<Vec<(String, String)>> {
        Ok(self
            .system_store
            .load_drop_list(DROPPED_ROWS)
            .await?
            .iter()
            .filter_map(|item| match item.as_array()?.as_slice() {
                [db, repo] => Some((db.as_str()?.to_string(), repo.as_str()?.to_string())),
                _ => None,
            })
            .collect())
    }

    /// Recorded before the repository's row goes, so start-up can finish.
    pub(in crate::shamir_db) async fn note_dropped_rows(
        &self,
        repos: &[(String, String)],
    ) -> DbResult<()> {
        if repos.is_empty() {
            return Ok(());
        }
        let _ordered = self.pending.lock().await;
        let mut rows = self.dropped_rows().await?;
        rows.extend(repos.iter().cloned());
        rows.sort();
        rows.dedup();
        self.save_dropped_rows(&rows).await
    }

    /// A list left behind by a failed save only repeats a finished removal.
    pub(in crate::shamir_db) async fn forget_dropped_rows(&self, repos: &[(String, String)]) {
        if repos.is_empty() {
            return;
        }
        for repo in repos {
            self.compacted.remove(repo);
        }
        let _ordered = self.pending.lock().await;
        let result = match self.dropped_rows().await {
            Ok(mut rows) => {
                rows.retain(|row| !repos.contains(row));
                self.save_dropped_rows(&rows).await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            log::warn!("dropped data: saving the list of dropped rows failed: {error}");
        }
    }

    async fn save_dropped_rows(&self, rows: &[(String, String)]) -> DbResult<()> {
        let items = rows
            .iter()
            .map(|(db, repo)| {
                QueryValue::List(vec![
                    QueryValue::Str(db.clone()),
                    QueryValue::Str(repo.clone()),
                ])
            })
            .collect();
        self.system_store.save_drop_list(DROPPED_ROWS, items).await
    }

    /// Held while something that may remove data, or leave it, is running.
    pub(in crate::shamir_db) async fn working(&self) -> OwnedRwLockReadGuard<()> {
        Arc::clone(&self.working).read_owned().await
    }

    /// Start no new removal and wait until `deadline` for the running ones.
    /// `false`: one is still running. What is left finishes at the next start.
    pub(in crate::shamir_db) async fn stop(&self, deadline: Instant) -> bool {
        self.stopped.store(true, Ordering::SeqCst);
        tokio::time::timeout_at(deadline, self.working.write())
            .await
            .is_ok()
    }

    /// Held by a flush: waits for the running removal and keeps new ones out.
    /// A removal writes the system store, which no caller of a flush can stop.
    pub(in crate::shamir_db) async fn pause(&self) -> OwnedRwLockReadGuard<()> {
        let backups = Arc::clone(&self.backups);
        if let Ok(paused) = Arc::clone(&backups).try_read_owned() {
            return paused;
        }
        #[cfg(test)]
        self.flush_waits.notify_one();
        backups.read_owned().await
    }

    /// Test seam: a removal cannot finish while this is held.
    #[cfg(all(test, feature = "fjall"))]
    pub(super) async fn hold_list(&self) -> MutexGuard<'_, Vec<PendingRemoval>> {
        self.pending.lock().await
    }

    /// Test seam: returns once a flush has had to wait for a removal.
    #[cfg(all(test, feature = "fjall"))]
    pub(super) async fn flush_waiting(&self) {
        self.flush_waits.notified().await;
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Held by a backup while it copies the data directory.
    pub(in crate::shamir_db) async fn hold(&self) -> (OwnedRwLockReadGuard<()>, Arc<()>) {
        // Migration runs first: their steps take `changes`, which must have no
        // waiting writer until the run ends.
        let _no_migration = self.migrations.write().await;
        // Waits for the changes under way; later ones see the count.
        let _no_change = self.changes.write().await;
        let copying = Arc::clone(&self.copying);
        (Arc::clone(&self.backups).read_owned().await, copying)
    }

    /// Held by a catalogue change a backup would copy only in part. Never
    /// waits; `None` while a backup starts or runs.
    pub(in crate::shamir_db) fn begin_change(&self) -> Option<OwnedRwLockReadGuard<()>> {
        let change = Arc::clone(&self.changes).try_read_owned().ok()?;
        (Arc::strong_count(&self.copying) == 1).then_some(change)
    }

    /// Held by a schema migration run. Never waits; `None` while a backup starts
    /// or runs.
    pub(in crate::shamir_db) fn begin_migration(&self) -> Option<OwnedRwLockReadGuard<()>> {
        let run = Arc::clone(&self.migrations).try_read_owned().ok()?;
        (Arc::strong_count(&self.copying) == 1).then_some(run)
    }

    // The task holds a weak handle: it ends with the last `ShamirDb`. Without
    // a runtime the durable list is finished at the next start.
    fn schedule(self: &Arc<Self>, mut jobs: Vec<Job>) {
        if jobs.is_empty() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak = Arc::downgrade(self);
        runtime.spawn(async move {
            let mut delay = FIRST_RETRY;
            while !jobs.is_empty() {
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(MAX_RETRY);
                let Some(reclaimer) = weak.upgrade() else {
                    return;
                };
                if reclaimer.is_stopped() {
                    return;
                }
                let mut left = Vec::new();
                for (item, waits) in jobs {
                    let used = waits.iter().any(|probe| probe.strong_count() > 0);
                    if used || !reclaimer.finished(&item).await {
                        left.push((item, waits));
                    }
                }
                jobs = left;
            }
        });
    }

    async fn finished(&self, item: &PendingRemoval) -> bool {
        match self.attempt(item).await {
            Ok(done) => done,
            Err(error) => {
                log::warn!(
                    "dropped data: removing {} failed, will retry: {error}",
                    item.dir.display()
                );
                false
            }
        }
    }

    /// `Ok(true)`: nothing is left to do for this entry.
    async fn attempt(&self, item: &PendingRemoval) -> DbResult<bool> {
        // Taken before the check, so `stop` either waits for this or refuses it.
        let Ok(_working) = self.working.try_read() else {
            return Ok(false);
        };
        if self.is_stopped() {
            return Ok(false);
        }
        let Ok(_no_backup) = self.backups.try_write() else {
            return Ok(false);
        };
        let rows = self.system_store.load_repositories().await?;
        match &item.store {
            None => self.remove_directory(&item.dir, &rows).await?,
            Some(store) => {
                if !self.remove_store(&item.dir, store, &rows).await? {
                    return Ok(false);
                }
            }
        }
        self.forget(std::slice::from_ref(item)).await;
        Ok(true)
    }

    // A directory a catalogued repository lives in (a drop that did not finish,
    // or a rename) is never touched.
    async fn remove_directory(&self, dir: &Path, rows: &[QueryValue]) -> DbResult<()> {
        let owned = |path: &Path| {
            rows.iter()
                .filter_map(repo_dirs::row_dir)
                .any(|other| repo_dirs::overlaps(&other, path))
        };
        if owned(dir) {
            return Ok(());
        }
        if !self.manages(dir) {
            log::warn!(
                "dropped data: {} is outside the data directory and is left in place",
                dir.display()
            );
            return Ok(());
        }
        let wal = repo_dirs::wal_dir(dir);
        for path in [wal.as_path(), dir] {
            if !owned(path) {
                repo_dirs::remove_tree(path).await.map_err(|error| {
                    DbError::Storage(format!("remove {}: {error}", path.display()))
                })?;
            }
        }
        self.remove_empty_database_dir(dir).await;
        self.forget_dropped_tables(dir).await
    }

    pub(super) async fn forget_dropped_tables(&self, dir: &Path) -> DbResult<()> {
        let _ordered = self.pending.lock().await;
        self.system_store.forget_dropped_tables(dir).await
    }

    async fn remove_empty_database_dir(&self, dir: &Path) {
        let Some(parent) = dir.parent().filter(|parent| self.manages(parent)) else {
            return;
        };
        let Some(name) = parent.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        if self
            .dbs
            .iter()
            .any(|db| db.key().eq_ignore_ascii_case(name))
        {
            return;
        }
        // Fails on a directory that is not empty, which is the point.
        let _ = tokio::fs::remove_dir(parent).await;
    }

    // A store a catalogue row still names belongs to a drop that did not finish.
    pub(super) async fn catalogue_names_store(
        &self,
        db_name: &str,
        repo_name: &str,
        store: &str,
    ) -> DbResult<bool> {
        for row in self.system_store.load_tables().await? {
            let (Some(db), Some(repo), Some(table)) = (
                row["db_name"].as_str(),
                row["repo_name"].as_str(),
                row["table_name"].as_str(),
            ) else {
                continue;
            };
            if db != db_name || repo != repo_name {
                continue;
            }
            let config = table_config_from_catalogue_record(table, &row)?;
            let names = table_store_names(table, config.store_id.as_ref());
            if [names.data, names.info, names.history]
                .iter()
                .any(|name| name == store)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `Ok(false)`: the repository that owns the store is not open.
    async fn remove_store(&self, dir: &Path, store: &str, rows: &[QueryValue]) -> DbResult<bool> {
        let mut owned = false;
        for row in rows {
            if !repo_dirs::row_dir(row).is_some_and(|other| repo_dirs::same_dir(&other, dir)) {
                continue;
            }
            owned = true;
            let (Some(db_name), Some(repo_name)) =
                (row["db_name"].as_str(), row["repo_name"].as_str())
            else {
                continue;
            };
            if self
                .catalogue_names_store(db_name, repo_name, store)
                .await?
            {
                return Ok(true);
            }
            // Clone out: no map guard may be held across the await.
            let db = self.dbs.get(db_name).map(|db| db.clone());
            if let Some(repo) = db.and_then(|db| db.get_repo(repo_name)) {
                // Not while backups are held off: a long build keeps the
                // repository's admission, so the entry is retried later.
                if repo.write_domain().try_admit().is_none() {
                    return Ok(false);
                }
                repo.delete_unused_store(store).await?;
                return Ok(true);
            }
        }
        // No owner: the repository went, and its directory with the store.
        Ok(!owned)
    }

    /// Finish what an earlier run recorded, then report what nothing owns.
    pub(in crate::shamir_db) async fn finish_at_boot(self: &Arc<Self>) {
        let items: Vec<PendingRemoval> =
            match self.system_store.load_drop_list(PENDING_REMOVALS).await {
                Ok(value) => {
                    let root = self.data_root.as_deref();
                    value
                        .iter()
                        .filter_map(|item| PendingRemoval::decode(item, root))
                        .collect()
                }
                Err(error) => {
                    log::warn!("dropped data: the pending list is unreadable: {error}");
                    Vec::new()
                }
            };
        *self.pending.lock().await = items.clone();
        let mut retry = Vec::new();
        for item in items {
            if !self.finished(&item).await {
                retry.push((item, Vec::new()));
            }
        }
        self.schedule(retry);
        self.report_leftovers().await;
    }

    /// Repository directories under the data directory that no repository owns.
    pub(in crate::shamir_db) async fn orphaned_dirs(&self) -> DbResult<Vec<PathBuf>> {
        let Some(root) = self.data_root.clone() else {
            return Ok(Vec::new());
        };
        let rows = self.system_store.load_repositories().await?;
        let found = tokio::task::spawn_blocking(move || repo_dirs::repository_dirs(&root))
            .await
            .map_err(|error| DbError::Internal(error.to_string()))?
            .map_err(|error| DbError::Storage(format!("scan of the data directory: {error}")))?;
        let pending = self.pending.lock().await;
        Ok(found
            .into_iter()
            .filter(|dir| {
                !self.is_system(dir)
                    && !rows
                        .iter()
                        .filter_map(repo_dirs::row_dir)
                        .any(|other| repo_dirs::overlaps(&other, dir))
                    && !pending
                        .iter()
                        .any(|item| repo_dirs::overlaps(&item.dir, dir))
            })
            .collect())
    }

    async fn report_leftovers(&self) {
        match self.orphaned_dirs().await {
            Ok(dirs) => {
                for dir in dirs {
                    log::warn!(
                        "{} belongs to no repository (left by an earlier drop); \
                         it is not removed",
                        dir.display()
                    );
                }
            }
            Err(error) => log::warn!("dropped data: {error}"),
        }
        let dbs: Vec<(String, DbInstance)> = self
            .dbs
            .iter()
            .map(|db| (db.key().clone(), db.value().clone()))
            .collect();
        for (db_name, db) in dbs {
            for repo_name in db.list_repos() {
                let Some(repo) = db.get_repo(&repo_name) else {
                    continue;
                };
                match repo.unowned_table_stores().await {
                    Ok(stores) if !stores.is_empty() => log::warn!(
                        "repository '{db_name}/{repo_name}' keeps table stores no table owns \
                         (left by an earlier drop or rename); they are not removed: {stores:?}"
                    ),
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("repository '{db_name}/{repo_name}': store list: {error}")
                    }
                }
            }
        }
    }
}
