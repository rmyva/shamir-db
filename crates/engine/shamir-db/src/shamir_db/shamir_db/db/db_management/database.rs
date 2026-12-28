use crate::access::{Actor, ResourceMeta};
use crate::engine::db_instance::db_instance::DbInstance;
use crate::shamir_db::shamir_db::{
    database_name_case_duplicate, database_name_duplicate_refusal, database_name_refusal_rule,
    ReplicationControlGuard, ShamirDb, SYSTEM_DB_NAME,
};
use crate::shamir_db::system_store::DatabaseIdentity;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

use super::catalogue_repair::PendingRename;
use super::lifecycle_error::{DatabaseLifecycleError, DatabaseLifecycleReservation};

impl ShamirDb {
    /// System-actor convenience wrapper around
    /// [`create_db_as`](Self::create_db_as).
    ///
    /// // SAFETY (wire-reachability, task #546): NEVER call this from a
    /// // wire-reachable path (a server request handler, a new `BatchOp`
    /// // admin handler, etc.) — it stamps the new database's owner as
    /// // `Actor::System` unconditionally, silently bypassing ACL
    /// // attribution for whoever actually issued the request. Every
    /// // wire-reachable admin dispatcher already goes through
    /// // `execute_as(real_actor, ...)` -> `handle_create_db` ->
    /// // `create_db_as_checked(name, real_actor)`, never this bare
    /// // wrapper. This function exists ONLY for offline/CLI tooling and
    /// // test setup that legitimately runs as the system principal —
    /// // grep every call site before adding a new one from
    /// // request-handling code.
    #[doc(hidden)]
    pub async fn create_db(&self, name: &str) -> DbResult<DbInstance> {
        self.create_db_as(name, Actor::System).await
    }

    /// Like `create_db` but stamps the new database's owner as `actor`
    /// instead of `System`. Mode stays `0o777` (open). Creation is
    /// idempotent for an already-live name (the existing instance is
    /// returned untouched); a NEW name is persisted to the catalogue
    /// BEFORE its live registration is published, so a catalogue save
    /// failure propagates and leaves no live registration behind
    /// (RV-DB-6540DC7B); this is the same contract as
    /// [`create_db_as_checked`](Self::create_db_as_checked).
    pub async fn create_db_as(&self, name: &str, actor: Actor) -> DbResult<DbInstance> {
        self.create_db_as_checked(name, actor).await
    }

    /// Catalogue-persist-fallible database creation: serialized against
    /// concurrent creation, rename and drop; existing live names are
    /// idempotent, while a new row is persisted before live publication.
    /// A save may commit before a later flush error; injected fault tests
    /// cover failures before the write.
    pub async fn create_db_as_checked(&self, name: &str, actor: Actor) -> DbResult<DbInstance> {
        // Serialize existence, catalogue persistence and publication against
        // create/rename/drop. Lock order is db_create_lock then control.
        let _control = self.lock_replication_control().await;
        self.finish_renames().await?;

        if let Some(rule) = database_name_refusal_rule(name) {
            return Err(DbError::Validation(format!(
                "database name '{name}' {rule}"
            )));
        }
        // Idempotent exact duplicate: return the ORIGINAL live instance.
        // A differently cased catalogue name is a namespace collision.
        if let Some(existing) = self.get_db(name) {
            return Ok(existing);
        }
        if let Some(existing) =
            database_name_case_duplicate(&self.system_store.load_databases().await?, name)
        {
            return Err(database_name_duplicate_refusal(&existing));
        }
        if self.holds_database(name).await? {
            return Err(DbError::Validation(format!(
                "database name '{name}' is held by repositories left without their database; \
                 `shamir-server doctor --db {name} --apply` restores it"
            )));
        }

        let db = DbInstance::new();
        let identity = DatabaseIdentity::new();
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut m = shamir_types::types::common::new_map();
        m.insert(
            "name".to_string(),
            shamir_types::types::value::QueryValue::Str(name.to_string()),
        );
        m.insert(
            "identity".to_string(),
            QueryValue::Str(identity.to_string()),
        );
        m.insert(
            "created_at".to_string(),
            shamir_types::types::value::QueryValue::Int(created_at as i64),
        );
        let record = shamir_types::types::value::QueryValue::Map(m);
        // Task #2630: hold the ownership gate SHARED across the
        // owner-stamping save (a concurrent `drop user` holds it EXCLUSIVE),
        // re-validating that the owner principal still exists. Rare admin/
        // DDL op, never a per-record hot path.
        let _ownership_gate = self.ownership_gate().read().await;
        self.ensure_owner_alive(&actor).await?;
        // Persist FIRST, publish second: a failed save propagates before
        // any live registration exists, so there is nothing to roll back
        // and no concurrent creator can observe (or delete through a
        // rollback) an unrelated registration.
        self.system_store
            .save_database(name, &record, &ResourceMeta::owned_enforced(actor))
            .await?;
        self.database_identities.insert(name.to_string(), identity);
        self.dbs.insert(name.to_string(), db.clone());
        Ok(db)
    }

