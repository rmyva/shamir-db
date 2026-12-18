//! [`BatchOp`] — the dispatch enum for all supported batch operations.

use serde::de::{Deserializer, Error as DeError};
use serde::ser::{Error as SerError, Serializer};

use crate::admin::types::schema_migration::SchemaMigrationAdminOp;
use crate::admin::{
    AccessTreeOp, AddGroupMemberOp, AddSchemaRuleOp, AlterBufferConfigOp, AlterFunctionOp,
    AlterRepoOp, AlterSubscriptionOp, BackupStatusOp, BindValidatorOp, CancelBackupOp,
    CancelExportOp, ChangesSinceOp, CheckFunctionOp, ChgrpOp, ChmodOp, ChownOp, CommitMigrationOp,
    CreateDbOp, CreateFunctionFolderOp, CreateFunctionOp, CreateGroupOp, CreateIndexOp,
    CreatePublicationOp, CreateReplicationProfileOp, CreateRepoOp, CreateSubscriptionOp,
    CreateTableOp, CreateValidatorOp, DescribeFunctionOp, DescribeRepoOp, DescribeTableOp,
    DropDbOp, DropFunctionOp, DropGroupOp, DropIndexOp, DropPublicationOp,
    DropReplicationProfileOp, DropRepoOp, DropSubscriptionOp, DropTableOp, DropValidatorOp,
    ExportFunctionOp, ExportStatusOp, GetBufferConfigOp, GetTableSchemaOp, InternerDumpOp,
    InternerTouchOp, ListActivityReq, ListOp, ListPublicationsOp, ListShapeStatsReq,
    ListSubscriptionsOp, ListValidatorsOp, MigrationStatusOp, PurgeHistoryOp, RemoveGroupMemberOp,
    RemoveSchemaRuleOp, RenameDbOp, RenameFunctionFolderOp, RenameFunctionOp, RenameGroupOp,
    RenameIndexOp, RenameRepoOp, RenameTableOp, RenameValidatorOp, ReplicationStatusOp,
    RequestExecId, ResetShapeStatsReq, RollbackMigrationOp, SetBufferConfigOp, SetRetentionOp,
    SetTableSchemaOp, StartBackupOp, StartExportOp, StartMigrationOp, UnbindValidatorOp,
};
use crate::auth::{CreateUserOp, DropUserOp, GrantRoleOp, RevokeRoleOp};
use crate::call::CallOp;
use crate::read::ReadQuery;
use crate::subscribe::{SubscribeOp, UnsubscribeOp};
use crate::wire::codec::WireCodec;
use crate::wire::CursorId;
use crate::write::{DeleteOp, InsertOp, SetOp, UpdateOp};

use crate::batch::for_each_op::ForEachOp;
use crate::batch::sub_batch_op::SubBatchOp;

/// Batch operation - can be a read or a write operation.
///
/// Untrusted request bytes must arrive under the numeric wire codec: the
/// named surface of this DTO is removed (field-id-wire §§3/§14), so both
/// named-mode directions refuse with a static diagnostic before any typed
/// value is produced. Detected by unique numeric key in the wire map:
/// - `from` → Read
/// - `insert_into` → Insert
/// - `update` → Update (has `set` field too, but `update` is the discriminator)
/// - `set` (without `update`) → Set (upsert)
/// - `delete_from` → Delete
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate", named_with = "named_form")]
#[allow(clippy::large_enum_variant)] // dispatch enum: rarely on the stack; boxing cascades through the engine
pub enum BatchOp {
    /// Read query (SELECT).
    Read(ReadQuery),

    /// Insert new records.
    Insert(InsertOp),

    /// Update existing records.
    Update(UpdateOp),

    /// Upsert by key.
    Set(SetOp),

    /// Delete records.
    Delete(DeleteOp),

