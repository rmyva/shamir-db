use std::path::PathBuf;

use shamir_query_types::durability::DurabilityOverride;

use crate::access::{Actor, ResourceMeta};
use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::repo::durability_policy::{effective_wal_segment_bytes, resolve};
use crate::engine::repo::RepoConfig;
use crate::shamir_db::repo_durability::durability_from_record;
use crate::shamir_db::shamir_db::{ReplicationControlGuard, ShamirDb};
use crate::{DbError, DbResult};

use super::catalogue_repair::PendingRename;

impl ShamirDb {
    /// System-actor convenience wrapper around
    /// [`add_repo_as`](Self::add_repo_as).
    ///
    /// // SAFETY (wire-reachability, task #546): NEVER call this from a
    /// // wire-reachable path — it stamps the new repo's (and its inline
    /// // tables') owner as `Actor::System` unconditionally, silently
    /// // bypassing ACL attribution for whoever actually issued the
    /// // request. `handle_create_repo` (the real wire-reachable admin
    /// // handler) already calls `add_repo_as(db_name, config, real_actor)`
    /// // directly, never this bare wrapper. This function exists ONLY for
    /// // offline/CLI tooling and test setup that legitimately runs as the
    /// // system principal — grep every call site before adding a new one
    /// // from request-handling code.
    /// // `#[doc(hidden)]` (not `pub(crate)`): narrowing visibility would
    /// // break 50+ integration test files (a separate compiled crate) and
    /// // shamir-server's legitimate boot-time `add_repo` call in
    /// // `server_launcher.rs` — hiding from public rustdoc/API discovery
    /// // is the achievable P2 mitigation here (task #606).
    #[doc(hidden)]
    pub async fn add_repo(&self, db_name: &str, config: RepoConfig) -> DbResult<()> {
        self.add_repo_as_with_durability(db_name, config, Actor::System, None)
            .await
    }

    /// Like `add_repo` but stamps the repo (and its inline tables) with
    /// the given actor as owner.
    pub async fn add_repo_as(
        &self,
        db_name: &str,
        config: RepoConfig,
        actor: Actor,
    ) -> DbResult<()> {
        self.add_repo_as_with_durability(db_name, config, actor, None)
            .await
    }

    /// Like [`add_repo_as`](Self::add_repo_as) but resolves the sparse
    /// per-repo durability override against the server-default policy and
    /// opens the repo with the EFFECTIVE policy, then persists the override
    /// inside the catalogue record (S5c-X PR1b part 2).
    pub async fn add_repo_as_with_durability(
        &self,
        db_name: &str,
        config: RepoConfig,
        actor: Actor,
        durability: Option<&DurabilityOverride>,
    ) -> DbResult<()> {
        let repo_lock = self.repo_create_lock(db_name);
        let _create_guard = repo_lock.lock().await;
        let _control = self.lock_replication_control().await;
        self.add_repo_as_with_durability_locked::<false>(
            db_name, config, actor, durability, &_control,
        )
        .await
    }

