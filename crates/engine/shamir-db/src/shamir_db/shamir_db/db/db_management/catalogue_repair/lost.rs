//! Repositories whose store or journal directory is gone.

use std::path::PathBuf;

use crate::shamir_db::shamir_db::{missing_dir, repo_parts, ShamirDb};
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

/// The directory a repository row requires and does not find. Rows written
/// without the `on_disk` field require nothing.
pub(super) async fn lost_part(row: &QueryValue) -> Option<PathBuf> {
    if row.get("on_disk") != Some(&QueryValue::Bool(true)) {
        return None;
    }
    let path = row.get("path").and_then(QueryValue::as_str)?;
    missing_dir(&PathBuf::from(path)).await
}

impl ShamirDb {
    /// `(database, repository, missing directory)` of every repository kept
    /// closed because a directory is gone.
    pub async fn lost_repositories(&self) -> DbResult<Vec<(String, String, PathBuf)>> {
        let mut lost = Vec::new();
        for row in self.system_store.load_repositories().await? {
            let db = row.get("db_name").and_then(QueryValue::as_str);
            let repo = row.get("repo_name").and_then(QueryValue::as_str);
            if let (Some(db), Some(repo), Some(missing)) = (db, repo, lost_part(&row).await) {
                lost.push((db.to_string(), repo.to_string(), missing));
            }
        }
        Ok(lost)
    }

    pub(in crate::shamir_db) async fn lost_directory(
        &self,
        db_name: &str,
        repo_name: &str,
    ) -> DbResult<Option<PathBuf>> {
        let row = self
            .system_store
            .load_repository_record(db_name, repo_name)
            .await?;
        Ok(match row {
            Some(row) => lost_part(&row).await,
            None => None,
        })
    }

    /// Accept that what the missing directories held is gone: they are made
    /// empty, and the repository opens at the next start.
    pub async fn accept_repository_loss(&self, db_name: &str, repo_name: &str) -> DbResult<()> {
        let row = self
            .system_store
            .load_repository_record(db_name, repo_name)
            .await?;
        let path = row
            .as_ref()
            .and_then(|row| row.get("path"))
            .and_then(QueryValue::as_str)
            .ok_or_else(|| DbError::NotFound(format!("repository '{db_name}/{repo_name}'")))?;
        for part in repo_parts(&PathBuf::from(path)) {
            tokio::fs::create_dir_all(&part)
                .await
                .map_err(|e| DbError::Internal(format!("create '{}': {e}", part.display())))?;
        }
        Ok(())
    }
}
