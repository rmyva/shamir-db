//! Batch execution entry point for ShamirDb.
//!
//! All sub-modules are declared here with `#[path]` so their module paths
//! stay `crate::shamir_db::execute::<name>` regardless of the on-disk
//! grouping (topical folders: `admin_ddl`, `admin_db`, `admin_meta`, `core`).
//!
//! Families:
//!
//! - DDL & schema (`admin_ddl/`) — CreateTable/DropTable, indexes, users &
//!   roles, validators, functions, interners, SetTableSchema &
//!   schema-catalogue codec
//! - DB/repo lifecycle (`admin_db/`) — CreateDb, DropDb, CreateRepo,
//!   DropRepo, migrations, retention, replication, visibility sampling
//! - Misc admin ops (`admin_meta/`) — buffer config, List, DescribeTable,
//!   access (chmod/chown/groups)
//! - Core plumbing (`core/`) — dispatcher, tx ops, shared helpers, table
//!   resolver, function invoker, ambient interner sync
//! - `repo_admin/` — repo durability, db_execute, quarantine caches
//! - `replication_seed/` — replication seeding sub-system (public re-export)

// ── admin_ddl/ — DDL, schema, users/roles, validators, functions ───────────

#[path = "admin_ddl/admin_table_index.rs"]
mod admin_table_index;

#[path = "admin_ddl/admin_index_ops.rs"]
mod admin_index_ops;

#[path = "admin_ddl/admin_users_roles.rs"]
mod admin_users_roles;

#[path = "admin_ddl/admin_validator.rs"]
mod admin_validator;

#[path = "admin_meta/admin_function.rs"]
mod admin_function;

#[path = "admin_meta/admin_function_wire.rs"]
mod admin_function_wire;

#[path = "admin_meta/admin_interner.rs"]
mod admin_interner;

#[path = "admin_ddl/admin_schema.rs"]
mod admin_schema;

#[path = "admin_ddl/schema_codec.rs"]
mod schema_codec;

#[path = "admin_ddl/schema/rule_admission.rs"]
mod rule_admission;

// ── admin_db/ — DB/repo lifecycle, migration, retention, replication ───────

#[path = "admin_db/admin_db_repo.rs"]
mod admin_db_repo;

#[path = "admin_db/admin_retention.rs"]
mod admin_retention;

#[path = "admin_db/admin_replication.rs"]
mod admin_replication;

pub use db_execute::AdminExecOptions;
pub use db_tx::TxExecOptions;
#[cfg(test)]
pub(crate) use db_tx::{
    TxCallPause, TX_BATCH_TX_ID, TX_COMMIT_CALL_PAUSE, TX_EXECUTE_PIN_PAUSE,
    TX_TEMPORAL_DRAIN_PAUSE,
};
pub(in crate::shamir_db) use function_invoker::CALLER_POLICY;

// R1c 2b-3a reorg: the three schema-migration handler files moved into the
// topical subfolder `admin_db/schema_migration/` (a re-export-only `mod.rs`
// plus `schema_migration.rs`, `plan.rs`, `apply.rs`, `fence.rs`); the parent
// folder stays within the 7-entry layout limit.
#[path = "admin_db/schema_migration/mod.rs"]
pub(in crate::shamir_db) mod admin_db_schema_migration;

#[path = "admin_db/visibility_sample/mod.rs"]
mod visibility_sample;

// ── admin_meta/ — buffer config, list, describe, access ────────────────────

#[path = "admin_meta/admin_buffer.rs"]
mod admin_buffer;

#[path = "admin_meta/admin_list.rs"]
mod admin_list;

#[path = "admin_meta/admin_describe.rs"]
mod admin_describe;

#[path = "admin_meta/admin_access.rs"]
mod admin_access;

// ── core/ — dispatcher, tx plumbing, shared helpers ────────────────────────

#[path = "core/admin_dispatch.rs"]
mod admin_dispatch;

#[path = "core/db_tx.rs"]
mod db_tx;

#[path = "core/helpers.rs"]
mod helpers;

#[path = "core/table_resolver.rs"]
mod table_resolver;

#[path = "core/scope_pin/mod.rs"]
mod scope_pin;

#[path = "core/function_invoker.rs"]
mod function_invoker;

// ── repo_admin/ — repo durability, db execute, quarantine ──────────────────

#[path = "repo_admin/admin_repo_durability.rs"]
mod admin_repo_durability;

#[path = "repo_admin/db_execute.rs"]
mod db_execute;

#[path = "repo_admin/quarantine_helpers/mod.rs"]
mod quarantine_helpers;

#[path = "repo_admin/quarantine_cache.rs"]
pub(crate) mod quarantine_cache;

// ── replication seeding & tests ────────────────────────────────────────────

pub(crate) mod replication_seed;

#[cfg(test)]
#[path = "admin_db/tests/mod.rs"]
mod admin_db_tests;
#[cfg(test)]
#[path = "core/tests/mod.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::dict_scope;

#[cfg(test)]
pub(crate) use quarantine_cache::SKIP_READ_QUARANTINE_FOR_TEST;
pub(crate) use quarantine_cache::{skip_read_quarantine_for_test, ResyncQuarantineCache};
