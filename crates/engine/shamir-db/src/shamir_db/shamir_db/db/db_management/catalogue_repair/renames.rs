//! Renames move catalogue rows one by one. The names, and what identifies the
//! renamed thing, are recorded durably first, so a start after a crash, or the
//! next change of the namespace, finishes the move or forgets it. Names alone
//! decide nothing: they may belong to something newer by then.

use std::future::Future;

use shamir_types::core::own_frame::on_heap;
use shamir_types::types::record_id::RecordId;

use crate::access::ResourceMeta;
use crate::shamir_db::repo_durability::durability_from_record;
use crate::shamir_db::shamir_db::schema_management::moved_schema_validator_name;
use crate::shamir_db::shamir_db::ShamirDb;
use crate::shamir_db::system_store::PENDING_RENAMES;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

/// A rename under way: of a database (`db` and `repo` are `None`), of a
/// repository of `db`, or of a table of `db`/`repo`.
pub(in crate::shamir_db::shamir_db::db) struct PendingRename {
    db: Option<String>,
    repo: Option<String>,
    from: String,
    to: String,
    /// The database's identity, the repository's catalogue path (`None` for
    /// one kept in memory) or the store id of the renamed table.
    identity: Option<String>,
}

fn text(row: &QueryValue, field: &str) -> Option<String> {
    row.get(field)
        .and_then(QueryValue::as_str)
        .map(str::to_string)
}

impl PendingRename {
    /// `row` is the catalogue row of database `from`.
    pub(in crate::shamir_db::shamir_db::db) fn database(
        from: &str,
        to: &str,
        row: &QueryValue,
    ) -> Self {
        Self {
            db: None,
            repo: None,
            from: from.to_string(),
            to: to.to_string(),
            identity: text(row, "identity"),
        }
    }

    /// `row` is the catalogue row of repository `from` with its path in
    /// catalogue form: the data directory may move.
    pub(in crate::shamir_db::shamir_db::db) fn repository(
        db: &str,
        from: &str,
        to: &str,
        row: &QueryValue,
    ) -> Self {
        Self {
            db: Some(db.to_string()),
            repo: None,
            from: from.to_string(),
            to: to.to_string(),
            identity: text(row, "path"),
        }
    }

    /// The table's row will carry `store_id` once renamed.
    pub(in crate::shamir_db::shamir_db::db) fn table(
        db: &str,
        repo: &str,
        from: &str,
        to: &str,
        store_id: RecordId,
    ) -> Self {
        Self {
            db: Some(db.to_string()),
            repo: Some(repo.to_string()),
            from: from.to_string(),
            to: to.to_string(),
            identity: Some(store_id.to_string()),
        }
    }

    /// Whether `row` is of the renamed thing.
    fn is(&self, row: &QueryValue) -> bool {
        let field = match (&self.db, &self.repo) {
            (None, _) => "identity",
            (Some(_), None) => "path",
            (Some(_), Some(_)) => "store_id",
        };
        row.get(field).and_then(QueryValue::as_str) == self.identity.as_deref()
    }

    /// Of a database or repository: the row under `to` is the renamed one, and
    /// none under `from` is anything else.
    fn has_begun(&self, new: Option<&QueryValue>, old: Option<&QueryValue>) -> bool {
        new.is_some_and(|row| self.is(row)) && old.is_none_or(|row| self.is(row))
    }

    // `[db, repo, from, to, identity]`, empty for none: no name, path or id is.
    fn encode(&self) -> QueryValue {
        let optional = |value: &Option<String>| QueryValue::Str(value.clone().unwrap_or_default());
        QueryValue::List(vec![
            optional(&self.db),
            optional(&self.repo),
            QueryValue::Str(self.from.clone()),
            QueryValue::Str(self.to.clone()),
            optional(&self.identity),
        ])
    }

    fn decode(value: &QueryValue) -> Option<Self> {
        let [db, repo, from, to, identity] = value.as_array()?.as_slice() else {
            return None;
        };
        let optional = |value: &QueryValue| -> Option<Option<String>> {
            let text = value.as_str()?;
            Some((!text.is_empty()).then(|| text.to_string()))
        };
        Some(Self {
            db: optional(db)?,
            repo: optional(repo)?,
            from: from.as_str()?.to_string(),
            to: to.as_str()?.to_string(),
            identity: optional(identity)?,
        })
    }
}

