//! Admin handlers: CreateTable, DropTable, CreateIndex, DropIndex.

use crate::access::{Action, ResourcePath};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use crate::types::value::QueryValue;
use shamir_types::mpack;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, db_error_to_batch, repl_guard_error_to_batch};
use super::scope_pin::NameHeld;

impl ShamirAdminExecutor {
    pub(super) async fn handle_create_table(
        &self,
        op: &crate::query::admin::CreateTableOp,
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

        // Auth runs BEFORE the if_not_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a table they
        // have no Create right on already exists, by toggling if_not_exists
        // (or relying on the duplicate-error path) and observing the
        // distinguishable outcomes (silent {"existed": true} no-op / "exists"
        // error vs access_denied). This is a pre-auth existence oracle
        // otherwise. Mirrors #989's fix for handle_drop_index/handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.repo.clone()),
                Action::Create,
            )
            .await
            .map_err(err_access)?;

        let _control = self
            .shamir
            .lock_replication_control_for(&self.db_name, &op.repo)
            .await;
        self.shamir
            .finish_renames()
            .await
            .map_err(db_error_to_batch)?;
        if let Some(repo) = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| db.get_repo(&op.repo))
        {
            repo.check_table_rename_fence(&op.create_table)
                .map_err(|e| BatchError::QueryError {
                    alias: String::new(),
                    message: e.to_string(),
                    code: e.code().map(str::to_owned),
                })?;
        }
        // Check existence for if_not_exists / duplicate guard.
        if let Some(db) = self.shamir.get_db(&self.db_name) {
            if db.has_table(&op.repo, &op.create_table) {
                if op.if_not_exists {
                    return Ok(admin_result(mpack!({
                        "created_table": @(QueryValue::Str(op.create_table.clone())),
                        "repo": @(QueryValue::Str(op.repo.clone())),
                        "created": false,
                        "existed": true,
                    })))?;
                }
                return Err(err_code(
                    "exists",
                    format!(
                        "Table '{}' already exists in repository '{}'",
                        op.create_table, op.repo
                    ),
                ));
            }
        }
        // Refused before the table exists: a table left behind by a refused
        // create would keep no history.
        if let Some(ref dto) = op.retention {
            dto.validate().map_err(err)?;
        }
        // Route through ShamirDb so the table is persisted to the
        // catalogue and survives a restart (I.2).
        // With rules or retention, the row that commits the table comes with
        // both: a crash cannot leave the table without them.
        let rules = op.schema.as_deref().unwrap_or_default();
        let retention = op
            .retention
            .as_ref()
            .map(crate::engine::repo::to_mvcc_retention);
        if rules.is_empty() && retention.is_none() {
            self.shamir
                .add_table_as_locked::<true>(
                    &self.db_name,
                    &op.repo,
                    &op.create_table,
                    false,
                    self.actor.clone(),
                    &_control,
                )
                .await
                .map_err(|e| err(e.to_string()))?;
        } else {
            self.create_table_with_schema(&op.repo, &op.create_table, rules, retention)
                .await?;
        }

        Ok(admin_result(mpack!({
            "created_table": @(QueryValue::Str(op.create_table.clone())),
            "repo": @(QueryValue::Str(op.repo.clone())),
            "created": true,
            "existed": false,
        })))?
    }

    pub(super) async fn handle_drop_table(
        &self,
        op: &crate::query::admin::DropTableOp,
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

        // Auth runs BEFORE the if_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a table they
        // have no Delete right on exists, by toggling if_exists and observing
        // the distinguishable outcomes (silent {"existed": false} no-op vs
        // access_denied). This is a pre-auth existence oracle otherwise.
        // Mirrors #989's fix for handle_drop_index/handle_rename_index.
        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.drop_table);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.drop_table.clone()),
                Action::Delete,
            )
            .await
            .map_err(err_access)?;

        let _control = self
            .shamir
            .lock_replication_control_for(&self.db_name, &op.repo)
            .await;
        held.require(self.live_repo(&op.repo), &op.drop_table)?;
        self.claim.claim()?;
        // The guards below read the catalogue under the live names.
        self.shamir
            .finish_renames()
            .await
            .map_err(db_error_to_batch)?;
        if let Some(repo) = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| db.get_repo(&op.repo))
        {
            repo.check_table_rename_fence(&op.drop_table)
                .map_err(|e| BatchError::QueryError {
                    alias: String::new(),
                    message: e.to_string(),
                    code: e.code().map(str::to_owned),
                })?;
        }
        // if_exists early-exit: missing db or missing table → no-op.
        if op.if_exists {
            let exists = self
                .shamir
                .get_db(&self.db_name)
                .is_some_and(|db| db.has_table(&op.repo, &op.drop_table));
            if !exists {
                return Ok(admin_result(mpack!({
                    "dropped_table": @(QueryValue::Str(op.drop_table.clone())),
                    "existed": false,
                })))?;
            }
        }

        // Phase D.3 — reverse-FK drop guard.
        //
        // Refuse to drop a table that is still referenced by another table's
        // foreign key (any action — Restrict, Cascade, SetNull, NoAction).
        // Dropping a referenced parent would orphan the child FK and leave
        // dangling references.
        //
        // Discovery reads the PERSISTED catalogue schema from the system-store
        // (not the in-memory `TableManager` binding cache). The admin path's
        // `DbInstance` and the engine execute-path instance keep independent
        // in-memory buffers, so a validator binding just written through the
        // execute-path compile step is not reliably visible on the admin
        // handle. The catalogue is the coherent source of truth — every
        // `set_table_schema` commits the FK there before this guard runs.
        let Some(db) = self.shamir.get_db(&self.db_name) else {
            return Err(err(format!("Database '{}' not found", self.db_name)));
        };
        self.shamir
            .reject_drop_if_fk_reference(&self.db_name, &op.repo, &op.drop_table)
            .await
            .map_err(|e| match e {
                crate::DbError::Validation(message) => err_code("still_referenced", message),
                other => err(other.to_string()),
            })?;
        // Before the cascade: a refusal leaves the indexes in place.
        self.shamir
            .ensure_table_unnamed(&self.db_name, &op.repo, &op.drop_table, "DROP TABLE")
            .await
            .map_err(self.holder_error_mapper().await)?;
        // A cascade removes the indexes, then the table: one step for a backup,
        // which would otherwise restore the table with half of them.
        let _change = op
            .cascade
            .then(|| self.shamir.hold_off_backup("drop table"))
            .transpose()
            .map_err(|e| err_code("tx_conflict", e.to_string()))?;
        if op.cascade {
            if let Ok(table) = db.get_table(&op.repo, &op.drop_table).await {
                // F-3 (#1030): hold `ddl_admission` (via `begin_write_barrier`)
                // for this WHOLE block of direct index-registry mutations.
                // Pre-fix, these manager-level primitives
                // (`index_manager_ref().drop_index`/`drop_unique_index`,
                // `sorted_indexes().drop_index`, `index2_registry().remove_by_id`)
                // bypassed the barrier `TableManager`'s own
                // `drop_index`/`drop_unique_index`/`drop_sorted_index`/
                // `drop_index2` wrappers take — violating the precondition
                // `IndexRegistry::insert`'s doc comment states every
                // registry-mutating DDL op must uphold (see
                // `crates/index/shamir-index/src/registry.rs`, "# Precondition"):
                // a concurrent `CREATE INDEX` could race this cascade's
                // direct drops to the same next generation-counter value,
                // un-serialized. One `begin_write_barrier` acquisition
                // covering the entire block (not four separate ones, which
                // would only serialize against itself) restores that
                // guarantee. Bit choice: `REGULAR_INDEX_CREATE` — the same
                // single `ddl_admission` mutex backs every bit
                // (`begin_write_barrier`'s Step 0), so any one existing bit
                // is sufficient for the admission serialization this fix
                // needs; no new bit is minted since the table is about to
                // be removed entirely regardless of which writers see the
                // slow path via this specific bit. The raw manager
                // primitives the sweep uses do NOT themselves acquire
                // `ddl_admission`/`unique_write_lock` (confirmed by reading
                // `TableManager::drop_index`/`drop_unique_index`/
                // `drop_sorted_index`/`drop_index2`, which call these exact
                // primitives AFTER already taking the barrier) — so
                // acquiring it once cannot re-enter the non-reentrant
                // `tokio::sync::Mutex`.
                //
                // S5c-X: the sweep itself is engine-owned now — the facade
                // acquires repo admission and
                // `TableManager::drop_all_indexes_for_table_removal_admitted`
                // runs the identical barrier + raw primitive sequence
                // internally (write_receipt/admission/admitted_ops.rs).
                let repo_instance = db
                    .get_repo(&op.repo)
                    .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
                let permit = repo_instance
                    .write_domain()
                    .admit()
                    .await
                    .map_err(|e| err(e.to_string()))?;
                table
                    .drop_all_indexes_for_table_removal_admitted(&permit)
                    .await
                    .map_err(|e| err(e.to_string()))?;
                // Release repo admission before the rest of the DROP TABLE
                // flow (non-reentrant repository write mutex).
                drop(permit);
            }
        }

        let removed = self
            .shamir
            .drop_table_cleaning_validators_locked(
                &self.db_name,
                &op.repo,
                &op.drop_table,
                &_control,
            )
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "dropped_table": @(QueryValue::Str(op.drop_table.clone())),
            "existed": @(QueryValue::Bool(removed)),
        })))?
    }

    pub(super) async fn handle_rename_table(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::RenameTable(op) = batch_op else {
            unreachable!("handle_rename_table called with non-RenameTable op");
        };

        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth: Write on the source table (rename mutates the table's
        // identity). Mirrors the function/validator rename auth path.
        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.rename_table);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.rename_table.clone(),
                ),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        let _control = self
            .shamir
            .lock_replication_control_for(&self.db_name, &op.repo)
            .await;
        held.require(self.live_repo(&op.repo), &op.rename_table)?;
        self.claim.claim()?;
        self.shamir
            .rename_table_as_locked(
                &self.db_name,
                &op.repo,
                &op.rename_table,
                &op.to,
                self.actor.clone(),
                &_control,
            )
            .await
            .map_err(self.holder_error_mapper().await)?;
        Ok(admin_result(mpack!({
            "renamed_table": @(QueryValue::Str(op.rename_table.clone())),
            "to": @(QueryValue::Str(op.to.clone())),
            "repo": @(QueryValue::Str(op.repo.clone())),
        })))?
    }

    pub(super) async fn handle_create_index(
        &self,
        op: &crate::query::admin::CreateIndexOp,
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

        let held = NameHeld::observe(
            &self.actor,
            self.pinned
                .get(&op.repo)
                .cloned()
                .or_else(|| self.live_repo(&op.repo)),
            &op.table,
        );
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.table.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        // The index paths' field ids are resolved through this instance.
        let repo = self
            .pinned
            .resolve(&db, &op.repo)
            .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
        let table = repo
            .get_table(&op.table)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(Some(repo.clone()), &op.table)?;
        // Inject the per-DB scalar resolver so create_index_v2 can validate
        // user-registered trusted_pure scalars for functional indexes.
        table
            .set_scalar_resolver(shamir_funclib::scalar_resolver::ScalarResolver::new(
                std::sync::Arc::clone(db.scalars()),
            ))
            .await;

        // Check if the index already exists (for if_not_exists / dup guard).
        //
        // Checked across ALL FOUR index families (regular, unique, sorted,
        // index2) via the shared cross-family helper — not just the
        // base_index family `op.unique` selects. Before F-4 (#1029) this
        // probed only `unique_index_exists`/`index_exists`, so sorted/fts/
        // vector/functional CREATE never observed an existing SAME-family
        // duplicate here; control fell through into
        // `create_sorted_index_with_include`/`create_index_v2`, where R0-C's
        // own cross-family preflight (`any_index_exists`) unconditionally
        // errors regardless of `if_not_exists`. Using the same helper here
        // makes `IF NOT EXISTS` a correct no-op for every family.
        let already_exists = table.any_index_exists(&op.create_index).await;
        if already_exists {
            if op.if_not_exists {
                return Ok(admin_result(mpack!({
                    "created_index": @(QueryValue::Str(op.create_index.clone())),
                    "table": @(QueryValue::Str(op.table.clone())),
                    "repo": @(QueryValue::Str(op.repo.clone())),
                    "created": false,
                    "existed": true,
                })))?;
            }
            return Err(err_code(
                "exists",
                format!(
                    "Index '{}' already exists on table '{}'",
                    op.create_index, op.table
                ),
            ));
        }

        // A replicated table cannot carry an index: the next event would stop
        // the subscription.
        self.shamir
            .ensure_destinations_unbound(&self.db_name, Some(&op.repo), "CREATE INDEX on")
            .await
            .map_err(|error| match error {
                // Table rights do not reveal the replication configuration.
                crate::DbError::ReplicationDestinationBound { .. } => BatchError::query_coded(
                    "",
                    "replication_destination_bound",
                    "cannot CREATE INDEX: the repository is the destination of a replication \
                     subscription, and a replicated table cannot carry an index",
                ),
                other => repl_guard_error_to_batch(other),
            })?;

        // IdPath segments are published field ids — reverse-resolve each
        // through the table's dictionary (a nameless id is corruption).
        let view = table.info_store_read_view();
        let mut field_names: Vec<Vec<String>> = Vec::with_capacity(op.fields.len());
        for path in &op.fields {
            let mut names = Vec::with_capacity(path.segments().len());
            for seg in path.segments() {
                let name = view
                    .interner_str(seg.get())
                    .await
                    .map_err(|e| err(e.to_string()))?
                    .ok_or_else(|| {
                        err(format!("field id {} has no dictionary spelling", seg.get()))
                    })?;
                names.push(name);
            }
            field_names.push(names);
        }
        // For single-segment paths, join as dot-separated for create_index API
        let paths: Vec<String> = field_names
            .iter()
            .map(|segments| segments.join("."))
            .collect();
        let path_refs: Vec<&str> = paths.iter().map(|s| s.as_str()).collect();
        let include_names: Vec<Vec<String>> = {
            let mut out = Vec::with_capacity(op.include.len());
            for path in &op.include {
                let mut names = Vec::with_capacity(path.segments().len());
                for seg in path.segments() {
                    let name = view
                        .interner_str(seg.get())
                        .await
                        .map_err(|e| err(e.to_string()))?
                        .ok_or_else(|| {
                            err(format!("field id {} has no dictionary spelling", seg.get()))
                        })?;
                    names.push(name);
                }
                out.push(names);
            }
            out
        };

        check_create_index_shape(op)?;

        // Before it holds a backup off, and while it can still be given up: the
        // drain may need long to apply a commit that broke off.
        let permit = self
            .claim
            .unless_given_up(table.admit_index_create(op))
            .await?
            .map_err(|e| err(e.to_string()))?;

        // An index is built outside the barrier a backup seals the repository
        // with: a copy taken meanwhile would hold it half built.
        let _change = self
            .shamir
            .hold_off_backup("create index")
            .map_err(|e| err_code("tx_conflict", e.to_string()))?;
        self.claim.claim()?;

        if op.index_type.as_deref().is_some_and(|t| t != "btree") {
            table
                .create_index_v2_admitted(op, &permit)
                .await
                .map_err(|e| err(e.to_string()))?;
            return Ok(admin_result(mpack!({
                "created_index": @(QueryValue::Str(op.create_index.clone())),
                "table": @(QueryValue::Str(op.table.clone())),
                "index_type": @(op.index_type.as_deref().map(|t| QueryValue::Str(t.to_string())).unwrap_or(QueryValue::Null)),
            })))?;
        }

        if op.sorted {
            table
                .create_sorted_index_with_include_admitted(
                    &op.create_index,
                    &path_refs,
                    include_names,
                    &permit,
                )
                .await
                .map_err(|e| err(e.to_string()))?;
        } else if op.unique {
            table
                .create_unique_index_admitted(&op.create_index, &path_refs, &permit)
                .await
                .map_err(|e| err(e.to_string()))?;
        } else {
            table
                .create_index_admitted(&op.create_index, &path_refs, &permit)
                .await
                .map_err(|e| err(e.to_string()))?;
        }

        Ok(admin_result(mpack!({
            "created_index": @(QueryValue::Str(op.create_index.clone())),
            "table": @(QueryValue::Str(op.table.clone())),
            "unique": @(QueryValue::Bool(op.unique)),
            "sorted": @(QueryValue::Bool(op.sorted)),
        })))?
    }
}

