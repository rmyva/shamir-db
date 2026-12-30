//! [`BatchOp`] — the dispatch enum for all supported batch operations.

use serde::de::{Deserializer, Error as DeError, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};
use crate::admin::types::schema_migration::SchemaMigrationAdminOp;
use crate::admin::{
    AccessTreeOp, AddGroupMemberOp, AddSchemaRuleOp, AlterBufferConfigOp, AlterFunctionOp,
    AlterRepoOp, AlterSubscriptionOp, BackupStatusOp, BindValidatorOp, CancelBackupOp,
    CancelExportOp, CancelJournalHoldOp, ChangesSinceOp, CheckFunctionOp, ChgrpOp, ChmodOp,
    ChownOp, CreateDbOp, CreateFunctionFolderOp, CreateFunctionOp, CreateGroupOp, CreateIndexOp,
    CreatePublicationOp, CreateReplicationProfileOp, CreateRepoOp, CreateSubscriptionOp,
    CreateTableOp, CreateValidatorOp, DescribeFunctionOp, DescribeRepoOp, DescribeTableOp,
    DropDbOp, DropFunctionOp, DropGroupOp, DropIndexOp, DropPublicationOp,
    DropReplicationProfileOp, DropRepoOp, DropSubscriptionOp, DropTableOp, DropValidatorOp,
    ExportFunctionOp, ExportStatusOp, GetBufferConfigOp, GetTableSchemaOp, InternerDumpOp,
    InternerTouchOp, ListActivityReq, ListJournalHoldsOp, ListOp, ListPublicationsOp,
    ListShapeStatsReq, ListSubscriptionsOp, ListValidatorsOp, PurgeHistoryOp, RemoveGroupMemberOp,
    RemoveSchemaRuleOp, RenameDbOp, RenameFunctionFolderOp, RenameFunctionOp, RenameGroupOp,
    RenameIndexOp, RenameRepoOp, RenameTableOp, RenameValidatorOp, ReplicationStatusOp,
    RequestExecId, ResetShapeStatsReq, SetBufferConfigOp, SetRetentionOp, SetTableSchemaOp,
    StartBackupOp, StartExportOp, UnbindValidatorOp,
};
use crate::auth::{CreateUserOp, DropUserOp, GrantRoleOp, RevokeRoleOp};
use crate::call::CallOp;
use crate::read::filter::filter_enum::numeric_serde::{
    next_numeric_value, NumericKeys, NumericValue,
};
use crate::read::ReadQuery;
use crate::subscribe::{SubscribeOp, UnsubscribeOp};
use crate::wire::codec::entry::{context_member, context_member_error};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};
use crate::wire::CursorId;
use crate::write::{DeleteOp, InsertOp, SetOp, UpdateOp};

use crate::batch::depth_guard::BatchOpDepthGuard;
use crate::batch::for_each_op::ForEachOp;
use crate::batch::sub_batch_op::SubBatchOp;

/// Batch operation - can be a read or a write operation.
///
/// Untrusted request bytes are accepted only through the numeric wire
/// grammar (field-id-wire §§3/§14): each variant is a one-entry map
/// `{unsigned id: payload}` and named keys are refused statically.
///
/// `#[non_exhaustive]`: batch operations grow with new features, so
/// downstream `match`es must carry a wildcard arm that refuses an unknown
/// operation (e.g. return a planner/handler error), never silently accept it.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // dispatch enum: rarely on the stack; boxing cascades through the engine
#[non_exhaustive]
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
    /// The journal holds of one repository of the request's database
    /// (read-only, superuser).
    ListJournalHolds(ListJournalHoldsOp),
    /// Cancel a journal hold (superuser; audited). Node-local operator state,
    /// like the other cancellations: not a data write.
    CancelJournalHold(CancelJournalHoldOp),
    /// Lines of the server log (read-only, superuser). Like the two below it is
    /// about the node, not a database, and must be the sole operation of a
    /// standalone nontransactional batch. The server answers with
    /// `DbResponse::ReadLog`.
    ReadLog(ReadLogReq),
    /// Records of the audit log (read-only, superuser; audited itself). The
    /// server answers with `DbResponse::ReadAudit`.
    ReadAudit(ReadAuditReq),
    /// The current metrics of the server (read-only, superuser). The server
    /// answers with `DbResponse::ServerMetrics`.
    ServerMetrics(ServerMetricsReq),
}