impl ShamirDb {
    /// Durable before the rename changes anything.
    pub(in crate::shamir_db::shamir_db::db) async fn begin_rename(
        &self,
        rename: &PendingRename,
    ) -> DbResult<()> {
        self.system_store
            .save_drop_list(PENDING_RENAMES, vec![rename.encode()])
            .await
    }

    async fn end_rename(&self) -> DbResult<()> {
        // A test can fail this write like any catalogue write.
        self.system_store.catalogue_write_fault_gate()?;
        self.system_store
            .save_drop_list(PENDING_RENAMES, Vec::new())
            .await
    }

    /// Forget a finished rename. A record left behind moves nothing twice.
    pub(in crate::shamir_db::shamir_db::db) async fn close_rename(&self, what: &str) {
        if let Err(error) = self.end_rename().await {
            log::warn!("{what}: done, its record is left to the next change: {error}");
        }
    }

    async fn pending_rename(&self) -> DbResult<Option<PendingRename>> {
        let listed = self.system_store.load_drop_list(PENDING_RENAMES).await?;
        Ok(listed.first().and_then(PendingRename::decode))
    }

    /// Finish the recorded rename, or forget it. Run before anything is opened
    /// and, under the control lock, before a database, repository or table is
    /// created, dropped, renamed, adopted or installed: none of them may use a
    /// name while a rename of it is unfinished.
    pub(in crate::shamir_db) async fn finish_renames(&self) -> DbResult<()> {
        // On the heap: most DDL paths carry this future.
        let finished = on_heap(|| self.complete_pending_rename()).await;
        finished.map_err(|error| {
            log::error!("an unfinished rename cannot be finished: {error}");
            DbError::Conflict(format!(
                "an earlier rename is unfinished and cannot be finished: {error}"
            ))
        })
    }

    async fn complete_pending_rename(&self) -> DbResult<()> {
        let Some(rename) = self.pending_rename().await? else {
            return Ok(());
        };
        on_heap(|| self.apply_rename(&rename)).await?;
        self.end_rename().await
    }

    /// [`finish_renames`](Self::finish_renames) for a backup: it copies the
    /// catalogue and would leave out what an unfinished rename holds under a
    /// name nothing serves.
    pub async fn finish_unfinished_renames(&self) -> DbResult<()> {
        let _control = self.lock_replication_control().await;
        self.finish_renames().await
    }

    /// [`Self::finish_unfinished_renames`] for a caller that gives up: `None`
    /// when `give_up` ended while the control lock was still someone else's. A
    /// rename being finished is never cut short.
    pub async fn finish_unfinished_renames_unless(
        &self,
        give_up: impl Future<Output = ()>,
    ) -> Option<DbResult<()>> {
        let _control = tokio::select! {
            biased;
            control = self.lock_replication_control() => control,
            () = give_up => return None,
        };
        Some(self.finish_renames().await)
    }

    /// After a rename that failed part way: `Ok` when it could be completed
    /// after all, `failure` otherwise.
    pub(in crate::shamir_db::shamir_db::db) async fn settle_failed_rename(
        &self,
        what: &str,
        failure: DbError,
    ) -> DbResult<()> {
        let applied = match self.pending_rename().await {
            Ok(Some(rename)) => on_heap(|| self.apply_rename(&rename)).await,
            Ok(None) => Ok(false),
            Err(error) => Err(error),
        };
        match applied {
            Ok(completed) => {
                self.close_rename(what).await;
                if !completed {
                    return Err(failure);
                }
                log::warn!("{what}: completed after {failure}");
                Ok(())
            }
            Err(left) => {
                log::warn!("{what}: left unfinished: {left}");
                Err(failure)
            }
        }
    }

