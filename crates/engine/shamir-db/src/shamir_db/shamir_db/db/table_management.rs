use crate::access::{Actor, ResourceMeta};
use crate::engine::repo::RenamePersistOutcome;
use crate::engine::table::{new_table_store_id, table_store_names, TableConfig, TableManager};
use crate::shamir_db::shamir_db::schema_management::SCHEMA_FIELD;
use crate::shamir_db::system_store::TableRenameKey;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};
use shamir_types::types::record_id::RecordId;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use super::super::ShamirDb;

impl ShamirDb {
    /// Create a table in a repo and persist it to the table catalogue so it
    /// survives a restart (I.2).
    ///
    /// Delegates to [`DbInstance::create_table`] (the same path that lazily
    /// instantiates the `TableManager` on first access) and then records the
    /// table in the system store. A failed catalogue write propagates
    /// (RV-DB-6540DC7B).
    pub async fn add_table(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        enable_indexes: bool,
    ) -> DbResult<()> {
        self.add_table_as(
            db_name,
            repo_name,
            table_name,
            enable_indexes,
            Actor::System,
        )
        .await
    }

    /// Like [`add_table`] but stamps the new table with the given actor as
    /// owner.
    pub async fn add_table_as(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        enable_indexes: bool,
        actor: Actor,
    ) -> DbResult<()> {
        let _namespace_guard = self.lock_replication_control_for(db_name, repo_name).await;
        self.add_table_as_locked::<false>(
            db_name,
            repo_name,
            table_name,
            enable_indexes,
            actor,
            &_namespace_guard,
        )
        .await
    }

    pub(crate) async fn add_table_as_locked<const EAGER_OPEN: bool>(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        enable_indexes: bool,
        actor: Actor,
        _namespace_guard: &crate::shamir_db::shamir_db::ReplicationControlGuard<'_>,
    ) -> DbResult<()> {
        self.finish_renames().await?;
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;

        let repo = db
            .get_repo(repo_name)
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.check_table_rename_fence(table_name)?;
        let existing_config = repo.table_config(table_name);
        let newly_registered = existing_config.is_none();
        let config = if let Some(config) = existing_config {
            config
        } else {
            let mut config = TableConfig::new(table_name);
            if enable_indexes {
                config = config.with_indexes();
            }
            config.with_new_store_id()
        };
        config.validate_store_name()?;
        let store_id = config.store_id;
        let actual_enable_indexes = config.enable_indexes;

        // Task #2630: hold the ownership gate SHARED across the
        // owner-stamping save (a concurrent `drop user` holds it EXCLUSIVE),
        // re-validating that the owner principal still exists. Rare admin/
        // DDL op, never a per-record hot path. Released (explicit `drop`
        // below) BEFORE `repo.add_table_admitted` so the admission tail never
        // runs under the gate.
        #[cfg(test)]
        let _ownership_gate = self.read_ownership_gate_notifying().await;
        #[cfg(not(test))]
        let _ownership_gate = self.ownership_gate().read().await;
        self.ensure_owner_alive(&actor).await?;
        // The row first: the name is registered only once its owner and mode
        // are durable.
        let permit =
            repo.write_domain().admit().await.map_err(|e| {
                DbError::Internal(format!("repository write admission failed: {e}"))
            })?;
        // Propagation per RV-DB-6540DC7B.
        if let Err(error) = self
            .system_store
            .save_table(
                db_name,
                repo_name,
                table_name,
                actual_enable_indexes,
                store_id.as_ref(),
                &ResourceMeta::owned_enforced(actor),
            )
            .await
        {
            // A write that failed after its commit must not bring the table back.
            if newly_registered {
                if let Err(cleanup) = self
                    .system_store
                    .remove_table(db_name, repo_name, table_name)
                    .await
                {
                    log::warn!(
                        "create table '{db_name}/{repo_name}/{table_name}': removing the \
                         catalogue row after '{error}' failed: {cleanup}"
                    );
                }
            }
            return Err(error);
        }
        // The save tail is done: release the shared gate before admission.
        drop(_ownership_gate);

        repo.add_table_admitted(config, &permit).await?;
        if EAGER_OPEN {
            if let Err(error) = repo.get_table_admitted(table_name, &permit).await {
                log::warn!(
                    "create table '{db_name}/{repo_name}/{table_name}': catalogue row committed, \
                     eager store open failed; table will retry lazily: {error}"
                );
            }
        }
        Ok(())
    }