    pub async fn remove_db(&self, name: &str) -> DbResult<bool> {
        // Round 2 (A6) lifecycle interlock: ONE lock shared with the
        // subscription catalogue writers, taken here so every existing
        // caller keeps the interlock without changes.
        let _create_guard = self.db_create_lock().lock().await;
        let control = self.lock_replication_control().await;
        let reservation = self
            .reserve_database_lifecycle(name, &control)
            .map_err(|error| error.into_db_error("drop", name))?;
        self.remove_db_locked(name, &control, reservation).await
    }

    /// Resolve the current name under replication control and atomically claim
    /// its identity. The caller keeps replication control through publication.
    pub(in crate::shamir_db) fn reserve_database_lifecycle<'a>(
        &'a self,
        name: &str,
        _control: &ReplicationControlGuard<'_>,
    ) -> Result<DatabaseLifecycleReservation<'a>, DatabaseLifecycleError> {
        let Some(identity) = self.database_identity_for_fence(name) else {
            if name != SYSTEM_DB_NAME && self.has_db(name) {
                return Err(DbError::Internal(format!(
                    "live database '{name}' has no cached identity"
                ))
                .into());
            }
            return Ok(None);
        };
        let guard = self
            .reserve_admin_migration_target(identity)
            .map_err(|code| match code {
                Some(_) => DatabaseLifecycleError::MigrationFence,
                None => DbError::Validation(format!(
                    "another database operation is in progress for '{name}'"
                ))
                .into(),
            })?;
        Ok(Some((identity, guard)))
    }

    /// Complete DROP under replication control, carrying the existing
    /// reservation through catalogue removal without acquiring it again.
    pub(in crate::shamir_db) async fn remove_db_locked(
        &self,
        name: &str,
        _control: &ReplicationControlGuard<'_>,
        reservation: DatabaseLifecycleReservation<'_>,
    ) -> DbResult<bool> {
        if name == SYSTEM_DB_NAME {
            return Ok(false);
        }
        // Before the catalogue is read: the rows may still be under another name.
        self.finish_renames().await?;

        // S5c-X PR8b-2: refuse DROP of a destination referenced by a durable
        // subscription binding BEFORE any live or durable mutation.
        self.ensure_destinations_unbound(name, None, "DROP").await?;

        let Some((identity, _lifecycle)) = reservation else {
            return Ok(false);
        };
        if self.database_identity_for_fence(name) != Some(identity) {
            return Err(DbError::NotFound(format!("Database '{}' not found", name)));
        }
        // The repositories leave with the database: their rows would fail the
        // next start and their directories would keep the data.
        let repos = self.catalogued_repos(name).await?;
        // Held to the end: removal is scheduled once the rows are gone.
        let _release = self.release_repo_dirs(name, &repos).await?;
        let rows: Vec<_> = repos
            .iter()
            .map(|(repo_name, _)| (name.to_string(), repo_name.clone()))
            .collect();
        self.reclaimer.note_dropped_rows(&rows).await?;
        let removed = self.dbs.remove(name).map(|(_, db)| db.retired()).is_some();
        self.database_identities.remove(name);

        if removed {
            // RV-DB-6540DC7B: a failed catalogue removal must surface — returning
            // Ok(true) would claim a drop that did not complete.
            for (repo_name, _) in &repos {
                self.system_store.remove_repository(name, repo_name).await?;
            }
            self.forget_tables(name, None).await?;
            self.forget_repo_records(&repos).await;
            self.reclaimer.forget_dropped_rows(&rows).await;
            self.system_store.remove_database(name).await?;
        }

        Ok(removed)
    }

    /// Thin System-actor wrapper around [`rename_db_as`].
    pub async fn rename_db(&self, from: &str, to: &str) -> DbResult<()> {
        self.rename_db_as(from, to, Actor::System).await
    }

    /// Rename a database — **pure catalogue re-key** (campaign ②.1d,
    /// variant γ). The physical on-disk location of every repository is
    /// stored *inside* its persisted `repositories` row (`path` field)
    /// and re-read from there on boot (`core.rs`), NOT reconstructed from
    /// the database name. So this method:
    ///
    /// 1. Moves the in-memory `DbInstance` from key `from` to key `to`
    ///    in `dbs`. Open repo handles travel with the moved instance;
    ///    their `path` fields are untouched (key invariant γ).
    /// 2. Re-keys the persisted `databases` registry row (write-new-
    ///    before-remove-old so a crash leaves the new row resolvable).
    /// 3. Re-keys EVERY child catalogue row carrying `db_name`:
    ///    `repositories` (preserve `engine`/`path`/`ResourceMeta`) and
    ///    `tables` (preserve `enable_indexes`/`schema`/`schema_validator_id`/
    ///    `schema_version`/`ResourceMeta` via `save_table_meta`).
    ///
    /// **Catalogue completeness (grep-audit of `system_store.rs`):** the
    /// only persisted system-store tables carrying a `db_name` column are
    /// `TABLE_DATABASES` (key `name`), `TABLE_REPOSITORIES`, and
    /// `TABLE_TABLES`. All other catalogues (`settings`, `users`, `roles`,
    /// `functions`, `groups`, `validators`, `function_folders`) are global
    /// and do NOT carry `db_name`. Schema (`schema`/`schema_validator_id`/
    /// `schema_version`) lives as fields inside the `tables` catalogue
    /// record, so re-keying that record via `save_table_meta` preserves
    /// the schema. Indexes are in-memory structures inside the live
    /// `RepoInstance` and travel with the moved `DbInstance` — they are
    /// NOT persisted in a db_name-keyed catalogue.
    ///
    /// Guards (refuse with a typed [`DbError`]):
    /// - `from` must not be `SYSTEM_DB_NAME`.
    /// - The source database must be registered in memory.
    /// - The destination must NOT exist (in-memory AND persisted).
    /// - The source must not carry a live application-schema fence state
    ///   (reserved, live, or in doubt).
    pub async fn rename_db_as(&self, from: &str, to: &str, _actor: Actor) -> DbResult<()> {
        // Hold database-create admission through namespace publication.
        let _create_guard = self.db_create_lock().lock().await;
        let control = self.lock_replication_control().await;
        self.rename_db_locked(from, to, &control)
            .await
            .map_err(|error| error.into_db_error("rename", from))
    }

    pub(in crate::shamir_db) async fn rename_db_locked(
        &self,
        from: &str,
        to: &str,
        control: &ReplicationControlGuard<'_>,
    ) -> Result<(), DatabaseLifecycleError> {
        let _change = self.hold_off_backup(&format!("rename of database '{from}'"))?;
        self.finish_renames().await?;
        let reservation = self.reserve_database_lifecycle(from, control)?;
        // S5c-X PR8b-2: refuse RENAME of a destination referenced by a
        // durable subscription binding BEFORE any live or durable mutation
        // (repo: None — the whole database is the destination set).
        self.ensure_destinations_unbound(from, None, "RENAME")
            .await?;
        if from == SYSTEM_DB_NAME {
            return Err(DbError::Validation(format!(
                "cannot rename the system database '{}'",
                SYSTEM_DB_NAME
            ))
            .into());
        }
        // Source must have a live identity, reserved through the whole re-key.
        let Some((identity, _lifecycle)) = reservation else {
            return Err(DbError::NotFound(format!("Database '{}' not found", from)).into());
        };
        if let Some(rule) = database_name_refusal_rule(to) {
            return Err(DbError::Validation(format!("database name '{to}' {rule}")).into());
        }
        // Destination must be free both in-memory and in the catalogue.
        if self.has_db(to) {
            return Err(DbError::Validation(format!(
                "cannot rename database '{}' to '{}': destination already exists",
                from, to
            ))
            .into());
        }
        if let Some(existing) =
            database_name_case_duplicate(&self.system_store.load_databases().await?, to)
        {
            return Err(database_name_duplicate_refusal(&existing).into());
        }
        if self.system_store.load_database(to).await?.is_some() {
            return Err(DbError::Validation(format!(
                "cannot rename database '{}' to '{}': a persisted database record already exists",
                from, to
            ))
            .into());
        }
        if self.holds_database(to).await? {
            return Err(DbError::Validation(format!(
                "cannot rename database '{from}' to '{to}': repositories left without their \
                 database hold that name"
            ))
            .into());
        }

        // ── (1) databases-registry: the new row first ─────────────────
        // Load the old row, clone it, rewrite "name" → to and persist it
        // under the new key, preserving owner/group/mode via from_record,
        // before `to` is live: a live name without a row is closed. A crash
        // between this and the removal of the old row leaves the new row
        // resolvable; the old row is inert (no live registration).
        let old_db_rec = self
            .system_store
            .load_database(from)
            .await?
            .ok_or_else(|| {
                DbError::NotFound(format!(
                    "database catalogue record for '{}' not found",
                    from
                ))
            })?;
        let mut new_db_rec = old_db_rec.clone();
        if let QueryValue::Map(m) = &mut new_db_rec {
            m.insert("name".to_string(), QueryValue::Str(to.to_string()));
        }
        let db_meta = ResourceMeta::from_record(&old_db_rec);
        let rename = PendingRename::database(from, to, &old_db_rec);
        self.begin_rename(&rename).await?;
        let moved: DbResult<()> = async {
            self.system_store
                .save_database(to, &new_db_rec, &db_meta)
                .await?;

            // ── (2) In-memory re-key ──────────────────────────────────
            // DbInstance has no internal `name` field (only `repos` +
            // `scalars`), so a pure map move is sufficient — open handles
            // travel with the Arc-cloned instance.
            let inst = self
                .dbs
                .remove(from)
                .map(|(_, v)| v.retired())
                .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", from)))?;
            self.database_identities.remove(from);
            self.database_identities.insert(to.to_string(), identity);
            self.dbs.insert(to.to_string(), inst);

            // ── (3) The old row, the child rows and the bindings ──────
            self.move_database_rows(from, to).await?;
            Ok::<_, DbError>(())
        }
        .await;
        let what = format!("rename of database '{from}'");
        match moved {
            Ok(()) => self.close_rename(&what).await,
            Err(error) => self.settle_failed_rename(&what, error).await?,
        }

        Ok(())
    }
}
