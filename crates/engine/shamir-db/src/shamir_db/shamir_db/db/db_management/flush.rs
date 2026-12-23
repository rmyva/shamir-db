use std::time::Duration;

use tokio::time::Instant;

use crate::shamir_db::shamir_db::{ShamirDb, ShutdownReport, SYSTEM_DB_NAME};
use crate::{DbError, DbResult};

/// Per-repo flush durations at or above this are logged with the budget left.
const SLOW_FLUSH_LOG: Duration = Duration::from_secs(1);

/// One shared budget for quiescing and checkpointing every repository. Sized like
/// the server's shutdown budget: a slow fsync on a loaded runner must not turn
/// a healthy flush into an unclean report.
const COMMIT_QUIESCE_TIMEOUT: Duration = Duration::from_secs(15);

impl ShamirDb {
    /// Drain all repositories, retaining every failure in the compatibility error.
    /// The caller stops its own writes first: one that runs during the flush
    /// can report its repository unclean. Removal of dropped data is held off.
    pub async fn flush_all(&self) -> DbResult<()> {
        self.flush_all_with_quiesce_timeout(COMMIT_QUIESCE_TIMEOUT)
            .await
    }

    /// [`flush_all`](Self::flush_all) that waits for completion instead of
    /// failing on the wall-clock budget. For test harnesses outside this
    /// crate: Windows CI runners stall every process's fsync for 10+ s at
    /// times, and the runner's per-test timeout stays the hang detector.
    pub async fn flush_all_waiting(&self) -> DbResult<()> {
        self.flush_all_with_quiesce_timeout(Duration::from_secs(3600))
            .await
    }

    /// Test-only [`flush_all`](Self::flush_all) that waits for completion:
    /// Windows CI runners stall every process's fsync for 10+ s at times, so
    /// a wall-clock budget is a false failure here; nextest's per-test
    /// timeout stays the hang detector.
    #[cfg(test)]
    pub(crate) async fn flush_all_for_test(&self) -> DbResult<()> {
        self.flush_all_with_quiesce_timeout(Duration::from_secs(3600))
            .await
    }

    pub fn shutdown_report(&self) -> ShutdownReport {
        let mut names = Vec::new();
        for db_name in self.list_dbs() {
            if let Some(db) = self.get_db(&db_name) {
                for repo_name in db.list_repos() {
                    names.push(format!("{db_name}/{repo_name}"));
                }
            }
        }
        names.push(format!("{SYSTEM_DB_NAME}/system"));
        ShutdownReport::pending(names)
    }

    /// Compatibility wrapper for embedded callers.
    pub(crate) async fn flush_all_with_quiesce_timeout(&self, timeout: Duration) -> DbResult<()> {
        let mut report = self.shutdown_report();
        self.flush_all_report(timeout, &mut report).await;
        if report.is_clean() {
            Ok(())
        } else {
            Err(DbError::Storage(format!(
                "unclean shutdown: {:?}",
                report.repository_failures(),
            )))
        }
    }

    /// One shared budget; completed outcomes survive cancellation by the server.
    /// cancel-safe: NO — checkpoint I/O may finish after cancellation; pending
    /// entries remain uncertified in the caller-owned report.
    pub async fn flush_all_report(&self, timeout: Duration, report: &mut ShutdownReport) {
        let deadline = Instant::now() + timeout;
        for db_name in self.list_dbs() {
            let Some(db) = self.get_db(&db_name) else {
                continue;
            };
            for repo_name in db.list_repos() {
                let Some(repo) = db.get_repo(&repo_name) else {
                    continue;
                };
                let remaining = deadline.saturating_duration_since(Instant::now());
                let started = Instant::now();
                let result = repo.shutdown_clean(remaining).await;
                if started.elapsed() >= SLOW_FLUSH_LOG {
                    log::warn!(
                        "flush_all: {}/{} took {:?} (budget left {:?})",
                        db_name,
                        repo_name,
                        started.elapsed(),
                        remaining
                    );
                }
                if let Err(e) = &result {
                    log::warn!("flush_all: {}/{}: {}", db_name, repo_name, e);
                }
                report.record(
                    &format!("{db_name}/{repo_name}"),
                    result.map_err(|e| e.to_string()),
                );
            }
        }
        // Past the deadline the flush still runs and reports what it finds.
        let _paused = tokio::time::timeout_at(deadline, self.reclaimer.pause()).await;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let started = Instant::now();
        let result = self
            .system_store
            .flush_buffers_with_quiesce_timeout(remaining)
            .await;
        if started.elapsed() >= SLOW_FLUSH_LOG {
            log::warn!(
                "flush_all: system store took {:?} (budget left {:?})",
                started.elapsed(),
                remaining
            );
        }
        if let Err(e) = &result {
            log::warn!("flush_all: system store: {}", e);
        }
        report.record(
            &format!("{SYSTEM_DB_NAME}/system"),
            result.map_err(|e| e.to_string()),
        );
    }

    /// #984 — count degraded (non-`Ready`) indexes across all ALREADY-OPEN
    /// tables in all repos in all dbs. Pure in-memory — zero store reads.
    /// Cost is O(number of indexes across open tables), NOT O(rows). Does
    /// NOT force-open closed tables.
    ///
    /// Mirrors `flush_all`'s iteration pattern: `list_dbs` → `get_db` →
    /// `list_repos` → `get_repo` → `degraded_index_count`. Each `get_*`
    /// returns a cheap Arc-backed clone, so no DashMap guards are held
    /// across `.await`.
    pub async fn degraded_index_count(&self) -> u64 {
        let db_names = self.list_dbs();
        let mut count = 0u64;
        for db_name in &db_names {
            let Some(db) = self.get_db(db_name) else {
                continue;
            };
            for repo_name in db.list_repos() {
                let Some(repo) = db.get_repo(&repo_name) else {
                    continue;
                };
                count += repo.degraded_index_count().await;
            }
        }
        count
    }
}