    /// `Ok(true)`: the new name holds what was renamed and its rows have moved.
    /// `Ok(false)`: nothing had moved, or the names now belong to newer things.
    async fn apply_rename(&self, rename: &PendingRename) -> DbResult<bool> {
        let (from, to) = (rename.from.as_str(), rename.to.as_str());
        match (rename.db.as_deref(), rename.repo.as_deref()) {
            (None, _) => {
                let new = self.system_store.load_database(to).await?;
                let old = self.system_store.load_database(from).await?;
                if !rename.has_begun(new.as_ref(), old.as_ref()) {
                    return Ok(false);
                }
                // Reported as failed with the old name still live.
                if old.is_some() && self.has_db(from) {
                    self.system_store.remove_database(to).await?;
                    return Ok(false);
                }
                self.move_database_rows(from, to).await?;
            }
            (Some(db), None) => {
                let new = self.stored_repository(db, to).await?;
                let old = self.stored_repository(db, from).await?;
                if !rename.has_begun(new.as_ref(), old.as_ref()) {
                    return Ok(false);
                }
                if old.is_some() && self.get_db(db).is_some_and(|db| db.has_repo(from)) {
                    self.system_store.remove_repository(db, to).await?;
                    return Ok(false);
                }
                self.move_repository_rows(db, from, to).await?;
            }
            (Some(db), Some(repo)) => {
                // The row of a table moves in one write.
                let new = self.system_store.load_table_record(db, repo, to).await?;
                let old = self.system_store.load_table_record(db, repo, from).await?;
                let renamed = new.is_some_and(|row| rename.is(&row));
                if old.is_some() || !renamed {
                    return Ok(false);
                }
                self.move_table_bindings(db, repo, from, to).await?;
            }
        }
        Ok(true)
    }

    /// The repository row with its path in catalogue form, however an earlier
    /// version stored it.
    pub(in crate::shamir_db::shamir_db::db) async fn stored_repository(
        &self,
        db_name: &str,
        repo_name: &str,
    ) -> DbResult<Option<QueryValue>> {
        Ok(self
            .system_store
            .load_raw_repositories()
            .await?
            .into_iter()
            .find(|row| {
                row.get("db_name").and_then(QueryValue::as_str) == Some(db_name)
                    && row.get("repo_name").and_then(QueryValue::as_str) == Some(repo_name)
            })
            .map(|row| self.system_store.catalogue_repo_record(row)))
    }

    /// Everything a database rename does to rows after the new database row
    /// and the in-memory move. Safe to run again.
    pub(in crate::shamir_db::shamir_db::db) async fn move_database_rows(
        &self,
        from: &str,
        to: &str,
    ) -> DbResult<()> {
        self.system_store.remove_database(from).await?;

        // Write-new-before-remove-old; `path` is preserved verbatim, so the
        // physical location is unchanged.
        for row in self.system_store.load_repositories().await? {
            if row.get("db_name").and_then(QueryValue::as_str) != Some(from) {
                continue;
            }
            let text = |field: &str| row.get(field).and_then(QueryValue::as_str);
            let repo_name = text("repo_name").unwrap_or_default();
            self.system_store
                .save_repository(
                    to,
                    repo_name,
                    text("engine").unwrap_or("in_memory"),
                    text("path"),
                    &ResourceMeta::from_record(&row),
                    durability_from_record(&row)?.as_ref(),
                )
                .await?;
            self.system_store.remove_repository(from, repo_name).await?;
        }

        // The whole record is re-keyed, so schema and validator fields survive.
        for row in self.system_store.load_tables().await? {
            if row.get("db_name").and_then(QueryValue::as_str) != Some(from) {
                continue;
            }
            let mut moved = row.clone();
            let QueryValue::Map(fields) = &mut moved else {
                log::warn!("rename of database '{from}': a table record is not a map");
                continue;
            };
            fields.insert("db_name".to_string(), QueryValue::Str(to.to_string()));
            let text = |field: &str| row.get(field).and_then(QueryValue::as_str);
            self.system_store.save_table_meta(&moved).await?;
            self.system_store
                .remove_table(
                    from,
                    text("repo_name").unwrap_or_default(),
                    text("table_name").unwrap_or_default(),
                )
                .await?;
        }

        self.move_validator_scope(&format!("{from}/"), &format!("{to}/"))
            .await
    }