    // Admin (DDL) operations
    CreateDb(CreateDbOp),
    DropDb(DropDbOp),
    CreateRepo(CreateRepoOp),
    DropRepo(DropRepoOp),
    RenameRepo(RenameRepoOp),
    /// Alter a repository's per-repo settings (durability override patch).
    AlterRepo(AlterRepoOp),
    RenameDb(RenameDbOp),
    CreateTable(CreateTableOp),
    DropTable(DropTableOp),
    RenameTable(RenameTableOp),
    CreateIndex(CreateIndexOp),
    DropIndex(DropIndexOp),
    RenameIndex(RenameIndexOp),
    SetBufferConfig(SetBufferConfigOp),
    GetBufferConfig(GetBufferConfigOp),
    AlterBufferConfig(AlterBufferConfigOp),
    List(ListOp),

    // Migration (online engine change)
    StartMigration(StartMigrationOp),
    CommitMigration(CommitMigrationOp),
    RollbackMigration(RollbackMigrationOp),
    MigrationStatus(MigrationStatusOp),

    // Auth operations
    CreateUser(CreateUserOp),
    DropUser(DropUserOp),
    GrantRole(GrantRoleOp),
    RevokeRole(RevokeRoleOp),

    // Access-control DDL (S3)
    Chmod(ChmodOp),
    Chown(ChownOp),
    Chgrp(ChgrpOp),
    CreateGroup(CreateGroupOp),
    DropGroup(DropGroupOp),
    RenameGroup(RenameGroupOp),
    AddGroupMember(AddGroupMemberOp),
    RemoveGroupMember(RemoveGroupMemberOp),

    /// Read-only access-control tree introspection.
    AccessTree(AccessTreeOp),

    // Function DDL (DDL-A)
    CreateFunction(CreateFunctionOp),
    DropFunction(DropFunctionOp),
    RenameFunction(RenameFunctionOp),
    DescribeFunction(DescribeFunctionOp),
    ExportFunction(ExportFunctionOp),
    CheckFunction(CheckFunctionOp),
    AlterFunction(AlterFunctionOp),

    // Validator DDL (DDL-A)
    CreateValidator(CreateValidatorOp),
    DropValidator(DropValidatorOp),
    RenameValidator(RenameValidatorOp),
    BindValidator(BindValidatorOp),
    UnbindValidator(UnbindValidatorOp),
    ListValidators(ListValidatorsOp),

    // Declarative schema DDL (Phase A)
    SetTableSchema(SetTableSchemaOp),
    AddSchemaRule(AddSchemaRuleOp),
    RemoveSchemaRule(RemoveSchemaRuleOp),
    GetTableSchema(GetTableSchemaOp),

    /// Describe a table — full introspection (schema, indexes, validators,
    /// retention, buffer, access meta) in a single response.
    DescribeTable(DescribeTableOp),

    /// Describe a repository — engine, path, per-repo durability policy.
    DescribeRepo(DescribeRepoOp),

    // Function folder DDL
    CreateFunctionFolder(CreateFunctionFolderOp),
    RenameFunctionFolder(RenameFunctionFolderOp),

    // Per-repo interner introspection / registration (Stage 5d)
    InternerDump(InternerDumpOp),
    InternerTouch(InternerTouchOp),

    /// Imperative history purge (temporal T2).
    PurgeHistory(PurgeHistoryOp),

    /// Change a live table's history-retention policy (temporal T3).
    SetRetention(SetRetentionOp),

    /// One-shot "changes since version V" journal read (temporal T4-changes-since).
    ChangesSince(ChangesSinceOp),

    /// Stored procedure / callable function invocation.
    Call(CallOp),

    /// Nested sub-batch — recursive execution with its own tx scope.
    Batch(SubBatchOp),

    /// Data-dependent loop — recursive execution of a nested batch, once
    /// per element of `over` (Epic04, #653).
    ForEach(ForEachOp),

    /// Subscribe to table change events.
    Subscribe(SubscribeOp),

    /// Cancel an active subscription.
    Unsubscribe(UnsubscribeOp),

