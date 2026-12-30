//! Coverage ledger tying the `shamir` language to the OQL/DDL `BatchOp`
//! enum: every variant is classified exactly once.
//!
//! Evidence: guest gateway `crates/engine/shamir-db/.../db_gateway.rs`
//! (`execute` refuses only `BatchOp::Call`, scope-binds
//! Read/Insert/Update/Set/Delete and passes every other op through to
//! `execute_as` under the actor's rights) and the compiler builtin table
//! `crates/wasm/shamir-lang/src/sem/effects.rs`.

use shamir_query_types::batch::BatchOp;

/// One classification per `BatchOp` variant.
pub enum Classification {
    /// Buildable by a guest procedure through the named shamir builtins.
    /// `probe` is a minimal procedure exercising every named builtin; the
    /// ledger test compiles it at the `Procedures` stage.
    Exposed {
        builtins: &'static [&'static str],
        probe: &'static str,
    },
    /// Not buildable by shamir AND refused by the guest gateway.
    NotExposed(&'static str),
    /// Not buildable by shamir, but the guest gateway passes it through to
    /// the engine under the actor's rights.
    NotExposedGatewayAccepts(&'static str),
}

/// The coverage ledger itself.
///
/// `BatchOp` is `#[non_exhaustive]`, so a wildcard arm is mandatory: an
/// unknown variant is classified as `NotExposed` (refused, never silently
/// exposed) until the ledger gains an explicit arm.
pub fn classify(op: &BatchOp) -> Classification {
    match op {
        BatchOp::Read(_) => Classification::Exposed {
            builtins: &["db_get", "db_query", "batch_read"],
            probe: "@entry procedure p(key: i64) -> i64 { let u: { id: i64 }? = db_get(\"users\", key); let rows: [{ id: i64 }] = db_query(\"users\", null); const b = batch_read(batch(), \"u\", \"users\", { role: \"admin\" }); const resp = db_execute(request(b)); const read: [{ id: i64 }]? = response_rows(resp, \"u\"); if (is_null(u)) { return 0; } return to_i64(len(rows)) + to_i64(len(unwrap(read))); }",
        },
        BatchOp::Insert(_) => Classification::Exposed {
            builtins: &["db_insert", "batch_insert"],
            probe: "@entry procedure p() -> i64 { let stored: { id: i64 } = db_insert(\"users\", { id: 1 }); const b = batch_insert(batch(), \"i\", \"users\", { name: \"Zed\" }); const resp = db_execute(request(b)); return stored.id; }",
        },
        BatchOp::Update(_) => Classification::Exposed {
            builtins: &["batch_update"],
            probe: "@entry procedure p() -> i64 { const b = batch_update(batch(), \"u\", \"users\", { id: 1 }, { name: \"x\" }); const resp = db_execute(request(b)); let count: i64? = response_affected(resp, \"u\"); return is_null(count) ? 0 : unwrap(count); }",
        },
        BatchOp::Delete(_) => Classification::Exposed {
            builtins: &["batch_delete"],
            probe: "@entry procedure p() -> i64 { const b = batch_delete(batch(), \"d\", \"users\", { id: 1 }); const resp = db_execute(request(b)); let count: i64? = response_affected(resp, \"d\"); return is_null(count) ? 0 : unwrap(count); }",
        },
        BatchOp::Set(_) => Classification::NotExposedGatewayAccepts(
            "gap: the gateway scope-binds Set (db_gateway.rs:510), but shamir has no upsert builtin; classify once upsert reaches the language",
        ),
        BatchOp::Call(_) => Classification::NotExposed(
            "the guest db_execute gateway explicitly refuses BatchOp::Call (db_gateway.rs:491-497); shamir reaches stored calls through the host import call_checked (sem/effects.rs:87), so this is not a language gap",
        ),
        BatchOp::Batch(_) => Classification::NotExposedGatewayAccepts(
            "nested sub-batch scoping is a wire/tx construct; the gateway accepts it under the actor's rights, shamir builds flat batches through the batch builder and has no nesting builtin",
        ),
        BatchOp::ForEach(_) => Classification::NotExposedGatewayAccepts(
            "data-dependent loop is a server-side batch construct; the gateway accepts it under the actor's rights, shamir has no loop-batch builtin",
        ),
        BatchOp::Subscribe(_) => Classification::NotExposedGatewayAccepts(
            "event subscription is a session-level construct; the gateway accepts it under the actor's rights, shamir has no subscription builtin",
        ),
        BatchOp::Unsubscribe(_) => Classification::NotExposedGatewayAccepts(
            "event subscription is a session-level construct; the gateway accepts it under the actor's rights, shamir has no subscription builtin",
        ),
        // Database / repo / table / index / buffer-config DDL.
        BatchOp::CreateDb(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::DropDb(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::CreateRepo(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::DropRepo(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::RenameRepo(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::AlterRepo(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::RenameDb(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::CreateTable(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::DropTable(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::RenameTable(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::CreateIndex(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::DropIndex(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::RenameIndex(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::SetBufferConfig(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::GetBufferConfig(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::AlterBufferConfig(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        BatchOp::List(_) => Classification::NotExposedGatewayAccepts(DB_DDL),
        // Auth.
        BatchOp::CreateUser(_) => Classification::NotExposedGatewayAccepts(AUTH),
        BatchOp::DropUser(_) => Classification::NotExposedGatewayAccepts(AUTH),
        BatchOp::GrantRole(_) => Classification::NotExposedGatewayAccepts(AUTH),
        BatchOp::RevokeRole(_) => Classification::NotExposedGatewayAccepts(AUTH),
        // Access-control DDL.
        BatchOp::Chmod(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::Chown(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::Chgrp(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::CreateGroup(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::DropGroup(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::RenameGroup(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::AddGroupMember(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::RemoveGroupMember(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        BatchOp::AccessTree(_) => Classification::NotExposedGatewayAccepts(ACCESS_DDL),
        // Function DDL.
        BatchOp::CreateFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        BatchOp::DropFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        BatchOp::RenameFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        BatchOp::DescribeFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        BatchOp::ExportFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        BatchOp::CheckFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        BatchOp::AlterFunction(_) => Classification::NotExposedGatewayAccepts(FUNCTION_DDL),
        // Validator DDL.
        BatchOp::CreateValidator(_) => Classification::NotExposedGatewayAccepts(VALIDATOR_DDL),
        BatchOp::DropValidator(_) => Classification::NotExposedGatewayAccepts(VALIDATOR_DDL),
        BatchOp::RenameValidator(_) => Classification::NotExposedGatewayAccepts(VALIDATOR_DDL),
        BatchOp::BindValidator(_) => Classification::NotExposedGatewayAccepts(VALIDATOR_DDL),
        BatchOp::UnbindValidator(_) => Classification::NotExposedGatewayAccepts(VALIDATOR_DDL),
        BatchOp::ListValidators(_) => Classification::NotExposedGatewayAccepts(VALIDATOR_DDL),
        // Declarative schema DDL.
        BatchOp::SetTableSchema(_) => Classification::NotExposedGatewayAccepts(SCHEMA_DDL),
        BatchOp::AddSchemaRule(_) => Classification::NotExposedGatewayAccepts(SCHEMA_DDL),
        BatchOp::RemoveSchemaRule(_) => Classification::NotExposedGatewayAccepts(SCHEMA_DDL),
        BatchOp::GetTableSchema(_) => Classification::NotExposedGatewayAccepts(SCHEMA_DDL),
        BatchOp::DescribeTable(_) => Classification::NotExposedGatewayAccepts(SCHEMA_DDL),
        BatchOp::DescribeRepo(_) => Classification::NotExposedGatewayAccepts(SCHEMA_DDL),
        // Function folder DDL.
        BatchOp::CreateFunctionFolder(_) => Classification::NotExposedGatewayAccepts(FOLDER_DDL),
        BatchOp::RenameFunctionFolder(_) => Classification::NotExposedGatewayAccepts(FOLDER_DDL),
        // Interner introspection.
        BatchOp::InternerDump(_) => Classification::NotExposedGatewayAccepts(INTERNER),
        BatchOp::InternerTouch(_) => Classification::NotExposedGatewayAccepts(INTERNER),
        // Temporal.
        BatchOp::PurgeHistory(_) => Classification::NotExposedGatewayAccepts(TEMPORAL),
        BatchOp::SetRetention(_) => Classification::NotExposedGatewayAccepts(TEMPORAL),
        BatchOp::ChangesSince(_) => Classification::NotExposedGatewayAccepts(TEMPORAL),
        // Replication DDL.
        BatchOp::CreateReplicationProfile(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::DropReplicationProfile(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::CreatePublication(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::DropPublication(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::CreateSubscription(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::DropSubscription(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::AlterSubscription(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::ListPublications(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::ListSubscriptions(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        BatchOp::ReplicationStatus(_) => Classification::NotExposedGatewayAccepts(REPLICATION),
        // Application schema migration admin.
        BatchOp::ApplicationSchema(_) => Classification::NotExposedGatewayAccepts(APPLICATION_SCHEMA),
        // Node-local backup admin.
        BatchOp::StartBackup(_) => Classification::NotExposedGatewayAccepts(BACKUP),
        BatchOp::BackupStatus(_) => Classification::NotExposedGatewayAccepts(BACKUP),
        BatchOp::CancelBackup(_) => Classification::NotExposedGatewayAccepts(BACKUP),
        // Activity view.
        BatchOp::ListActivity(_) => Classification::NotExposedGatewayAccepts(ACTIVITY),
        // Logical export admin.
        BatchOp::StartExport(_) => Classification::NotExposedGatewayAccepts(EXPORT),
        BatchOp::ExportStatus(_) => Classification::NotExposedGatewayAccepts(EXPORT),
        BatchOp::CancelExport(_) => Classification::NotExposedGatewayAccepts(EXPORT),
        // Operator cancellation.
        BatchOp::CancelRequest(_) => Classification::NotExposedGatewayAccepts(CANCEL),
        BatchOp::CancelTx(_) => Classification::NotExposedGatewayAccepts(CANCEL),
        BatchOp::CancelCursorAdmin(_) => Classification::NotExposedGatewayAccepts(CANCEL),
        // Per-shape execution statistics.
        BatchOp::ListShapeStats(_) => Classification::NotExposedGatewayAccepts(SHAPE_STATS),
        BatchOp::ResetShapeStats(_) => Classification::NotExposedGatewayAccepts(SHAPE_STATS),
        // Journal holds.
        BatchOp::ListJournalHolds(_) => Classification::NotExposedGatewayAccepts(JOURNAL_HOLDS),
        BatchOp::CancelJournalHold(_) => Classification::NotExposedGatewayAccepts(JOURNAL_HOLDS),
        // The log, the audit log and the metrics of the server.
        BatchOp::ReadLog(_) => Classification::NotExposed(OBSERVE),
        BatchOp::ReadAudit(_) => Classification::NotExposed(OBSERVE),
        BatchOp::ServerMetrics(_) => Classification::NotExposed(OBSERVE),
        // `BatchOp` is `#[non_exhaustive]`: an unknown variant is refused as
        // not exposed until the ledger gains an explicit arm.
        _ => Classification::NotExposed(
            "unknown BatchOp variant: the coverage ledger has no classification for it yet",
        ),
    }
}

const DB_DDL: &str =
    "database/repo/table/index/buffer DDL; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const AUTH: &str =
    "user/role auth admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const ACCESS_DDL: &str =
    "access-control DDL; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const FUNCTION_DDL: &str =
    "function DDL; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const VALIDATOR_DDL: &str =
    "validator DDL; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const SCHEMA_DDL: &str =
    "declarative schema DDL and introspection; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const FOLDER_DDL: &str =
    "function-folder DDL; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const INTERNER: &str =
    "per-repo interner introspection/registration; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const TEMPORAL: &str =
    "temporal history admin (purge/retention/changes-since); the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const REPLICATION: &str =
    "replication DDL/status; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const APPLICATION_SCHEMA: &str =
    "application-schema migration admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const BACKUP: &str =
    "node-local online-backup admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const ACTIVITY: &str =
    "operator activity-view listing; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const OBSERVE: &str =
    "log, audit log and metrics of the server; the guest gateway refuses them and shamir has no builtin to build them";

const EXPORT: &str =
    "logical-export admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const CANCEL: &str =
    "operator cancellation admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const SHAPE_STATS: &str =
    "per-shape statistics admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";

const JOURNAL_HOLDS: &str =
    "journal hold admin; the gateway accepts it under the actor's rights, shamir has no builtin to build it";