/// The refusals of CREATE INDEX that the operation alone decides; a migration
/// plan asks them before anything is journaled.
pub(in crate::shamir_db::execute) fn check_create_index_shape(
    op: &crate::query::admin::CreateIndexOp,
) -> Result<(), BatchError> {
    let err = |msg: String| BatchError::QueryError {
        alias: String::new(),
        message: msg,
        code: None,
    };

    // P1-6 (#970): cross-type validation that runs for EVERY index_type.
    // The original 3 checks below (sorted&&unique, include&&!sorted,
    // sorted+multi-field) only run in the btree branch — i.e. AFTER the
    // non-btree early return below — so a non-btree index_type silently
    // ignored `.unique()`, `.sorted()`, and cross-family options (e.g.
    // `.unique().index_type("vector")` silently created a non-unique
    // vector index). These new checks close that gap.
    //
    // The exact wording is mirrored in
    // `CreateIndexBuildError::Display` (Rust try_build) and the TS
    // `createIndex()` builder so a caller sees the same explanation
    // everywhere.
    let itype = op.index_type.as_deref();
    let non_btree = matches!(itype, Some("vector") | Some("fts") | Some("functional"));

    // 1. At least one field for ANY index type.
    if op.fields.is_empty() {
        return Err(err("CREATE INDEX requires at least one field".to_string()));
    }
    // 2. `unique` is only meaningful for btree/hash indexes.
    if op.unique && non_btree {
        return Err(err(format!(
            "`unique` is not supported for '{}' indexes; only btree/hash indexes can be unique",
            itype.unwrap()
        )));
    }
    // 3. `sorted` is only meaningful for btree indexes.
    if op.sorted && non_btree {
        return Err(err(format!(
            "`sorted` is not supported for '{}' indexes",
            itype.unwrap()
        )));
    }
    // 4. Vector index requires a positive dimension.
    if itype == Some("vector") && (op.vector_dim.is_none() || op.vector_dim == Some(0)) {
        return Err(err("vector index requires `vector_dim` > 0".to_string()));
    }
    // 5. Vector metric must be a recognized value.
    if itype == Some("vector") {
        if let Some(m) = op.vector_metric.as_deref() {
            if !matches!(m, "l2" | "dot" | "cosine") {
                return Err(err(format!(
                    "unknown vector_metric '{}'; expected 'l2', 'dot', or 'cosine'",
                    m
                )));
            }
        }
    }
    // 6. Vector-specific options are only valid for vector indexes.
    if itype != Some("vector")
        && (op.vector_dim.is_some()
            || op.vector_metric.is_some()
            || op.vector_quantization.is_some())
    {
        return Err(err(
            "vector_dim/vector_metric/vector_quantization are only valid for 'vector' indexes"
                .to_string(),
        ));
    }
    // 7. FTS-specific options are only valid for FTS indexes.
    if itype != Some("fts") && (op.fts_tokenizer.is_some() || op.fts_language.is_some()) {
        return Err(err(
            "fts_tokenizer/fts_language are only valid for 'fts' indexes".to_string(),
        ));
    }
    // 8. Functional-specific options are only valid for functional indexes.
    if itype != Some("functional") && (op.functional_op.is_some() || op.functional_args.is_some()) {
        return Err(err(
            "functional_op/functional_args are only valid for 'functional' indexes".to_string(),
        ));
    }
    // 9. `include` (covering index) is only meaningful for sorted btree indexes.
    if !op.include.is_empty() && non_btree {
        return Err(err(format!(
            "`include` is not supported for '{}' indexes; covering fields are \
             only valid for sorted indexes",
            itype.unwrap()
        )));
    }

    if itype.is_some_and(|kind| kind != "btree") {
        return Ok(());
    }
    if op.sorted && op.unique {
        return Err(err("Index cannot be both sorted and unique".to_string()));
    }
    if !op.include.is_empty() && !op.sorted {
        return Err(err("include is only valid for sorted indexes".to_string()));
    }
    if op.sorted && op.fields.len() != 1 {
        return Err(err(
            "Sorted index requires exactly one field (composite TBD)".to_string(),
        ));
    }
    Ok(())
}