/// Numeric-only payload writer for [`BatchOp`] serialize arms: the default
/// wraps the payload in [`NumericValue`]; `@ raw` / `@ foreach` / `@ subscribe`
/// instead delegate to the payload's own numeric serializer (recursion
/// adapters are omitted on cycle edges).
macro_rules! serialize_numeric_batch_op_payload {
    ($serializer:ident, $id:literal, $value:ident @ raw) => {
        encode_batch_op_entry($serializer, $id, $value)
    };
    ($serializer:ident, $id:literal, $value:ident @ foreach) => {
        encode_batch_op_entry(
            $serializer,
            $id,
            &crate::batch::for_each_op::ForEachOpWire($value),
        )
    };
    ($serializer:ident, $id:literal, $value:ident @ subscribe) => {
        encode_batch_op_entry(
            $serializer,
            $id,
            &crate::subscribe::subscribe_op::SubscribeOpWire($value),
        )
    };
    ($serializer:ident, $id:literal, $value:ident) => {
        encode_batch_op_entry($serializer, $id, &NumericValue($value))
    };
}

/// Writes the one-entry `{id: payload}` map of a single variant.
///
/// Kept out of line: nested batches recurse through the dispatch `match`, and
/// inlining every arm there would charge each nesting level the stack of all
/// variants instead of the one being written.
#[inline(never)]
fn encode_batch_op_entry<S: Serializer, T: Serialize + ?Sized>(
    serializer: S,
    id: i32,
    payload: &T,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&id, payload)?;
    map.end()
}

/// Reads the payload of a single variant; out of line for the same reason as
/// [`encode_batch_op_entry`].
#[inline(never)]
fn decode_batch_op_payload<'de, T: Deserialize<'de>, A: MapAccess<'de>>(
    map: &mut A,
    id: u64,
    name: &'static str,
    wrap: fn(T) -> BatchOp,
) -> Result<BatchOp, A::Error> {
    match next_numeric_value::<T, _>(map) {
        Ok(payload) => Ok(wrap(payload)),
        Err(error) => Err(context_member("BatchOp", id, Some(name), error)),
    }
}

