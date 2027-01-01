//! Admin handlers: CreateDb, DropDb, CreateRepo, DropRepo.

use crate::access::{Action, ResourcePath};
use crate::engine::repo::durability_policy::{effective_wal_segment_bytes, resolve};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;

use crate::engine::table::TableConfig;
use crate::query::batch::BatchError;
use crate::query::read::QueryResult;
use crate::types::value::QueryValue;
#[cfg(feature = "fjall")]
use shamir_storage::durable_dir::open_dir_synced;
use shamir_types::mpack;
#[cfg(feature = "fjall")]
use std::path::Path;

use super::admin_db_schema_migration::{
    schema_migration_lifecycle_code, schema_migration_lifecycle_refusal_message,
};
use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, repl_guard_error_to_batch, validate_name_component};

/// The directory of a database, durable before a repository goes into it.
#[cfg(feature = "fjall")]
async fn create_db_dir(db_dir: &Path) -> std::io::Result<()> {
    let db_dir = db_dir.to_path_buf();
    tokio::task::spawn_blocking(move || open_dir_synced(&db_dir))
        .await
        .map_err(std::io::Error::other)?
}

impl ShamirAdminExecutor {
    pub(super) async fn handle_create_db(
        &self,
        op: &crate::query::admin::CreateDbOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        validate_name_component(&op.create_db, "db_name")?;

        // Auth runs BEFORE the if_not_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a database
        // they have no Create right on already exists, by toggling
        // if_not_exists (or relying on the duplicate-error path) and observing
        // the distinguishable outcomes (silent {"existed": true} no-op /
        // "exists" error vs access_denied). This is a pre-auth existence
        // oracle otherwise. Mirrors #989's fix for handle_drop_index/
        // handle_rename_index.
        self.shamir
            .authorize_access(&self.actor, &ResourcePath::Root, Action::Create)
            .await
            .map_err(err_access)?;
        // TOCTOU close (task #546): hold `db_create_lock` across the WHOLE
        // exists-check -> create sequence, so two concurrent
        // `CREATE DATABASE` (or `IF NOT EXISTS`) calls for the SAME name
        // can't both observe "does not exist" and both proceed to create.
        // The audit framed this as narrow (create already happens under an
        // internal per-instance lock, so ACL is respected end-to-end) — this
        // is an idempotency/race-on-the-exists-check hazard, not a rights
        // bypass; the lock is global (not per-name) since db creation is
        // rare, mirroring `group_id_lock`'s established pattern.
        let _create_guard = self.shamir.db_create_lock().lock().await;

        if self.shamir.has_db(&op.create_db) {
            if op.if_not_exists {
                return Ok(admin_result(mpack!({
                    "created": false,
                    "existed": true,
                    "db": @(QueryValue::Str(op.create_db.clone()))
                })))?;
            }
            return Err(err_code(
                "exists",
                format!("Database '{}' already exists", op.create_db),
            ));
        }
        self.shamir
            .create_db_as_checked(&op.create_db, self.actor.clone())
            .await
            .map_err(|error| match error {
                crate::DbError::Validation(message) => err_code("validation", message),
                other => err_code(
                    other.code().unwrap_or("persist_failed"),
                    format!("failed to persist database '{}': {}", op.create_db, other),
                ),
            })?;
        Ok(admin_result(mpack!({
            "created": true,
            "existed": false,
            "db": @(QueryValue::Str(op.create_db.clone()))
        })))?
    }

    pub(super) async fn handle_drop_db(
        &self,
        op: &crate::query::admin::DropDbOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Refused before queueing for the locks; asked again under them.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::database(op.drop_db.clone()),
                Action::Delete,
            )
            .await
            .map_err(err_access)?;

        // Lock order: namespace -> replication control -> migration slot.
        // Keep the authorized name stable through child enumeration and DROP.
        let _create_guard = self.shamir.db_create_lock().lock().await;
        let control = self.shamir.lock_replication_control().await;

