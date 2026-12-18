//! `Batch` entry-registration methods for the DDL / admin op families
//! (database, repository, table, index, function, validator, auth/access,
//! declarative schema, retention, list operations, migration).
//!
//! Pure seam extraction from `batch.rs` (1000-line layout limit): same
//! `impl Batch` surface, no behavior change. Wiring lives in `batch.rs`
//! via `#[path = "op/ddl_entries.rs"] mod ddl_entries;`.

use super::super::handle::Handle;
use super::super::into_batch_op::IntoBatchOp;
use super::super::try_into_batch_op::TryIntoBatchOp;
use super::super::Batch;
use crate::write::BuilderError;

impl Batch {
    // ── DDL: database ──────────────────────────────────────────────

    /// Create a new database.
    pub fn create_db(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Drop a database.
    pub fn drop_db(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: repository ───────────────────────────────────────────

    /// Create a new repository.
    pub fn create_repo(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Drop a repository.
    pub fn drop_repo(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rename a repository.
    pub fn rename_repo(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rename a database (pure catalogue re-key, no file move).
    pub fn rename_db(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: table ────────────────────────────────────────────────

    /// Create a table.
    pub fn create_table(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Drop a table.
    pub fn drop_table(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible table-drop insertion; requires a valid HMAC-gated builder.
    pub fn try_drop_table(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.try_into_batch_op()?, true))
    }

    /// Rename a table.
    pub fn rename_table(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: index ────────────────────────────────────────────────

    /// Create an index on a table.
    pub fn create_index(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Drop an index from a table.
    pub fn drop_index(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible index-drop insertion; requires a valid HMAC-gated builder.
    pub fn try_drop_index(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.try_into_batch_op()?, true))
    }

    /// Rename an index on a table (in-place rekey, no data loss).
    pub fn rename_index(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: function ─────────────────────────────────────────────

    /// Create (or replace) a stored function.
    pub fn create_function(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Insert a gated operation after validating its HMAC tag.
    pub fn try_create_function(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.try_into_batch_op()?, true))
    }

    /// Drop a stored function.
    pub fn drop_function(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rename a stored function.
    pub fn rename_function(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Describe a stored function.
    pub fn describe_function(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Export a stored function's module bytes, source and hash.
    pub fn export_function(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible admission-check insertion; requires exactly one of
    /// `wasm`/`source` on the builder.
    pub fn try_check_function(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.try_into_batch_op()?, true))
    }

    /// Change a stored function's optimization mode.
    pub fn alter_function(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Create a function folder.
    pub fn create_function_folder(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
    ) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rename a function folder (and its descendant subtree).
    pub fn rename_function_folder(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
    ) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: validator ────────────────────────────────────────────

    /// Create (or replace) a validator.
    pub fn create_validator(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Drop a validator.
    pub fn drop_validator(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rename a validator.
    pub fn rename_validator(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Bind a validator to a table.
    pub fn bind_validator(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Unbind a validator from a table.
    pub fn unbind_validator(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List validator bindings for a table.
    pub fn list_validators(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: auth (users + roles) ─────────────────────────────────

    /// Create a user.
    pub fn create_user(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible insertion for any gated builder.
    pub fn try_create_user(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.try_into_batch_op()?, true))
    }

    /// Drop a user.
    pub fn drop_user(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Grant a role to a user.
    pub fn grant_role(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Revoke a role from a user.
    pub fn revoke_role(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: access control ───────────────────────────────────────

    /// Change mode bits on a resource.
    pub fn chmod(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Change owner on a resource.
    pub fn chown(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Change group on a resource.
    pub fn chgrp(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: groups ───────────────────────────────────────────────

    /// Create a new group.
    pub fn create_group(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Drop a group.
    pub fn drop_group(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rename a group.
    pub fn rename_group(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Add a user to a group.
    pub fn add_group_member(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Remove a user from a group.
    pub fn remove_group_member(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
    ) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: buffer config ────────────────────────────────────────

    /// Set the full buffer config for a table.
    pub fn set_buffer_config(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Get the buffer config for a table.
    pub fn get_buffer_config(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Partially alter buffer config for a table.
    pub fn alter_buffer_config(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
    ) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: declarative schema ───────────────────────────────────

    /// Whole-replace a table's declarative schema.
    pub fn set_table_schema(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Add (or replace by path) a single rule in a table's schema.
    pub fn add_schema_rule(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible mirror of [`Batch::add_schema_rule`]: build `op` and add it,
    /// returning a typed error if [`crate::ddl::AddSchemaRuleBuilder`] is
    /// missing its `.rule(...)`.
    pub fn try_add_schema_rule(
        &mut self,
        alias: impl Into<String>,
        op: crate::ddl::AddSchemaRuleBuilder,
        scope: &dyn crate::dict::FieldResolver,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.build(scope)?, true))
    }

    /// Remove a rule from a table's schema by path.
    pub fn remove_schema_rule(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Read a table's declarative schema (introspection).
    pub fn get_table_schema(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Describe a table — full introspection in one response.
    pub fn describe_table(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: retention ─────────────────────────────────────────────

    /// Change a live table's history-retention policy.
    pub fn set_retention(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible set-retention insertion.
    pub fn try_set_retention(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        Ok(self.add_entry(alias, op.try_into_batch_op()?, true))
    }

    /// Imperative one-shot history purge (temporal T4).
    pub fn purge_history(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// One-shot "changes since version V" journal read (temporal T4-changes-since).
    pub fn changes_since(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: list operations ──────────────────────────────────────

    /// List databases.
    pub fn list_databases(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List repositories.
    pub fn list_repos(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List tables in a repository.
    pub fn list_tables(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List indexes on a table.
    pub fn list_indexes(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List users.
    pub fn list_users(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List all registered functions (catalogue-wide).
    pub fn list_functions(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List all registered validators (catalogue-wide).
    pub fn list_all_validators(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
    ) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// List explicitly created function folders.
    pub fn list_function_folders(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
    ) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: access tree ──────────────────────────────────────────

    /// Request the access-control tree.
    pub fn access_tree(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    // ── DDL: migration ────────────────────────────────────────────

    /// Start an online table migration.
    pub fn start_migration(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Commit a running migration.
    pub fn commit_migration(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Rollback a running migration.
    pub fn rollback_migration(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Query the status of a migration.
    pub fn migration_status(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }
}