    pub(crate) async fn add_repo_as_with_durability_locked<const EAGER_OPEN: bool>(
        &self,
        db_name: &str,
        config: RepoConfig,
        actor: Actor,
        durability: Option<&DurabilityOverride>,
        _control: &ReplicationControlGuard<'_>,
    ) -> DbResult<()> {
        self.finish_renames().await?;
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;

        let repo_name = config.name.clone();
        let storage_type = Self::extract_storage_type(&config.factory);
        let path = Self::extract_path(&config.factory);
        // Capture the inline table list before `config` is moved into
        // `db.add_repo`, so the per-repo table catalogue can be persisted
        // alongside the repo record (I.2).
        let mut config = config;
        for table in &mut config.tables {
            if table.store_id.is_none() {
                *table = table.clone().with_new_store_id();
            }
            table.validate_store_name()?;
        }
        let inline_tables = config
            .tables
            .iter()
            .map(|t| (t.name.clone(), t.enable_indexes, t.store_id))
            .collect::<Vec<_>>();

        if let Some(missing) = self.lost_directory(db_name, &repo_name).await? {
            return Err(DbError::Validation(format!(
                "repository '{db_name}/{repo_name}' is closed: '{}' is missing",
                missing.display()
            )));
        }

        // Opened privately, registered once its rows are durable.
        // A `Some` override is resolved against the server-default policy
        // HERE (not at next boot) so the running repo immediately runs the
        // effective policy; an invalid override fails before any mutation.
        let policy = resolve(
            &self.durability_policy,
            durability,
            effective_wal_segment_bytes(),
        )?;
        // A new repository takes a directory nothing else has used; if the
        // creation does not finish, the claim removes what it wrote.
        let dir = path.as_deref().map(PathBuf::from);
        let fresh = self
            .admit_repo_dir(db_name, &repo_name, db.has_repo(&repo_name), dir.as_deref())
            .await?;
        if fresh {
            self.forget_tables(db_name, Some(&repo_name)).await?;
        }
        let mut claim = match dir {
            Some(dir) if fresh => self.claim_repo_dir(dir).await?,
            _ => None,
        };
        let repo = match claim.as_mut() {
            Some(claim) => claim.open(config, policy).await?,
            None => DbInstance::build_repo(config, policy).await?,
        };

        // Inline DDL holds repository admission across durable publication and
        // the eager table opens, so cancellation cannot leave an unadmitted
        // post-save publication tail.
        let permit = if EAGER_OPEN && !inline_tables.is_empty() {
            Some(repo.write_domain().admit().await.map_err(|e| {
                DbError::Internal(format!("repository write admission failed: {e}"))
            })?)
        } else {
            None
        };

        // Task #2630: hold the ownership gate SHARED across BOTH owner-
        // stamping saves below (repo row + inline table rows); a concurrent
        // `drop user` holds it EXCLUSIVE. The liveness check refuses a
        // create whose owner was just dropped. Rare admin/DDL op, never a
        // per-record hot path.
        let _ownership_gate = self.ownership_gate().read().await;
        self.ensure_owner_alive(&actor).await?;
        let meta = ResourceMeta::owned_enforced(actor.clone());

        // Persist to system store
        if let Err(e) = self
            .system_store
            .save_repository(
                db_name,
                &repo_name,
                &storage_type,
                path.as_deref(),
                &meta,
                durability,
            )
            .await
        {
            // RV-DB-6540DC7B: any persist failure rolls back and propagates —
            // never report a CREATE that did not durably complete.
            db.remove_repo(&repo_name).await;
            if let Err(cleanup_error) = self
                .system_store
                .remove_repository(db_name, &repo_name)
                .await
            {
                log::warn!(
                    "shamir_db::add_repo: failed to roll back catalogue '{}/{}' after durability persist failure: {}",
                    db_name,
                    repo_name,
                    cleanup_error
                );
            }
            return Err(e);
        }

        // Persist the inline table catalogue so these tables are re-created
        // on the next open (I.2). Best-effort per table, matching the
        // repo-record persistence above.
        for (table_name, enable_indexes, store_id) in &inline_tables {
            if let Err(e) = self
                .system_store
                .save_table(
                    db_name,
                    &repo_name,
                    table_name,
                    *enable_indexes,
                    store_id.as_ref(),
                    &meta,
                )
                .await
            {
                // RV-DB-6540DC7B: failed inline catalogue persistence must not
                // return success with a live repo that won't reload correctly.
                db.remove_repo(&repo_name).await;
                for (persisted_name, _, _) in &inline_tables {
                    if let Err(cleanup_error) = self
                        .system_store
                        .remove_table(db_name, &repo_name, persisted_name)
                        .await
                    {
                        log::warn!(
                            "shamir_db::add_repo: failed to roll back table catalogue '{}/{}/{}': {}",
                            db_name,
                            repo_name,
                            persisted_name,
                            cleanup_error
                        );
                    }
                }
                if let Err(cleanup_error) = self
                    .system_store
                    .remove_repository(db_name, &repo_name)
                    .await
                {
                    log::warn!(
                        "shamir_db::add_repo: failed to roll back catalogue '{}/{}': {}",
                        db_name,
                        repo_name,
                        cleanup_error
                    );
                }
                return Err(e);
            }
        }

        db.install_repo(repo.clone());
        if let Some(claim) = claim {
            claim.keep().await;
        }
        drop(_ownership_gate);

        if let Some(permit) = permit {
            for (table_name, _, _) in &inline_tables {
                if let Err(error) = repo.get_table_admitted(table_name, &permit).await {
                    log::warn!(
                        "create repository '{}/{}': catalogue committed, eager open of table \
                         '{}' failed; table will retry lazily: {}",
                        db_name,
                        repo_name,
                        table_name,
                        error
                    );
                }
            }
        }

        Ok(())
    }