        // Auth runs BEFORE the if_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a database
        // they have no Delete right on exists, by toggling if_exists and
        // observing the distinguishable outcomes (silent {"existed": false}
        // no-op vs access_denied). This is a pre-auth existence oracle
        // otherwise. Mirrors #989's fix for handle_drop_index/handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::database(op.drop_db.clone()),
                Action::Delete,
            )
            .await
            .map_err(err_access)?;
        self.claim.claim()?;

        // if_exists early-exit: missing db → no-op (a missing database cannot
        // carry a marker, so no in-doubt check is skipped here).
        if op.if_exists && !self.shamir.has_db(&op.drop_db) {
            return Ok(admin_result(mpack!({
                "dropped": @(QueryValue::Str(op.drop_db.clone())),
                "existed": false,
            })))?;
        }

        // Preserve the initial fence refusal before checking bindings. This
        // read is not admission: a migration can still win before reservation.
        if self.shamir.schema_migration_lifecycle_blocked(&op.drop_db) {
            return Err(BatchError::query_coded(
                "",
                schema_migration_lifecycle_code(),
                schema_migration_lifecycle_refusal_message("drop", &op.drop_db),
            ));
        }

        // Round 2 (A6): hoist the binding guard BEFORE any cascade mutation —
        // a `DROP DATABASE … CASCADE` over a bound destination is refused
        // with the typed error before any repo/table is dropped.
        self.shamir
            .ensure_destinations_unbound(
                &op.drop_db,
                None,
                // Round 7 item 8: the refusal must name the EXACT operation.
                if op.cascade {
                    "DROP DATABASE CASCADE"
                } else {
                    "DROP DATABASE"
                },
            )
            .await
            .map_err(self.holder_error_mapper().await)?;

        // Round-5 T6 test seam: parked INSIDE the interlock after the
        // binding check — a moved lock acquisition turns the T6 assertions
        // red.
        #[cfg(test)]
        if self
            .shamir
            .cascade_pause
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.shamir.cascade_arrived.notify_one();
            self.shamir.cascade_release.notified().await;
        }

        let db = self.shamir.get_db(&op.drop_db);
        let repos = db.as_ref().map_or_else(Vec::new, |db| db.list_repos());
        let children: Vec<_> = if let Some(db) = db.filter(|_| op.cascade) {
            repos
                .iter()
                .map(|repo| (repo, db.list_tables(repo).unwrap_or_default()))
                .collect()
        } else {
            Vec::new()
        };
        // Reserve after enumerating all children and before the first mutation.
        // Keep ownership through the final live and durable database removal.
        let reservation = self
            .shamir
            .reserve_database_lifecycle(&op.drop_db, &control)
            .map_err(|error| {
                error.into_batch_error("drop", &op.drop_db, repl_guard_error_to_batch)
            })?;
        if !op.cascade && !repos.is_empty() {
            return Err(err_code(
                "still_referenced",
                format!(
                    "cannot drop database '{}': still has repositories: {:?}",
                    op.drop_db, repos
                ),
            ));
        }
        for (repo_name, tables) in children {
            let mut table_failures = Vec::new();
            for table_name in &tables {
                if let Err(e) = self
                    .shamir
                    .drop_table_cleaning_validators_locked(
                        &op.drop_db,
                        repo_name,
                        table_name,
                        &control,
                    )
                    .await
                {
                    table_failures.push(format!(
                        "{}/{}/{}: {}",
                        op.drop_db, repo_name, table_name, e
                    ));
                }
            }
            if !table_failures.is_empty() {
                // Attempt all tables in this repo, then stop before removing it.
                return Err(err_code(
                    "cascade_drop_failed",
                    format!(
                        "cannot drop database '{}': cascade table drops failed: {}",
                        op.drop_db,
                        table_failures.join("; ")
                    ),
                ));
            }
            self.shamir
                .remove_repo_locked(&op.drop_db, repo_name, &control)
                .await
                .map_err(self.holder_error_mapper().await)?;
        }
        let removed = self
            .shamir
            .remove_db_locked(&op.drop_db, &control, reservation)
            .await
            .map_err(self.holder_error_mapper().await)?;
        Ok(admin_result(mpack!({
            "dropped": @(QueryValue::Str(op.drop_db.clone())),
            "existed": @(QueryValue::Bool(removed)),
        })))?
    }

    pub(super) async fn handle_create_repo(
        &self,
        op: &crate::query::admin::CreateRepoOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // F-43 (#851): the wire DTO exposes `path`, but the server ALWAYS
        // computes the on-disk repo directory itself (`data_root/<db>/<repo>`,
        // numbered while that is taken; see the engine arms below). Silently discarding a client-supplied
        // path is an API-honesty bug — a caller that sets `.path(...)` believes
        // it chose the storage location while the server would use a different
        // one and return success with no warning. Reject it loudly instead.
        // (Path validation/allowlisting is a separate, larger feature with its
        // own security review; this P1 task's scope is just to stop ignoring
        // the field. `op.path == None`, the common case, is unaffected.)
        if op.path.is_some() {
            return Err(err_code(
                "unsupported_field",
                "CreateRepo.path is not supported: the server always resolves the storage \
                 location internally (data_root/<db>/<repo>)"
                    .to_string(),
            ));
        }

        validate_name_component(&self.db_name, "db_name")?;
        validate_name_component(&op.create_repo, "repo_name")?;

        // Auth runs BEFORE the if_not_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a repository
        // they have no Create right on already exists, by toggling
        // if_not_exists (or relying on the duplicate-error path) and observing
        // the distinguishable outcomes (silent {"existed": true} no-op /
        // "exists" error vs access_denied). This is a pre-auth existence
        // oracle otherwise. Mirrors #989's fix for handle_drop_index/
        // handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::Database {
                    db: self.db_name.clone(),
                },
                Action::Create,
            )
            .await
            .map_err(err_access)?;

        // TOCTOU close (task #546): hold a per-db lock across the WHOLE
        // exists-check -> create sequence, so two concurrent
        // `CREATE REPO` (or `IF NOT EXISTS`) calls for the same (db, repo)
        // name can't both observe "does not exist" and both proceed to
        // create. Keyed by `db_name` (not globally) so repo creation in
        // unrelated databases doesn't serialise against each other — mirrors
        // `admin_user_locks`'s per-key get-or-insert-then-lock pattern.
        let repo_lock = self.shamir.repo_create_lock(&self.db_name);
        let _create_guard = repo_lock.lock().await;

        let _control = self.shamir.lock_replication_control().await;
        // Check existence for if_not_exists / duplicate guard. A missing
        // parent database must surface as a structured unknown_db error —
        // never silently skip the probe and let add_repo fail untagged.
        if let Some(db) = self.shamir.get_db(&self.db_name) {
            if db.has_repo(&op.create_repo) {
                if op.if_not_exists {
                    return Ok(admin_result(mpack!({
                        "created_repo": @(QueryValue::Str(op.create_repo.clone())),
                        "created": false,
                        "existed": true,
                    })))?;
                }
                return Err(err_code(
                    "exists",
                    format!(
                        "Repository '{}' already exists in database '{}'",
                        op.create_repo, self.db_name
                    ),
                ));
            }
        } else {
            return Err(err_code(
                "unknown_db",
                format!("Database '{}' not found", self.db_name),
            ));
        }

        // S5c-X PR1b part 2: validate the durability override EARLY —
        // before any mutation (no repo directory, no catalogue row). A
        // rejected override must leave everything untouched.
        if let Some(over) = op.durability.as_ref() {
            resolve(
                &self.shamir.durability_policy(),
                Some(over),
                effective_wal_segment_bytes(),
            )
            .map_err(|e| err_code(e.code().unwrap_or("invalid_request"), e.to_string()))?;
        }

        let factory = match op.engine.as_deref() {
            Some("in_memory") => BoxRepoFactory::in_memory(),
            #[cfg(feature = "fjall")]
            Some("fjall") | None => {
                // Durable default: if the home has a data_root,
                // use a fjall directory under data_root/<db>/<repo>.
                // In-memory home (tests) falls back to in_memory.
                match self.shamir.data_root() {
                    Some(root) => {
                        let db_dir = root.join(&self.db_name);
                        create_db_dir(&db_dir).await.map_err(|e| {
                            err(format!(
                                "failed to create repo directory '{}': {}",
                                db_dir.display(),
                                e
                            ))
                        })?;
                        let path = self
                            .shamir
                            .fresh_repo_dir(&db_dir, &op.create_repo)
                            .await
                            .map_err(|e| err(e.to_string()))?;
                        BoxRepoFactory::fjall(path)
                    }
                    None => BoxRepoFactory::in_memory(),
                }
            }
            #[cfg(feature = "fjall")]
            Some("hybrid") => {
                // Unlike the `fjall`/`None` arm above, `hybrid` does NOT
                // fall back to `in_memory()` when there's no `data_root`.
                // An explicit `ENGINE 'hybrid'` request is an explicit
                // durability promise for the table config mirror
                // (`__info__`/`__interner__`) — silently downgrading to
                // fully-ephemeral would violate exactly that promise, so
                // this must be a loud, clear error instead.
                match self.shamir.data_root() {
                    Some(root) => {
                        let db_dir = root.join(&self.db_name);
                        create_db_dir(&db_dir).await.map_err(|e| {
                            err(format!(
                                "failed to create repo directory '{}': {}",
                                db_dir.display(),
                                e
                            ))
                        })?;
                        let path = self
                            .shamir
                            .fresh_repo_dir(&db_dir, &op.create_repo)
                            .await
                            .map_err(|e| err(e.to_string()))?;
                        BoxRepoFactory::hybrid(path)
                    }
                    None => {
                        return Err(err(
                            "engine 'hybrid' requires a data_root (this ShamirDb home has none): \
                             hybrid mirrors table config to a durable fjall directory, so there \
                             is nowhere to put it without a data_root"
                                .to_string(),
                        ));
                    }
                }
            }
            #[cfg(not(feature = "fjall"))]
            None => {
                if self.shamir.data_root().is_some() {
                    return Err(err(
                        "Unsupported engine 'fjall': backend not enabled".to_string()
                    ));
                }
                BoxRepoFactory::in_memory()
            }
            Some(other) => {
                return Err(err(format!(
                    "Unsupported engine '{}'. Supported: in_memory, fjall, hybrid.",
                    other
                )));
            }
        };

        let mut config = RepoConfig::new(&op.create_repo, factory);
        for table_name in &op.tables {
            let table = TableConfig::new(table_name).with_new_store_id();
            table
                .validate_store_name()
                .map_err(|error| err(error.to_string()))?;
            config = config.add_table(table);
        }

        self.shamir
            .add_repo_as_with_durability_locked::<true>(
                &self.db_name,
                config,
                self.actor.clone(),
                op.durability.as_ref(),
                &_control,
            )
            .await
            .map_err(|e| err_code(e.code().unwrap_or("persist_failed"), e.to_string()))?;
        Ok(admin_result(mpack!({
            "created_repo": @(QueryValue::Str(op.create_repo.clone())),
            "created": true,
            "existed": false,
        })))?
    }

    pub(super) async fn handle_drop_repo(
        &self,
        op: &crate::query::admin::DropRepoOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth runs BEFORE the if_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a repository
        // they have no Delete right on exists, by toggling if_exists and
        // observing the distinguishable outcomes (silent {"existed": false}
        // no-op vs access_denied). This is a pre-auth existence oracle
        // otherwise. Mirrors #989's fix for handle_drop_index/handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.drop_repo.clone()),
                Action::Delete,
            )
            .await
            .map_err(err_access)?;

        // if_exists early-exit: missing db or repo → no-op.
        if op.if_exists {
            let exists = self
                .shamir
                .get_db(&self.db_name)
                .is_some_and(|db| db.has_repo(&op.drop_repo));
            if !exists {
                return Ok(admin_result(mpack!({
                    "dropped_repo": @(QueryValue::Str(op.drop_repo.clone())),
                    "existed": false,
                })))?;
            }
        }

        // P1-A cascade interlock: hold the replication control lock ONCE
        // across the binding check AND every destructive step below, so a
        // concurrent CREATE SUBSCRIPTION can never bind the destination
        // mid-cascade.
        let _control = self.shamir.lock_replication_control().await;
        self.claim.claim()?;

        // Round 2 (A6): hoist the binding guard BEFORE the child-table
        // cascade loop — a `DROP REPO … CASCADE` over a bound destination is
        // refused with the typed error before any table is dropped.
        self.shamir
            .ensure_destinations_unbound(
                &self.db_name,
                Some(&op.drop_repo),
                // Round 7 item 8: the refusal must name the EXACT operation.
                if op.cascade {
                    "DROP REPO CASCADE"
                } else {
                    "DROP REPO"
                },
            )
            .await
            .map_err(self.holder_error_mapper().await)?;

        // Round-5 T6 test seam: parked INSIDE the interlock after the
        // binding check — a moved lock acquisition turns the T6 assertions
        // red.
        #[cfg(test)]
        if self
            .shamir
            .cascade_pause
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.shamir.cascade_arrived.notify_one();
            self.shamir.cascade_release.notified().await;
        }

        // Referential integrity: check for child tables.
        if let Some(db) = self.shamir.get_db(&self.db_name) {
            if let Ok(tables) = db.list_tables(&op.drop_repo) {
                if !tables.is_empty() {
                    if !op.cascade {
                        return Err(err_code(
                            "still_referenced",
                            format!(
                                "cannot drop repository '{}': still has tables: {:?}",
                                op.drop_repo, tables
                            ),
                        ));
                    }
                    // Cascade: remove every table first, collecting per-
                    // table errors (every drop is attempted); the repo
                    // removal below runs only if none failed.
                    let mut table_failures: Vec<String> = Vec::new();
                    for table_name in &tables {
                        if let Err(e) = self
                            .shamir
                            .drop_table_cleaning_validators_locked(
                                &self.db_name,
                                &op.drop_repo,
                                table_name,
                                &_control,
                            )
                            .await
                        {
                            table_failures.push(format!("{}/{}: {}", self.db_name, table_name, e));
                        }
                    }
                    if !table_failures.is_empty() {
                        return Err(err_code(
                            "cascade_drop_failed",
                            format!(
                                "cannot drop repository '{}': cascade table drops failed: {}",
                                op.drop_repo,
                                table_failures.join("; ")
                            ),
                        ));
                    }
                }
            }
        }
        // Route through ShamirDb so the repo's catalogue record is
        // removed from the system store and the repo does not
        // resurrect on the next open (symmetry with CreateRepo). The
        // control lock is already held, so use the _locked variant.
        let removed = self
            .shamir
            .remove_repo_locked(&self.db_name, &op.drop_repo, &_control)
            .await
            .map_err(self.holder_error_mapper().await)?;
        Ok(admin_result(mpack!({
            "dropped_repo": @(QueryValue::Str(op.drop_repo.clone())),
            "existed": @(QueryValue::Bool(removed)),
        })))?
    }

    pub(super) async fn handle_rename_repo(
        &self,
        op: &crate::query::admin::RenameRepoOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        validate_name_component(&op.rename_repo, "repo_name")?;
        validate_name_component(&op.to, "repo_name")?;

        // Auth: Write on the source repo (rename mutates the repo's
        // identity). Mirrors rename_table's auth path.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.rename_repo.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        // Structured missing-entity guards: a missing parent db or source
        // repo must be a typed unknown_db/unknown_repo fault, not an
        // untagged lower-layer error. Booleans only — no DbInstance Arc is
        // held across the rename await below.
        let db_present = self.shamir.get_db(&self.db_name).is_some();
        let repo_present = db_present
            && self
                .shamir
                .get_db(&self.db_name)
                .is_some_and(|db| db.has_repo(&op.rename_repo));
        if !db_present {
            return Err(err_code(
                "unknown_db",
                format!("Database '{}' not found", self.db_name),
            ));
        }
        if !repo_present {
            return Err(err_code(
                "unknown_repo",
                format!("Repository '{}' not found", op.rename_repo),
            ));
        }

        let repo_lock = self.shamir.repo_create_lock(&self.db_name);
        let _create_guard = repo_lock.lock().await;
        let control = self.shamir.lock_replication_control().await;
        self.claim.claim()?;
        self.shamir
            .rename_repo_locked(&self.db_name, &op.rename_repo, &op.to, &control)
            .await
            .map_err(self.holder_error_mapper().await)?;

        Ok(admin_result(mpack!({
            "renamed_repo": @(QueryValue::Str(op.rename_repo.clone())),
            "to": @(QueryValue::Str(op.to.clone())),
        })))?
    }

    pub(super) async fn handle_rename_db(
        &self,
        op: &crate::query::admin::RenameDbOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        validate_name_component(&op.rename_db, "db_name")?;
        validate_name_component(&op.to, "db_name")?;
        // Refused before queueing for the locks; asked again under them.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::database(op.rename_db.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;
        // Match direct RENAME's lock order and authorize the name that will
        // actually be re-keyed, not a previous registration of that name.
        let _create_guard = self.shamir.db_create_lock().lock().await;
        let control = self.shamir.lock_replication_control().await;

        // Auth: Write on the source database (rename mutates the db's
        // identity). Mirrors handle_drop_db's auth path (db-level), but
        // uses Write as rename is a mutation, not a delete.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::database(op.rename_db.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        // Structured missing-entity guard: the source db must exist before
        // the rename is attempted.
        if self.shamir.get_db(&op.rename_db).is_none() {
            return Err(err_code(
                "unknown_db",
                format!("Database '{}' not found", op.rename_db),
            ));
        }

        self.claim.claim()?;
        let holder_error = self.holder_error_mapper().await;
        self.shamir
            .rename_db_locked(&op.rename_db, &op.to, &control)
            .await
            .map_err(|error| error.into_batch_error("rename", &op.rename_db, holder_error))?;

        Ok(admin_result(mpack!({
            "renamed_db": @(QueryValue::Str(op.rename_db.clone())),
            "to": @(QueryValue::Str(op.to.clone())),
        })))?
    }
}