    /// Drop a table from a repo and remove it from the table catalogue.
    /// Returns whether the table existed in the running instance.
    pub async fn drop_table(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<bool> {
        let _control = self.lock_replication_control_for(db_name, repo_name).await;
        self.drop_table_locked(db_name, repo_name, table_name, &_control)
            .await
    }

    pub(crate) async fn drop_table_locked(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        _control: &crate::shamir_db::shamir_db::ReplicationControlGuard<'_>,
    ) -> DbResult<bool> {
        self.finish_renames().await?;
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;
        let repo = db
            .get_repo(repo_name)
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.check_table_rename_fence(table_name)?;
        self.ensure_table_unnamed(db_name, repo_name, table_name, "DROP TABLE")
            .await?;

        // The table is recorded for journal replay before the drop, and again
        // after it: writes admitted meanwhile raise the bound.
        let route = (db_name, repo_name);
        let store_id = repo.table_config(table_name).map(|config| config.store_id);
        if let Some(store_id) = store_id {
            self.note_dropped_table(route, &repo, table_name, store_id)
                .await?;
        }

        // The stores are recorded before the drop and removed once nothing uses them.
        let stores = repo.table_stores(table_name);
        let mut release = self
            .release_table_stores(db_name, repo_name, &stores)
            .await?;

        // Validator bindings and the schema validator go with the table.
        let table_ref = Self::table_ref_str(db_name, repo_name, table_name);
        for (id, name) in &self.validators.unbind_all_for_table(&table_ref) {
            self.persist_validator_bound_in(name, id).await;
        }
        self.drop_schema_validator(db_name, repo_name, table_name);

        let released = db.drop_table_releasing(repo_name, table_name).await?;
        if let Some(released) = &released {
            release.wait_for(&released.probes);
        }
        let removed = released.is_some();
        if let (true, Some(store_id)) = (removed, store_id) {
            if let Err(error) = self
                .note_dropped_table(route, &repo, table_name, store_id)
                .await
            {
                log::warn!("drop table '{db_name}/{repo_name}/{table_name}': {error}");
            }
        }

        // Always clear the catalogue entry (idempotent), even if the
        // in-memory table was already gone, so a stale record can't
        // resurrect the table on the next open.
        // Catalogue persistence failures propagate; a missing row stays an
        // idempotent no-op (the clear is documented idempotent).
        if let Err(e) = self
            .system_store
            .remove_table(db_name, repo_name, table_name)
            .await
        {
            if !matches!(e, DbError::NotFound(_)) {
                // The row still names the stores.
                release.keep().await;
                return Err(e);
            }
        }

        // Kept in memory: nothing is recorded, and a reader keeps its own handle.
        if removed && release.records_nothing() {
            for store in &stores {
                if let Err(error) = repo.delete_unused_store(store).await {
                    log::warn!("drop table '{db_name}/{repo_name}/{table_name}': {error}");
                }
            }
        }

        Ok(removed)
    }

    /// Drop a table, cleaning up any validator `bound_in` references first.
    ///
    /// This is the canonical "drop table" entry point for the executor:
    /// it removes the table from the repo, clears the table catalogue,
    /// AND unbinds every validator that was bound to this table so that
    /// `is_bound` does not reference a ghost table.
    pub async fn drop_table_cleaning_validators(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<bool> {
        let _control = self.lock_replication_control_for(db_name, repo_name).await;
        self.drop_table_cleaning_validators_locked(db_name, repo_name, table_name, &_control)
            .await
    }

    pub(crate) async fn drop_table_cleaning_validators_locked(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        control: &crate::shamir_db::shamir_db::ReplicationControlGuard<'_>,
    ) -> DbResult<bool> {
        self.drop_table_locked(db_name, repo_name, table_name, control)
            .await
    }

    /// Keep dropped data on disk, and renames and schema or binding changes
    /// out, while the returned guard lives: a backup is copying the data. Waits
    /// for the migration runs, changes and removals under way.
    pub async fn hold_dropped_data(
        &self,
    ) -> (tokio::sync::OwnedRwLockReadGuard<()>, std::sync::Arc<()>) {
        self.reclaimer.hold().await
    }

    /// [`Self::hold_dropped_data`], given up after `wait`: `None`, and nothing
    /// is held or waited for any more.
    pub async fn hold_dropped_data_within(
        &self,
        wait: std::time::Duration,
    ) -> Option<(tokio::sync::OwnedRwLockReadGuard<()>, std::sync::Arc<()>)> {
        tokio::time::timeout(wait, self.reclaimer.hold()).await.ok()
    }

    /// Start no new removal of dropped data and wait until `deadline` for the
    /// running ones. `false`: one is still running; keep the data directory lock.
    pub async fn stop_removals(&self, deadline: tokio::time::Instant) -> bool {
        self.reclaimer.stop(deadline).await
    }

    /// `preferred`, or a numbered sibling while that one holds other data: a new
    /// repository never opens an old directory.
    pub async fn unused_repository_dir(&self, preferred: &Path) -> DbResult<PathBuf> {
        let name = preferred.file_name().and_then(|name| name.to_str());
        match (preferred.parent(), name) {
            (Some(parent), Some(name)) => self.fresh_repo_dir(parent, name).await,
            _ => Ok(preferred.to_path_buf()),
        }
    }

    /// Repository directories under the data directory that no repository owns,
    /// left by earlier versions. Reported at start and never removed.
    pub async fn orphaned_repository_directories(&self) -> DbResult<Vec<PathBuf>> {
        self.reclaimer.orphaned_dirs().await
    }

    /// Rename a table. Convenience wrapper around [`rename_table_as`]
    /// using [`Actor::System`].
    ///
    /// // SAFETY (wire-reachability, task #546): NEVER call this from a
    /// // wire-reachable path — it runs the rename as `Actor::System`
    /// // unconditionally, silently bypassing ACL attribution for
    /// // whoever actually issued the request. `handle_rename_table` (the
    /// // real wire-reachable admin handler) already calls
    /// // `rename_table_as(db_name, repo_name, from, to, real_actor)`
    /// // directly, never this bare wrapper. This function exists ONLY
    /// // for offline/CLI tooling and test setup that legitimately runs
    /// // as the system principal — grep every call site before adding a
    /// // new one from request-handling code.
    /// // `#[doc(hidden)]` (not `pub(crate)`): narrowing visibility would
    /// // break 50+ integration test files (a separate compiled crate) —
    /// // no production caller outside `shamir-db/src`/`shamir-db/tests`
    /// // exists today, but the test blast radius alone makes
    /// // `pub(crate)` impractical; hiding from public rustdoc/API
    /// // discovery is the achievable P2 mitigation here (task #606).
    #[doc(hidden)]
    pub async fn rename_table(
        &self,
        db_name: &str,
        repo_name: &str,
        from: &str,
        to: &str,
    ) -> DbResult<()> {
        self.rename_table_as(db_name, repo_name, from, to, Actor::System)
            .await
    }

    /// Rename a table inside a repository, preserving its data,
    /// catalogue metadata, and in-memory registration.
    ///
    /// Contract:
    /// - The physical data stores (`__data__`, `__info__`, `__history__`)
    ///   are **copied** from the old name to the new one (see
    ///   [`RepoInstance::rename_table_stores`]). The old stores are
    ///   orphaned — same disposition as `DROP TABLE`, which orphans
    ///   `__data__` because the catalogue is the source of truth.
    /// - The catalogue record is re-keyed: the old `(db, repo, from)`
    ///   row is removed and a new `(db, repo, to)` row is written with
    ///   the same `enable_indexes` flag and the same `ResourceMeta`
    ///   (owner/group/mode) as the original.
    /// - The reverse-index (`token_names`) entry for the old name is
    ///   cleared and a fresh one for the new name is installed.
    ///
    /// Guards (refuse with a typed [`DbError::Validation`] instead of
    /// leaving dangling references):
    /// - The source table must exist; the destination must not.
    /// - The table must not carry a declarative schema — the schema
    ///   validator is registered under a name that embeds the table
    ///   name (`__schema__/<db>/<repo>/<table>`), so a rename would
    ///   orphan it. Rename of schema-bearing tables is a follow-on.
    /// - The table must not be referenced by a foreign key in any
    ///   other table in the same repo — `ref_table` is stored by name
    ///   in the child's persisted schema, so a rename would dangle it.
    pub async fn rename_table_as(
        &self,
        db_name: &str,
        repo_name: &str,
        from: &str,
        to: &str,
        _actor: Actor,
    ) -> DbResult<()> {
        let _control = self.lock_replication_control_for(db_name, repo_name).await;
        self.rename_table_as_locked(db_name, repo_name, from, to, _actor, &_control)
            .await
    }

    pub(crate) async fn rename_table_as_locked(
        &self,
        db_name: &str,
        repo_name: &str,
        from: &str,
        to: &str,
        _actor: Actor,
        _control: &crate::shamir_db::shamir_db::ReplicationControlGuard<'_>,
    ) -> DbResult<()> {
        // F-68 (#895) cluster D / task #124 diagnostic instrumentation:
        // (e.g. `rename_populated_survives_cold_restart`, TIMEOUT 600.016s
        // on ubuntu-latest) shows whether the stall is inside this call at
        // all, and if so how far it got before the last log line. NOT a
        // behavior change — logging only.
        let rename_started = std::time::Instant::now();
        log::debug!("rename_table_as: enter db={db_name} repo={repo_name} from={from} to={to}");
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;
        let repo = db
            .get_repo(repo_name)
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        // Round 7 (G3): refuse the rename of a table whose persisted binding
        // record is IN DOUBT before anything is copied, recovered or committed.
        // The rename copies the info store and installs a FRESH manager, so the
        // flag — the only record that the doubt exists — is discarded. The
        // copied envelope may be the previous one (the binding is intact, so the
        // renamed table keeps validating) or the unreconciled forward one; the
        // copied bytes cannot tell the two apart, and a later DROP no longer
        // sees the doubt. Non-instantiating accessor, the same one the holder
        // scan uses: a dormant or never-opened manager has no doubt state to
        // lose, and an unknown table is reported by the existing checks below,
        // in their own order.
        if repo.table_validator_bindings_in_doubt(from) {
            return Err(crate::engine::table::TableManager::binding_in_doubt_error());
        }
        repo.check_rename_pair(from, to)?;
        let _change = self.hold_off_backup(&format!("rename of table '{from}'"))?;
        self.finish_renames().await?;
        let snapshot = self.table_catalogue_snapshot(db_name, repo_name).await?;
        let old = snapshot.get(from).cloned();
        let destination = snapshot.get(to).cloned();
        let has_source = db.has_table(repo_name, from);
        let has_destination = db.has_table(repo_name, to);
        // Reject identity mismatches and unrelated destination rows before recovery.
        if from == to {
            return Err(DbError::Validation(
                "rename recovery identity mismatch".into(),
            ));
        }
        if let Some(target) = destination.as_ref() {
            let current_source = old.as_ref();
            if !has_source && !has_destination {
                return Err(DbError::Validation(format!(
                    "cannot recover rename '{from}' to '{to}': no matching live registration"
                )));
            }
            let source_id = match target.get("rename_from_store_id") {
                None => None,
                Some(value) => {
                    let text = value
                        .as_str()
                        .ok_or_else(|| DbError::Internal("invalid source store_id type".into()))?;
                    Some(
                        text.parse::<shamir_types::types::record_id::RecordId>()
                            .map_err(|error| {
                                DbError::Internal(format!("invalid source store_id: {error}"))
                            })?,
                    )
                }
            };
            let source_text = source_id.as_ref().map(ToString::to_string);
            if let Some(record) = current_source {
                let current_id = match record.get("store_id") {
                    None => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .ok_or_else(|| {
                                DbError::Validation("rename source row is malformed".into())
                            })?
                            .parse::<shamir_types::types::record_id::RecordId>()
                            .map_err(|_| {
                                DbError::Validation("rename source row is malformed".into())
                            })?,
                    ),
                };
                if current_id != source_id {
                    return Err(DbError::Validation(format!(
                        "cannot recover rename '{from}' to '{to}': incarnation provenance mismatch"
                    )));
                }
            }
            if target.get("rename_from").and_then(QueryValue::as_str) != Some(from)
                || target
                    .get("rename_from_store_id")
                    .and_then(QueryValue::as_str)
                    != source_text.as_deref()
                || target.get("db_name").and_then(QueryValue::as_str) != Some(db_name)
                || target.get("repo_name").and_then(QueryValue::as_str) != Some(repo_name)
                || target.get("table_name").and_then(QueryValue::as_str) != Some(to)
            {
                return Err(DbError::Validation(format!(
                    "cannot recover rename '{from}' to '{to}': incarnation provenance mismatch"
                )));
            }
            let destination_id = target
                .get("store_id")
                .and_then(QueryValue::as_str)
                .ok_or_else(|| DbError::Internal("rename destination lacks store_id".into()))?
                .parse::<shamir_types::types::record_id::RecordId>()
                .map_err(|error| {
                    DbError::Internal(format!("invalid destination store_id: {error}"))
                })?;
            let mut config = TableConfig::new(to).with_store_id(destination_id);
            if target.get("enable_indexes").and_then(QueryValue::as_bool) == Some(true) {
                config = config.with_indexes();
            }
            let expected_source_id = source_id;
            let stores = rename_stores((from, source_id), (to, destination_id));
            let probes = repo.table_release_probes(from);
            self.note_rename_stores(db_name, repo_name, &stores).await?;
            let recovered = repo
                .recover_table_rename_with(
                    from,
                    to,
                    config,
                    expected_source_id.as_ref(),
                    |destination| async move {
                        let Some(destination_id) = destination.store_id.as_ref() else {
                            return RenamePersistOutcome::InDoubt(DbError::Internal(
                                "rename destination lacks store_id".into(),
                            ));
                        };
                        self.system_store
                            .complete_table_rename_row_outcome(
                                TableRenameKey {
                                    db_name,
                                    repo_name,
                                    from,
                                    to,
                                },
                                source_id.as_ref(),
                                current_source.is_some(),
                                destination_id,
                                target,
                            )
                            .await
                    },
                )
                .await;
            let probes = match recovered {
                Ok(_) => probes,
                Err(_) => Vec::new(),
            };
            self.settle_rename_stores((db_name, repo_name), &repo, &stores, &probes)
                .await;
            recovered?;
            self.settle_table_rebind((db_name, repo_name), from, to, Some(true), false)
                .await;
            return Ok(());
        }
        let old_record =
            old.ok_or_else(|| DbError::NotFound(format!("Table '{from}' not found")))?;
        let source_id = old_record
            .get("store_id")
            .and_then(QueryValue::as_str)
            .map(str::parse::<shamir_types::types::record_id::RecordId>)
            .transpose()
            .map_err(|error| DbError::Internal(format!("invalid source store_id: {error}")))?;
        if old_record.get(SCHEMA_FIELD).is_some()
            && !matches!(old_record.get(SCHEMA_FIELD), Some(QueryValue::Null))
        {
            return Err(DbError::Validation(format!(
                "cannot rename schema-bearing table '{from}'"
            )));
        }
        Self::check_fk_snapshot(&snapshot, from)?;
        self.ensure_table_unnamed(db_name, repo_name, from, "RENAME TABLE")
            .await?;
        // Recorded before the copy: a crash keeps the side the catalogue names.
        let destination_id = new_table_store_id();
        let stores = rename_stores((from, source_id), (to, destination_id));
        self.note_rename_stores(db_name, repo_name, &stores).await?;
        let rebind = self
            .begin_table_rebind((db_name, repo_name), from, to, destination_id)
            .await?;
        let mut probes = Vec::new();
        let (source_repo, released) = (&repo, &mut probes);
        let result = repo
            .rename_table_stores_into(from, to, destination_id, |destination| async move {
                let Some(destination_id) = destination.store_id.as_ref() else {
                    return RenamePersistOutcome::NotCommitted(DbError::Internal(
                        "rename destination has no store_id".into(),
                    ));
                };
                // The journal still carries `from`: recorded before the
                // catalogue forgets it, with writes to it already frozen.
                let note =
                    self.note_dropped_table((db_name, repo_name), source_repo, from, source_id);
                if let Err(error) = Box::pin(note).await {
                    return RenamePersistOutcome::NotCommitted(error);
                }
                *released = source_repo.table_release_probes(from);
                self.system_store
                    .rename_table_row_outcome(
                        TableRenameKey {
                            db_name,
                            repo_name,
                            from,
                            to,
                        },
                        source_id.as_ref(),
                        destination_id,
                        &old_record,
                    )
                    .await
            })
            .await;
        // Only a committed rename leaves readers on the old stores.
        let probes = match result {
            Ok(true) => probes,
            _ => Vec::new(),
        };
        self.settle_rename_stores((db_name, repo_name), &repo, &stores, &probes)
            .await;
        let moved = match &result {
            Ok(committed) => Some(*committed),
            Err(_) => repo.check_table_rename_fence(from).is_ok().then_some(false),
        };
        self.settle_table_rebind((db_name, repo_name), from, to, moved, rebind)
            .await;
        if !result? {
            return Err(DbError::NotFound(format!("Table '{from}' not found")));
        }
        log::debug!(
            "rename_table_as: exit db={db_name} repo={repo_name} from={from} to={to} elapsed={:?}",
            rename_started.elapsed()
        );
        Ok(())
    }

    /// Direct table access shortcut.
    ///
    /// The returned `TableManager` has the global `ValidatorRegistry`
    /// injected (S3) so the write path can resolve validator bindings.
    ///
    /// S5c-X PR8b: a quarantined (`resync_required`) repo refuses table
    /// acquisition with `DbError::ResyncRequired`. The gate is at ACQUISITION:
    /// a `TableManager` handle already obtained before the quarantine cannot
    /// be revoked retroactively (same model as cursor create — per-read
    /// revocation of a raw handle is not possible without a wrapper type).
    pub async fn get_table(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<TableManager> {
        if let Some(reason) = self.quarantined_read_reason(db_name, repo_name) {
            return Err(DbError::resync_required(db_name, repo_name, reason));
        }
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;
        let mut table = db.get_table(repo_name, table_name).await?;
        table.set_validator_registry(self.validators().clone());
        Ok(table)
    }

    pub(crate) async fn get_table_admitted(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        permit: &shamir_engine::repo::RepoWritePermit,
    ) -> DbResult<TableManager> {
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;
        let mut table = db
            .get_repo(repo_name)
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?
            .get_table_admitted(table_name, permit)
            .await?;
        table.set_validator_registry(self.validators().clone());
        Ok(table)
    }
}

impl ShamirDb {
    pub(crate) async fn reject_drop_if_fk_reference(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<()> {
        let snapshot = self.table_catalogue_snapshot(db_name, repo_name).await?;
        Self::check_fk_snapshot(&snapshot, table_name)
    }

    pub(crate) async fn table_catalogue_snapshot(
        &self,
        db_name: &str,
        repo_name: &str,
    ) -> DbResult<shamir_collections::TFxMap<String, QueryValue>> {
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{db_name}' not found")))?;
        db.list_tables(repo_name)
            .map_err(|e| DbError::Internal(e.to_string()))?;
        let records = self.system_store.load_tables().await?;
        let mut snapshot = shamir_collections::TFxMap::default();
        for record in records {
            let QueryValue::Map(map) = record else {
                return Err(DbError::Internal(
                    "malformed table catalogue record".to_string(),
                ));
            };
            let (Some(db), Some(repo), Some(table)) = (
                map.get("db_name").and_then(QueryValue::as_str),
                map.get("repo_name").and_then(QueryValue::as_str),
                map.get("table_name").and_then(QueryValue::as_str),
            ) else {
                return Err(DbError::Internal(
                    "malformed table catalogue identity".to_string(),
                ));
            };
            if db == db_name
                && repo == repo_name
                && snapshot
                    .insert(table.to_string(), QueryValue::Map(map.clone()))
                    .is_some()
            {
                return Err(DbError::Internal(format!(
                    "duplicate table catalogue record '{db}/{repo}/{table}'"
                )));
            }
        }
        Ok(snapshot)
    }

    pub(crate) fn check_fk_snapshot(
        snapshot: &shamir_collections::TFxMap<String, QueryValue>,
        target_table: &str,
    ) -> DbResult<()> {
        for (name, record) in snapshot {
            if name == target_table {
                continue;
            }
            let Some(schema) = record.get(SCHEMA_FIELD) else {
                continue;
            };
            if matches!(schema, QueryValue::Null) {
                continue;
            }
            let QueryValue::List(rules) = schema else {
                return Err(DbError::Validation(format!(
                    "unreadable schema in table '{name}'"
                )));
            };
            for rule in rules {
                let QueryValue::Map(rule) = rule else {
                    return Err(DbError::Validation(format!(
                        "malformed schema rule in table '{name}'"
                    )));
                };
                let Some(fk) = rule.get("foreign_key") else {
                    continue;
                };
                let QueryValue::Map(fk) = fk else {
                    return Err(DbError::Validation(format!(
                        "malformed foreign key schema in table '{name}'"
                    )));
                };
                let Some(ref_table) = fk.get("ref_table") else {
                    return Err(DbError::Validation(format!(
                        "missing foreign key ref_table in table '{name}'"
                    )));
                };
                let Some(ref_table) = ref_table.as_str() else {
                    return Err(DbError::Validation(format!(
                        "malformed foreign key reference in table '{name}'"
                    )));
                };
                if ref_table == target_table {
                    return Err(DbError::Validation(format!(
                        "table '{target_table}' is referenced by a foreign key in '{name}'"
                    )));
                }
            }
        }
        Ok(())
    }
}

impl ShamirDb {
    /// Poll a DDL operation's status by its operation ID (#1015).
    ///
    /// Returns the full `DdlOpStatus` if found, `None` if the operation is unknown
    /// (GC'd, never existed, or a pre-RFC op that had no op_id).
    ///
    /// This is the mechanism that allows a client to learn whether a crashed-and-recovered
    /// DDL op actually completed after a server restart.
    pub async fn get_ddl_op_status(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        op_id_str: &str,
    ) -> Result<Option<crate::query::read::DdlOpStatus>, shamir_storage::error::DbError> {
        // Parse the op_id from the string representation.
        let op_id = RecordId::from_str(op_id_str).map_err(|error| {
            shamir_storage::error::DbError::Validation(format!("Invalid op_id format: {error}"))
        })?;

        // Resolve the specific table's TableManager — op-status log is per-table.
        let table = self.get_table(db_name, repo_name, table_name).await?;

        // Read the op status from this table's info store (read-only view).
        table.info_store_read_view().read_op_status(&op_id).await
    }
}

/// Every store a rename touches: the old table's and the new one's.
fn rename_stores(
    (from, source): (&str, Option<RecordId>),
    (to, destination): (&str, RecordId),
) -> Vec<String> {
    let old = table_store_names(from, source.as_ref());
    let new = table_store_names(to, Some(&destination));
    vec![
        old.data,
        old.info,
        old.history,
        new.data,
        new.info,
        new.history,
    ]
}