/// Numeric-only serde for [`BatchOp`]: the single table below fixes the
/// variant ids, payloads, encode/decode arms and visitor so ids and order
/// cannot drift (field-id-wire §§3/§14).
macro_rules! batch_op_table {
    ($( $id:literal => $variant:ident ( $payload:ty ) $( @ $wire:ident )? ),+ $(,)?) => {
        impl Serialize for BatchOp {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                match self {
                    $(
                        BatchOp::$variant(value) => {
                            serialize_numeric_batch_op_payload!(serializer, $id, value $( @ $wire )?)
                        }
                    )+
                }
            }
        }

        /// Strict unsigned numeric identifier of a [`BatchOp`] variant.
        struct BatchOpId(u64);

        impl<'de> Deserialize<'de> for BatchOpId {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct IdVisitor;

                impl<'de> Visitor<'de> for IdVisitor {
                    type Value = BatchOpId;

                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("an unsigned enum id")
                    }

                    fn visit_u8<E: DeError>(self, v: u8) -> Result<Self::Value, E> {
                        self.visit_u64(u64::from(v))
                    }

                    fn visit_u16<E: DeError>(self, v: u16) -> Result<Self::Value, E> {
                        self.visit_u64(u64::from(v))
                    }

                    fn visit_u32<E: DeError>(self, v: u32) -> Result<Self::Value, E> {
                        self.visit_u64(u64::from(v))
                    }

                    fn visit_u64<E: DeError>(self, id: u64) -> Result<Self::Value, E> {
                        Ok(BatchOpId(id))
                    }

                    fn visit_i8<E: DeError>(self, _: i8) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_i16<E: DeError>(self, _: i16) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_i32<E: DeError>(self, _: i32) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_i64<E: DeError>(self, _: i64) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_i128<E: DeError>(self, _: i128) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_str<E: DeError>(self, _: &str) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_borrowed_str<E: DeError>(self, _: &'de str) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_string<E: DeError>(self, _: String) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_bytes<E: DeError>(self, _: &[u8]) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_borrowed_bytes<E: DeError>(self, _: &'de [u8]) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }

                    fn visit_byte_buf<E: DeError>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }
                }

                deserializer.deserialize_identifier(IdVisitor)
            }
        }

        struct BatchOpVisitor;

        impl<'de> Visitor<'de> for BatchOpVisitor {
            type Value = BatchOp;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }

            fn visit_u64<E: DeError>(self, id: u64) -> Result<Self::Value, E> {
                match id {
                    $(
                        // Bare payload id: the variant has a payload, so the
                        // one-entry map wrapper is required.
                        $id => Err(context_member_error(
                            "BatchOp",
                            id,
                            Some(stringify!($variant)),
                            EXTERNAL_ENUM_INVALID_SHAPE,
                        )),
                    )+
                    _ => Err(context_member_error(
                        "BatchOp",
                        id,
                        None,
                        EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }

            fn visit_i8<E: DeError>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i16<E: DeError>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i32<E: DeError>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i64<E: DeError>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_i128<E: DeError>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let _depth = BatchOpDepthGuard::enter::<A::Error>()?;
                let id = match map.next_key::<BatchOpId>()? {
                    Some(BatchOpId(id)) => id,
                    None => return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE)),
                };
                // `?` stays outside the match: per arm it would reserve one more
                // `BatchOp` on the stack for every variant.
                let op = match id {
                    $(
                        $id => decode_batch_op_payload::<$payload, _>(
                            &mut map,
                            id,
                            stringify!($variant),
                            BatchOp::$variant,
                        ),
                    )+
                    _ => {
                        return Err(context_member_error(
                            "BatchOp",
                            id,
                            None,
                            EXTERNAL_ENUM_INVALID_IDENTIFIER,
                        ))
                    }
                }?;
                if map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(context_member_error(
                        "BatchOp",
                        id,
                        None,
                        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(op)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_bool<E: DeError>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_f32<E: DeError>(self, _: f32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_f64<E: DeError>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_char<E: DeError>(self, _: char) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_str<E: DeError>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_borrowed_str<E: DeError>(self, _: &'de str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_string<E: DeError>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_bytes<E: DeError>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_borrowed_bytes<E: DeError>(self, _: &'de [u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_byte_buf<E: DeError>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_unit<E: DeError>(self) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }

            fn visit_none<E: DeError>(self) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }

        impl<'de> Deserialize<'de> for BatchOp {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                NumericKeys::new(deserializer).deserialize_any(BatchOpVisitor)
            }
        }
    };
}

batch_op_table!(
    0 => Read(ReadQuery), 1 => Insert(InsertOp), 2 => Update(UpdateOp), 3 => Set(SetOp),
    4 => Delete(DeleteOp), 5 => CreateDb(CreateDbOp), 6 => DropDb(DropDbOp),
    7 => CreateRepo(CreateRepoOp), 8 => DropRepo(DropRepoOp), 9 => RenameRepo(RenameRepoOp),
    10 => AlterRepo(AlterRepoOp), 11 => RenameDb(RenameDbOp), 12 => CreateTable(CreateTableOp),
    13 => DropTable(DropTableOp), 14 => RenameTable(RenameTableOp), 15 => CreateIndex(CreateIndexOp),
    16 => DropIndex(DropIndexOp), 17 => RenameIndex(RenameIndexOp),
    18 => SetBufferConfig(SetBufferConfigOp), 19 => GetBufferConfig(GetBufferConfigOp),
    20 => AlterBufferConfig(AlterBufferConfigOp), 21 => List(ListOp),
    26 => CreateUser(CreateUserOp), 27 => DropUser(DropUserOp), 28 => GrantRole(GrantRoleOp),
    29 => RevokeRole(RevokeRoleOp), 30 => Chmod(ChmodOp), 31 => Chown(ChownOp), 32 => Chgrp(ChgrpOp),
    33 => CreateGroup(CreateGroupOp), 34 => DropGroup(DropGroupOp), 35 => RenameGroup(RenameGroupOp),
    36 => AddGroupMember(AddGroupMemberOp), 37 => RemoveGroupMember(RemoveGroupMemberOp),
    38 => AccessTree(AccessTreeOp), 39 => CreateFunction(CreateFunctionOp),
    40 => DropFunction(DropFunctionOp), 41 => RenameFunction(RenameFunctionOp),
    42 => DescribeFunction(DescribeFunctionOp), 43 => ExportFunction(ExportFunctionOp),
    44 => CheckFunction(CheckFunctionOp), 45 => AlterFunction(AlterFunctionOp),
    46 => CreateValidator(CreateValidatorOp), 47 => DropValidator(DropValidatorOp),
    48 => RenameValidator(RenameValidatorOp), 49 => BindValidator(BindValidatorOp),
    50 => UnbindValidator(UnbindValidatorOp), 51 => ListValidators(ListValidatorsOp),
    52 => SetTableSchema(SetTableSchemaOp), 53 => AddSchemaRule(AddSchemaRuleOp),
    54 => RemoveSchemaRule(RemoveSchemaRuleOp), 55 => GetTableSchema(GetTableSchemaOp),
    56 => DescribeTable(DescribeTableOp), 57 => DescribeRepo(DescribeRepoOp),
    58 => CreateFunctionFolder(CreateFunctionFolderOp),
    59 => RenameFunctionFolder(RenameFunctionFolderOp), 60 => InternerDump(InternerDumpOp),
    61 => InternerTouch(InternerTouchOp), 62 => PurgeHistory(PurgeHistoryOp),
    63 => SetRetention(SetRetentionOp), 64 => ChangesSince(ChangesSinceOp), 65 => Call(CallOp),
    66 => Batch(SubBatchOp) @ raw, 67 => ForEach(ForEachOp) @ foreach,
    68 => Subscribe(SubscribeOp) @ subscribe,
    69 => Unsubscribe(UnsubscribeOp), 70 => CreateReplicationProfile(CreateReplicationProfileOp),
    71 => DropReplicationProfile(DropReplicationProfileOp),
    72 => CreatePublication(CreatePublicationOp), 73 => DropPublication(DropPublicationOp),
    74 => CreateSubscription(CreateSubscriptionOp), 75 => DropSubscription(DropSubscriptionOp),
    76 => AlterSubscription(AlterSubscriptionOp), 77 => ListPublications(ListPublicationsOp),
    78 => ListSubscriptions(ListSubscriptionsOp), 79 => ReplicationStatus(ReplicationStatusOp),
    80 => ApplicationSchema(SchemaMigrationAdminOp), 81 => StartBackup(StartBackupOp),
    82 => BackupStatus(BackupStatusOp), 83 => CancelBackup(CancelBackupOp),
    84 => ListActivity(ListActivityReq), 85 => StartExport(StartExportOp),
    86 => ExportStatus(ExportStatusOp), 87 => CancelExport(CancelExportOp),
    88 => CancelRequest(RequestExecId), 89 => CancelTx(u64),
    90 => CancelCursorAdmin(CursorId), 91 => ListShapeStats(ListShapeStatsReq),
    92 => ResetShapeStats(ResetShapeStatsReq),
    93 => ListJournalHolds(ListJournalHoldsOp), 94 => CancelJournalHold(CancelJournalHoldOp),
    95 => ReadLog(ReadLogReq), 96 => ReadAudit(ReadAuditReq),
    97 => ServerMetrics(ServerMetricsReq),
);