    pub async fn remove_repo(&self, db_name: &str, repo_name: &str) -> DbResult<bool> {
        let repo_lock = self.repo_create_lock(db_name);
        let _create_guard = repo_lock.lock().await;
        let _control = self.lock_replication_control().await;
        self.remove_repo_locked(db_name, repo_name, &_control).await
    }

    /// Lock-free variant of [`Self::remove_repo`].
    ///
    /// The `_control` guard parameter ENFORCES that the caller holds the
    /// replication control lock (non-reentrant — never acquired here).
    pub(crate) async fn remove_repo_locked(
        &self,
        db_name: &str,
        repo_name: &str,
        _control: &ReplicationControlGuard<'_>,
    ) -> DbResult<bool> {
        self.finish_renames().await?;
        // S5c-X PR8b-2: refuse DROP of a referenced destination BEFORE any
        // live or durable mutation.
        self.ensure_destinations_unbound(db_name, Some(repo_name), "DROP")
            .await?;
        if let Some(db) = self.get_db(db_name) {
            if !db.has_repo(repo_name) {
                return Ok(false);
            }
            let dir = self.catalogued_repo_dir(db_name, repo_name).await?;
            // Held to the end: removal is scheduled once the row is gone.
            let repos = [(repo_name.to_string(), dir)];
            let _release = self.release_repo_dirs(db_name, &repos).await?;
            let rows = [(db_name.to_string(), repo_name.to_string())];
            self.reclaimer.note_dropped_rows(&rows).await?;
            // Unregistered first, then the repository row, then its tables' rows.
            let removed = db.remove_repo(repo_name).await;
            if removed {
                // RV-DB-6540DC7B: a failed catalogue removal must surface —
                // returning Ok(true) would claim a drop that did not complete.
                self.system_store
                    .remove_repository(db_name, repo_name)
                    .await?;
                self.forget_tables(db_name, Some(repo_name)).await?;
                self.forget_repo_records(&repos).await;
                self.reclaimer.forget_dropped_rows(&rows).await;
            }
            Ok(removed)
        } else {
            Ok(false)
        }
    }

    /// Rename a repository, preserving its tables, data, indexes, and
    /// catalogue metadata (Phase F.3 — RENAME REPO).
    ///
    /// Contract:
    /// - **Logical re-key only** — the in-memory `RepoInstance` is moved
    ///   to the new key in `DbInstance::repos` and its `name` field is
    ///   updated. The repo's physical table stores
    ///   (`__data__<table>` / `__info__<table>` / `__history__<table>`)
    ///   are keyed only by table name *inside* the repo, so they travel
    ///   with the repo under the new logical key at zero cost. No
    ///   `rename_table_stores` is invoked and no drain is needed.
    /// - **Catalogue re-key** — the old `(db, from)` repositories row is
    ///   removed and a new `(db, to)` row is written preserving
    ///   `engine` / `path` / `ResourceMeta`. Every child table's catalogue
    ///   row `(db, from, table)` is likewise re-keyed to `(db, to, table)`.
    ///
    /// Guards (refuse with a typed [`DbError`] instead of leaving
    /// dangling state):
    /// - The source repo must exist; the destination must not.
    pub async fn rename_repo_as(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
        _actor: Actor,
    ) -> DbResult<()> {
        let repo_lock = self.repo_create_lock(db_name);
        let _create_guard = repo_lock.lock().await;
        let control = self.lock_replication_control().await;
        self.rename_repo_locked(db_name, from, to, &control).await
    }