    /// Everything a repository rename does to rows after the new repository
    /// row and the in-memory move. Safe to run again.
    pub(in crate::shamir_db::shamir_db::db) async fn move_repository_rows(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
    ) -> DbResult<()> {
        self.system_store.remove_repository(db_name, from).await?;
        for row in self.system_store.load_tables().await? {
            if row.get("db_name").and_then(QueryValue::as_str) != Some(db_name)
                || row.get("repo_name").and_then(QueryValue::as_str) != Some(from)
            {
                continue;
            }
            let table_name = row
                .get("table_name")
                .and_then(QueryValue::as_str)
                .unwrap_or_default();
            let mut moved = row.clone();
            let QueryValue::Map(fields) = &mut moved else {
                return Err(DbError::Internal(format!(
                    "table catalogue row for '{db_name}/{from}/{table_name}' is not a map"
                )));
            };
            fields.insert("repo_name".to_string(), QueryValue::Str(to.to_string()));
            // Write-before-remove, so a crash leaves the new row resolvable.
            self.system_store.save_table_meta(&moved).await?;
            self.system_store
                .remove_table(db_name, from, table_name)
                .await?;
        }
        self.move_validator_scope(&format!("{db_name}/{from}/"), &format!("{db_name}/{to}/"))
            .await
    }

    /// Validator bindings are `db/repo/table` strings, and a declarative
    /// schema's validator is named after its route: under the renamed prefix
    /// `from` both follow to `to`, the live registry first, then the records.
    async fn move_validator_scope(&self, from: &str, to: &str) -> DbResult<()> {
        let moved = |table: &str| table.strip_prefix(from).map(|rest| format!("{to}{rest}"));
        self.validators()
            .rekey(moved, |name| moved_schema_validator_name(name, from, to));
        self.rekey_validator_bound_in_catalogue(moved).await
    }

    /// Before a table rename: recorded, so that a start after a crash still
    /// moves its bindings, when a durable validator record names the table.
    /// `Ok(true)` when recorded.
    pub(in crate::shamir_db::shamir_db::db) async fn begin_table_rebind(
        &self,
        (db_name, repo_name): (&str, &str),
        from: &str,
        to: &str,
        store_id: RecordId,
    ) -> DbResult<bool> {
        let table_ref = Self::table_ref_str(db_name, repo_name, from);
        let bound = self
            .system_store
            .load_validators()
            .await?
            .iter()
            .any(|record| {
                record
                    .get("bound_in")
                    .and_then(QueryValue::as_array)
                    .is_some_and(|tables| {
                        tables
                            .iter()
                            .any(|table| table.as_str() == Some(table_ref.as_str()))
                    })
            });
        if bound {
            let rename = PendingRename::table(db_name, repo_name, from, to, store_id);
            self.begin_rename(&rename).await?;
        }
        Ok(bound)
    }

    /// After a table rename: the bindings follow a moved row. `moved` is `None`
    /// while the outcome is unknown, which keeps the record.
    pub(in crate::shamir_db::shamir_db::db) async fn settle_table_rebind(
        &self,
        (db_name, repo_name): (&str, &str),
        from: &str,
        to: &str,
        moved: Option<bool>,
        recorded: bool,
    ) {
        let what = format!("rename of table '{db_name}/{repo_name}/{from}'");
        if moved == Some(true) {
            if let Err(error) = self.move_table_bindings(db_name, repo_name, from, to).await {
                log::warn!("{what}: its validator bindings are left behind: {error}");
                return;
            }
        }
        if recorded && moved.is_some() {
            self.close_rename(&what).await;
        }
    }

    /// The bindings of a renamed table follow it. Safe to run again.
    async fn move_table_bindings(
        &self,
        db_name: &str,
        repo_name: &str,
        from: &str,
        to: &str,
    ) -> DbResult<()> {
        let old = Self::table_ref_str(db_name, repo_name, from);
        let new = Self::table_ref_str(db_name, repo_name, to);
        let moved = |table: &str| (table == old).then(|| new.clone());
        self.validators().rekey(moved, |_| None);
        self.rekey_validator_bound_in_catalogue(moved).await
    }
}