    // Replication DDL — publication/subscription model (REPLICATION.md §5.5).
    // These are pure wire/serde DTOs: classification lives here, execution is
    // a separate concern (R1-loop integration). Mutating ops (create/drop/
    // alter) are write-classified; the list/status ops are read-only.
    CreateReplicationProfile(CreateReplicationProfileOp),
    DropReplicationProfile(DropReplicationProfileOp),
    CreatePublication(CreatePublicationOp),
    DropPublication(DropPublicationOp),
    CreateSubscription(CreateSubscriptionOp),
    DropSubscription(DropSubscriptionOp),
    AlterSubscription(AlterSubscriptionOp),
    /// List all publications defined on this node (read-only).
    ListPublications(ListPublicationsOp),
    /// List all subscriptions defined on this node (read-only).
    ListSubscriptions(ListSubscriptionsOp),
    /// Inspect runtime replication status (read-only).
    ReplicationStatus(ReplicationStatusOp),

    /// Application-schema migration admin op (R1c). The inner
    /// [`SchemaMigrationAdminOp`] tags the concrete operation
    /// (`ApplicationSchemaStatus` / `ApplicationSchemaPlan` /
    /// `ApplyApplicationSchemaMigration`). Classification: the status and
    /// plan arms are read-only, the apply arm is a write; authorization is
    /// enforced inside `shamir-db`'s admin handler (Read or Manage on the
    /// target database, design §5.2), so `required_access` returns `None`.
    ApplicationSchema(SchemaMigrationAdminOp),

    /// Node-local online-backup admin ops (R2a step 3a). Superuser-only and
    /// node-local (not database-scoped): authorization is enforced inside
    /// `shamir-server`'s admin handler, so `required_access` returns `None`.
    /// `BackupStatus` is read-only; `StartBackup` / `CancelBackup` are writes.
    StartBackup(StartBackupOp),
    BackupStatus(BackupStatusOp),
    CancelBackup(CancelBackupOp),
    /// Operator activity-view listing (read-only, R4b step 1).
    ListActivity(ListActivityReq),
    /// Online logical-export admin ops (R3 step 2b), bound to the database in
    /// the request envelope. The wire handler requires a SCRAM superuser;
    /// the export runner checks included-scope read/manage ACLs.
    /// `required_access` returns `None`. `ExportStatus` is read-only;
    /// `StartExport` / `CancelExport` are writes.
    StartExport(StartExportOp),
    ExportStatus(ExportStatusOp),
    CancelExport(CancelExportOp),
    /// Cancel an in-flight batch by its server-minted execution id (R4b step 2).
    CancelRequest(RequestExecId),
    /// Operator cancellation of an open interactive transaction by its
    /// activity-view handle (R4b step 3).
    CancelTx(u64),
    /// Operator cancellation of another session's result cursor (R4b step 3).
    CancelCursorAdmin(CursorId),
    /// Per-shape execution statistics for one repository (read-only, R4b
    /// step 4): introspection of the node-local shape registry. Must be the
    /// sole operation of a standalone nontransactional batch; authorization
    /// (`ActivityView` + `Manage`) is enforced in the server handler, so
    /// `required_access` returns `None`. The server answers with
    /// `DbResponse::ShapeStatsPage`.
    ListShapeStats(ListShapeStatsReq),
    /// Wipe one repository's node-local shape registry, including the
    /// `(other)` fold row (R4b step 4). Audited as an admin op, not as data;
    /// it destroys local telemetry only. Must be the sole operation of a
    /// standalone nontransactional batch; authorization is enforced in the
    /// server handler (`ActivityView` + `Manage`), so `required_access`
    /// returns `None`. The server answers with `DbResponse::ShapeStatsReset`.
    ResetShapeStats(ResetShapeStatsReq),
}

mod named_form {
    use super::*;

    /// Design §§3/§14 forbid named request/reply paths; the typed batch
    /// dispatch accepts only the numeric wire codec. The macro has no
    /// configuration to drop the named branch, so the handwritten named
    /// module refuses statically in both directions (no untrusted echo).
    const NAMED_SURFACE_REMOVED: &str =
        "BatchOp requires the numeric wire codec; the named surface is removed";

    pub fn serialize<S: Serializer>(_value: &BatchOp, _serializer: S) -> Result<S::Ok, S::Error> {
        Err(SerError::custom(NAMED_SURFACE_REMOVED))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(_deserializer: D) -> Result<BatchOp, D::Error> {
        Err(DeError::custom(NAMED_SURFACE_REMOVED))
    }
}