    /// [`rename_repo_as`](Self::rename_repo_as) for a caller that holds the
    /// repo-create lock of `db_name` and replication control.
    pub(in crate::shamir_db) async fn rename_repo_locked(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
        _control: &ReplicationControlGuard<'_>,
    ) -> DbResult<()> {
        let _change = self.hold_off_backup(&format!("rename of repository '{from}'"))?;
        self.finish_renames().await?;
        // S5c-X PR8b-2: refuse RENAME of a destination referenced by a
        // durable subscription binding BEFORE any live or durable mutation.
        self.ensure_destinations_unbound(db_name, Some(from), "RENAME")
            .await?;
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;

        // Existence guards.
        if !db.has_repo(from) {
            return Err(DbError::NotFound(format!(
                "Repository '{}/{}' not found",
                db_name, from
            )));
        }
        if db.has_repo(to) {
            return Err(DbError::Validation(format!(
                "cannot rename repo '{}/{}' to '{}': destination repository already exists",
                db_name, from, to
            )));
        }

        if db
            .get_repo(from)
            .is_some_and(|repo| repo.has_rename_in_doubt())
        {
            return Err(DbError::Conflict(format!(
                "rename in doubt: repository '{db_name}/{from}' contains an unresolved table rename"
            )));
        }

        // Load the persisted repo record to preserve engine/path/meta
        // across the re-key.
        let old_repo_record = self
            .system_store
            .load_repository_record(db_name, from)
            .await?
            .ok_or_else(|| {
                DbError::NotFound(format!(
                    "repository catalogue record for '{}/{}' not found",
                    db_name, from
                ))
            })?;

        let engine = old_repo_record
            .get("engine")
            .and_then(|v| v.as_str())
            .unwrap_or("in_memory")
            .to_string();
        let path = old_repo_record
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let existing_meta = ResourceMeta::from_record(&old_repo_record);
        let existing_durability = durability_from_record(&old_repo_record)?;

        // 1. Persist the new repo catalogue row before `to` is live: a live
        //    name without a row is closed, and a failed save changes nothing.
        //    Write-new-before-remove-old stays (RV-DB-6540DC7B), so a crash
        //    in between leaves the new repo resolvable on reboot.
        let stored = self
            .stored_repository(db_name, from)
            .await?
            .ok_or_else(|| {
                DbError::NotFound(format!(
                    "repository catalogue record for '{db_name}/{from}' not found"
                ))
            })?;
        let rename = PendingRename::repository(db_name, from, to, &stored);
        self.begin_rename(&rename).await?;
        let moved: DbResult<()> = async {
            self.system_store
                .save_repository(
                    db_name,
                    to,
                    &engine,
                    path.as_deref(),
                    &existing_meta,
                    existing_durability.as_ref(),
                )
                .await?;
            // 2. In-memory re-key (no per-table store copy).
            let renamed = db.rename_repo(from, to);
            debug_assert!(renamed, "rename_repo returned false despite has_repo guard");
            // 3. The old row, then every table row.
            self.move_repository_rows(db_name, from, to).await?;
            Ok::<_, DbError>(())
        }
        .await;
        let what = format!("rename of repository '{db_name}/{from}'");
        match moved {
            Ok(()) => self.close_rename(&what).await,
            Err(error) => self.settle_failed_rename(&what, error).await?,
        }

        Ok(())
    }
}
