//! BatchOp numeric wire oracles, table driven from the snapshot `ops` array.

use crate::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationStatusRequest, SchemaMigrationTarget,
};
use crate::admin::{
    AddGroupMemberOp, AddSchemaRuleOp, ChgrpOp, ChmodOp, ChownOp, ConstraintsDto, CreateIndexOp,
    DropGroupOp, FieldRuleDto, GroupRef, InternerDumpOp, InternerTouchOp, ListOp,
    RemoveGroupMemberOp, RemoveSchemaRuleOp, RenameGroupOp, RequestExecId, ResourceRef,
};

/// Opaque 16-byte dictionary incarnation used by the numeric samples.
const SAMPLE_INC: [u8; 16] = [0u8; 16];
use crate::batch::BatchOp as B;
use crate::batch::{BatchOp, BatchRequest, ForEachOp, SubBatchOp};
use crate::filter::{Filter, FilterValue};
use crate::ops::write::types::{DeleteOp, SetOp, UpdateOp};
use crate::ops::write::{DVal, InsertOp};
use crate::read::{BindingSlot, FieldId, FieldTarget, IdPath, ReadQuery};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::CursorId;
use crate::TableRef;
use serde::Deserialize;
use shamir_collections::TMap;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Snapshot {
    types: serde_json::Value,
}

fn snapshot_ops() -> Vec<(String, u64)> {
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop();
    root.pop();
    root.pop();
    let bytes = std::fs::read(
        root.join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"),
    )
    .expect("read checked-in wire snapshot");
    let snapshot: Snapshot = serde_json::from_slice(&bytes).expect("parse wire snapshot");
    snapshot
        .types
        .get("BatchOp")
        .expect("BatchOp snapshot")
        .get("ops")
        .expect("BatchOp ops array")
        .as_array()
        .expect("BatchOp ops array is a list")
        .iter()
        .map(|op| {
            let variant = op
                .get("variant")
                .and_then(serde_json::Value::as_str)
                .expect("variant string")
                .to_owned();
            let key = op
                .get("keys")
                .and_then(serde_json::Value::as_array)
                .and_then(|keys| keys.first())
                .and_then(serde_json::Value::as_str)
                .expect("single numeric wire key")
                .parse::<u64>()
                .expect("numeric wire key");
            (variant, key)
        })
        .collect()
}

const SAMPLE_JSON: &[(&str, &str)] = &[
    (
        "Read",
        r#"{"from":"x","select":{"items":[{"type":"all"}],"distinct":false}}"#,
    ),
    // Insert uses a typed sample below; named-form decode is intentionally refused.
    ("Insert", ""),
    ("Update", r#"{"update":"x","set":1}"#),
    ("Set", r#"{"set":"x","key":1,"value":1}"#),
    (
        "Delete",
        r#"{"delete_from":"x","where":{"op":"eq","field":["x"],"value":1}}"#,
    ),
    ("CreateDb", r#"{"create_db":"x"}"#),
    ("DropDb", r#"{"drop_db":"x"}"#),
    ("CreateRepo", r#"{"create_repo":"x"}"#),
    ("DropRepo", r#"{"drop_repo":"x"}"#),
    ("RenameRepo", r#"{"rename_repo":"x","to":"x"}"#),
    ("AlterRepo", r#"{"alter_repo":"x"}"#),
    ("RenameDb", r#"{"rename_db":"x","to":"x"}"#),
    ("CreateTable", r#"{"create_table":"x","repo":"main"}"#),
    ("DropTable", r#"{"drop_table":"x","repo":"main"}"#),
    (
        "RenameTable",
        r#"{"rename_table":"x","to":"x","repo":"main"}"#,
    ),
    (
        "CreateIndex",
        r#"{"create_index":"x","table":"x","fields":[],"unique":false,"sorted":false,"repo":"main"}"#,
    ),
    (
        "DropIndex",
        r#"{"drop_index":"x","table":"x","repo":"main"}"#,
    ),
    (
        "RenameIndex",
        r#"{"rename_index":"x","to":"x","table":"x","repo":"main"}"#,
    ),
    (
        "SetBufferConfig",
        r#"{"set_buffer_config":"x","repo":"main","config":{"max_bytes":1,"max_entries":1}}"#,
    ),
    (
        "GetBufferConfig",
        r#"{"get_buffer_config":"x","repo":"main"}"#,
    ),
    (
        "AlterBufferConfig",
        r#"{"alter_buffer_config":"x","repo":"main","patch":{}}"#,
    ),
    ("List", r#"{"list":"databases"}"#),
    (
        "CreateUser",
        r#"{"create_user":"x","password":"x","roles":[]}"#,
    ),
    ("DropUser", r#"{"drop_user":"x"}"#),
    ("GrantRole", r#"{"grant_role":"x","user":"x"}"#),
    ("RevokeRole", r#"{"revoke_role":"x","user":"x"}"#),
    ("Chmod", r#"{"chmod":{"database":"x"},"mode":1}"#),
    ("Chown", r#"{"chown":{"database":"x"},"owner":1}"#),
    ("Chgrp", r#"{"chgrp":{"database":"x"},"group":null}"#),
    ("CreateGroup", r#"{"create_group":"x"}"#),
    ("DropGroup", r#"{"drop_group":{"id":1}}"#),
    ("RenameGroup", r#"{"rename_group":{"id":1},"to":"x"}"#),
    (
        "AddGroupMember",
        r#"{"add_group_member":{"id":1},"user":1}"#,
    ),
    (
        "RemoveGroupMember",
        r#"{"remove_group_member":{"id":1},"user":1}"#,
    ),
    ("AccessTree", r#"{"access_tree":true}"#),
    (
        "CreateFunction",
        r#"{"create_function":"x","replace":false}"#,
    ),
    ("DropFunction", r#"{"drop_function":"x"}"#),
    ("RenameFunction", r#"{"rename_function":"x","to":"x"}"#),
    ("DescribeFunction", r#"{"describe_function":"x"}"#),
    ("ExportFunction", r#"{"export_function":"x"}"#),
    ("CheckFunction", r#"{"check_function":{}}"#),
    ("AlterFunction", r#"{"alter_function":"x","optimize":"x"}"#),
    (
        "CreateValidator",
        r#"{"create_validator":"x","replace":false}"#,
    ),
    ("DropValidator", r#"{"drop_validator":"x"}"#),
    ("RenameValidator", r#"{"rename_validator":"x","to":"x"}"#),
    (
        "BindValidator",
        r#"{"bind_validator":"x","db":"x","repo":"main","table":"x","ops":[],"priority":1}"#,
    ),
    (
        "UnbindValidator",
        r#"{"unbind_validator":"x","db":"x","repo":"main","table":"x"}"#,
    ),
    (
        "ListValidators",
        r#"{"list_validators":"x","db":"x","repo":"main"}"#,
    ),
    (
        "SetTableSchema",
        r#"{"set_table_schema":"x","repo":"main","schema":[]}"#,
    ),
    (
        "AddSchemaRule",
        r#"{"add_schema_rule":"x","repo":"main","rule":{"path":[],"type":"string"}}"#,
    ),
    (
        "RemoveSchemaRule",
        r#"{"remove_schema_rule":"x","repo":"main","path":[]}"#,
    ),
    (
        "GetTableSchema",
        r#"{"get_table_schema":"x","repo":"main"}"#,
    ),
    ("DescribeTable", r#"{"describe_table":"x","repo":"main"}"#),
    ("DescribeRepo", r#"{"describe_repo":"x","repo":"main"}"#),
    ("CreateFunctionFolder", r#"{"create_function_folder":[]}"#),
    (
        "RenameFunctionFolder",
        r#"{"rename_function_folder":[],"to":[]}"#,
    ),
    ("InternerDump", ""),
    ("InternerTouch", ""),
    (
        "PurgeHistory",
        r#"{"purge_history":"x","repo":"main","scope":{"older_than":{"timestamp":1}}}"#,
    ),
    (
        "SetRetention",
        r#"{"set_retention":"x","repo":"main","retention":{}}"#,
    ),
    ("ChangesSince", r#"{"changes_since":1,"repo":"main"}"#),
    ("Call", r#"{"call":"x","repo":"main"}"#),
    (
        "Batch",
        r#"{"batch":{"id":1,"transactional":false,"queries":{"a":{"from":"users","select":{"items":[{"type":"all"}],"distinct":false},"return_result":true}},"return_all":true,"limits":{"max_queries":50,"max_dependency_depth":10,"max_execution_time_secs":30,"max_result_size":10485760,"max_nesting_depth":4,"max_iterations":1000,"max_total_queries":10000,"max_total_work":1000000,"max_page_size":100000,"max_offset":1000000}}}"#,
    ),
    (
        "ForEach",
        r#"{"over":1,"bind_row":0,"for_each":{"id":1,"transactional":false,"queries":{"a":{"from":"users","select":{"items":[{"type":"all"}],"distinct":false},"return_result":true}},"return_all":true,"limits":{"max_queries":50,"max_dependency_depth":10,"max_execution_time_secs":30,"max_result_size":10485760,"max_nesting_depth":4,"max_iterations":1000,"max_total_queries":10000,"max_total_work":1000000,"max_page_size":100000,"max_offset":1000000}}}"#,
    ),
    (
        "Subscribe",
        r#"{"subscribe":[],"deliver":"records","initial":false}"#,
    ),
    ("Unsubscribe", r#"{"unsubscribe":1}"#),
    (
        "CreateReplicationProfile",
        r#"{"create_replication_profile":"x","streams":[]}"#,
    ),
    (
        "DropReplicationProfile",
        r#"{"drop_replication_profile":"x"}"#,
    ),
    (
        "CreatePublication",
        r#"{"create_publication":"x","scopes":[]}"#,
    ),
    ("DropPublication", r#"{"drop_publication":"x"}"#),
    (
        "CreateSubscription",
        r#"{"create_subscription":"x","upstream":"x","publication":"x","profile":"x"}"#,
    ),
    ("DropSubscription", r#"{"drop_subscription":"x"}"#),
    (
        "AlterSubscription",
        r#"{"alter_subscription":"x","action":"pause"}"#,
    ),
    ("ListPublications", r#"{"list_publications":true}"#),
    ("ListSubscriptions", r#"{"list_subscriptions":true}"#),
    ("ReplicationStatus", r#"{"replication_status":true}"#),
    (
        "ApplicationSchema",
        r#"{"application_schema":true,"operation":"application_schema_status","payload":{"protocol_version":1,"target":{"database_identity":"8DfbjXLth7APvt3qQPgtf"}}}"#,
    ),
    ("StartBackup", r#"{"start_backup":true,"to":"x"}"#),
    ("BackupStatus", r#"{"backup_status":true}"#),
    ("CancelBackup", r#"{"cancel_backup":true}"#),
    (
        "ListActivity",
        r#"{"scope":"all","kind":"sessions","limit":1,"continuation":"x"}"#,
    ),
    (
        "StartExport",
        r#"{"start_export":true,"database":"x","schema_only":false,"include_artifacts":false}"#,
    ),
    ("ExportStatus", r#"{"export_status":true}"#),
    ("CancelExport", r#"{"cancel_export":true}"#),
    ("CancelRequest", r#"{"cancel_request":7}"#),
    ("CancelTx", r#"{"cancel_tx":7}"#),
    ("CancelCursorAdmin", r#"{"cancel_cursor_admin":7}"#),
    ("ListShapeStats", r#"{"repo":"x","limit":1}"#),
    ("ResetShapeStats", r#"{"repo":"x"}"#),
    ("ListJournalHolds", r#"{"list_journal_holds":"x"}"#),
    (
        "CancelJournalHold",
        r#"{"cancel_journal_hold":"x","repo":"main"}"#,
    ),
    (
        "ReadLog",
        r#"{"read_log":{"limit":40,"continuation":"opaque"}}"#,
    ),
    (
        "ReadAudit",
        r#"{"read_audit":{"limit":40,"continuation":"opaque"}}"#,
    ),
    ("ServerMetrics", r#"{"server_metrics":{"limit":40}}"#),
];

/// Variants whose payload reaches a type this branch has not converted.
const BLOCKED: &[(&str, &str)] = &[
    ("Read", "SelectItem"),
    ("Update", "Filter"),
    ("Delete", "Filter"),
    ("CreateTable", "FieldRuleDto"),
    ("List", "ListOp"),
    ("CreateUser", "SecretString"),
    ("DropGroup", "GroupRef"),
    ("RenameGroup", "GroupRef"),
    ("AddGroupMember", "GroupRef"),
    ("RemoveGroupMember", "GroupRef"),
    ("SetTableSchema", "FieldRuleDto"),
    ("AddSchemaRule", "FieldRuleDto"),
    ("Call", "FilterValue"),
    // SubBatchOp.batch is a BatchRequest whose ReadQuery bodies always carry
    // a `Select` (Select::all default), so the nested sample reaches
    // `SelectItem`, not `FilterValue`.
    ("Batch", "SelectItem"),
    ("ForEach", "FilterValue"),
    ("Subscribe", "Filter"),
    ("ApplicationSchema", "SchemaMigrationAdminOp"),
];

/// Ratchet: a converted payload type must shrink this list.
const BLOCKED_COUNT: usize = 17;

fn blocked_type(variant: &str) -> Option<&'static str> {
    BLOCKED
        .iter()
        .find(|(name, _)| *name == variant)
        .map(|(_, pending)| *pending)
}

/// Nonempty source path [17] used by the converted typed samples.
fn path17() -> IdPath {
    IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap()
}

/// Minimal current-typed BatchRequest: no name, no retired members.
fn sample_request() -> BatchRequest {
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries: TMap::default(),
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        // Nested batch: scopes are inherited from the enclosing batch (§B.6),
        // so the sample DTO carries an empty table (member 13 is never
        // re-declared by a nested batch).
        scopes: Vec::new(),
    }
}

/// Typed construction for variants whose named JSON form is retired; the
/// sample list below keeps the untouched JSON-only variants.
fn typed_sample(variant: &str) -> Option<BatchOp> {
    Some(match variant {
        "Read" => BatchOp::Read(ReadQuery::new("x")),
        "List" => BatchOp::List(ListOp::Databases),
        "Chmod" => BatchOp::Chmod(ChmodOp {
            chmod: ResourceRef::Database {
                database: "x".into(),
            },
            mode: 1,
            hmac: None,
        }),
        "Chown" => BatchOp::Chown(ChownOp {
            chown: ResourceRef::Database {
                database: "x".into(),
            },
            owner: 1,
            hmac: None,
        }),
        "Chgrp" => BatchOp::Chgrp(ChgrpOp {
            chgrp: ResourceRef::Database {
                database: "x".into(),
            },
            group: None,
            hmac: None,
        }),
        "DropGroup" => BatchOp::DropGroup(DropGroupOp {
            drop_group: GroupRef::Id { id: 1 },
            if_exists: false,
            hmac: None,
        }),
        "RenameGroup" => BatchOp::RenameGroup(RenameGroupOp {
            rename_group: GroupRef::Id { id: 1 },
            to: "x".into(),
            hmac: None,
        }),
        "AddGroupMember" => BatchOp::AddGroupMember(AddGroupMemberOp {
            add_group_member: GroupRef::Id { id: 1 },
            user: 1,
            hmac: None,
        }),
        "RemoveGroupMember" => BatchOp::RemoveGroupMember(RemoveGroupMemberOp {
            remove_group_member: GroupRef::Id { id: 1 },
            user: 1,
            hmac: None,
        }),
        "Update" => BatchOp::Update(UpdateOp {
            update: TableRef::new("x"),
            where_clause: None,
            set: DVal::Int(1),
            select: None,
            expected_version: None,
        }),
        "Set" => BatchOp::Set(SetOp {
            set: TableRef::new("x"),
            key: DVal::Int(1),
            value: DVal::Int(1),
        }),
        "Delete" => BatchOp::Delete(DeleteOp {
            delete_from: TableRef::new("x"),
            where_clause: Filter::Eq {
                field: FieldTarget::Source(path17()),
                value: FilterValue::Int(1),
            },
            select: None,
            expected_version: None,
        }),
        "CreateIndex" => BatchOp::CreateIndex(CreateIndexOp {
            create_index: "x".into(),
            table: "x".into(),
            fields: vec![path17()],
            unique: false,
            sorted: false,
            repo: "main".into(),
            index_type: None,
            fts_tokenizer: None,
            fts_language: None,
            functional_op: None,
            functional_args: None,
            vector_dim: None,
            vector_metric: None,
            vector_quantization: None,
            include: Vec::new(),
            if_not_exists: false,
        }),
        "AddSchemaRule" => BatchOp::AddSchemaRule(AddSchemaRuleOp {
            add_schema_rule: "x".into(),
            repo: "main".into(),
            rule: FieldRuleDto {
                path: path17(),
                r#type: "string".into(),
                constraints: ConstraintsDto::default(),
                keyset_safe: false,
            },
        }),
        "RemoveSchemaRule" => BatchOp::RemoveSchemaRule(RemoveSchemaRuleOp {
            remove_schema_rule: "x".into(),
            repo: "main".into(),
            path: path17(),
        }),
        "Batch" => BatchOp::Batch(SubBatchOp {
            batch: sample_request(),
            bind: TMap::default(),
        }),
        "ForEach" => BatchOp::ForEach(ForEachOp {
            over: FilterValue::Int(1),
            bind_row: BindingSlot(0),
            batch: sample_request(),
        }),
        "ReadLog" => BatchOp::ReadLog(crate::admin::ReadLogReq {
            source: None,
            min_level: None,
            target_prefix: None,
            substring: None,
            from_ns: None,
            to_ns: None,
            limit: Some(40),
            continuation: Some("opaque".into()),
        }),
        "ReadAudit" => BatchOp::ReadAudit(crate::admin::ReadAuditReq {
            from_ns: None,
            to_ns: None,
            user: None,
            event: None,
            result: None,
            limit: Some(40),
            continuation: Some("opaque".into()),
        }),
        "ServerMetrics" => BatchOp::ServerMetrics(crate::admin::ServerMetricsReq {
            name_prefix: None,
            limit: Some(40),
        }),
        "InternerDump" => BatchOp::InternerDump(InternerDumpOp {
            interner_dump: "main".into(),
            since: Some(5),
            incarnation: Some(SAMPLE_INC),
        }),
        "InternerTouch" => BatchOp::InternerTouch(InternerTouchOp {
            interner_touch: "main".into(),
            names: vec!["age".into(), "name".into()],
            incarnation: SAMPLE_INC,
        }),
        _ => return None,
    })
}

/// The legacy named JSON samples are payload-shaped (the old flattened
/// `BatchOp` surface). The `BatchOp` named surface itself is removed
/// (field-id-wire §§3/§14: the enum has no named surface), so the samples
/// decode each payload struct directly with its own named serde form and
/// wrap it in the numeric dispatch enum. Numeric-only payloads (nested
/// `IdPath`/`FilterValue`/`Select` DTOs and derived enums) are built by [`typed_sample`];
/// `Insert` keeps its dedicated typed construction.
fn payload_sample(variant: &str, json: &str) -> Result<BatchOp, String> {
    fn parse<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, String> {
        serde_json::from_str(json).map_err(|error| error.to_string())
    }
    Ok(match variant {
        "CreateDb" => BatchOp::CreateDb(parse(json)?),
        "DropDb" => BatchOp::DropDb(parse(json)?),
        "CreateRepo" => BatchOp::CreateRepo(parse(json)?),
        "DropRepo" => BatchOp::DropRepo(parse(json)?),
        "RenameRepo" => BatchOp::RenameRepo(parse(json)?),
        "AlterRepo" => BatchOp::AlterRepo(parse(json)?),
        "RenameDb" => BatchOp::RenameDb(parse(json)?),
        "CreateTable" => BatchOp::CreateTable(parse(json)?),
        "DropTable" => BatchOp::DropTable(parse(json)?),
        "RenameTable" => BatchOp::RenameTable(parse(json)?),
        "DropIndex" => BatchOp::DropIndex(parse(json)?),
        "RenameIndex" => BatchOp::RenameIndex(parse(json)?),
        "SetBufferConfig" => BatchOp::SetBufferConfig(parse(json)?),
        "GetBufferConfig" => BatchOp::GetBufferConfig(parse(json)?),
        "AlterBufferConfig" => BatchOp::AlterBufferConfig(parse(json)?),
        "CreateUser" => BatchOp::CreateUser(parse(json)?),
        "DropUser" => BatchOp::DropUser(parse(json)?),
        "GrantRole" => BatchOp::GrantRole(parse(json)?),
        "RevokeRole" => BatchOp::RevokeRole(parse(json)?),
        "CreateGroup" => BatchOp::CreateGroup(parse(json)?),
        "AccessTree" => BatchOp::AccessTree(parse(json)?),
        "CreateFunction" => BatchOp::CreateFunction(parse(json)?),
        "DropFunction" => BatchOp::DropFunction(parse(json)?),
        "RenameFunction" => BatchOp::RenameFunction(parse(json)?),
        "DescribeFunction" => BatchOp::DescribeFunction(parse(json)?),
        "ExportFunction" => BatchOp::ExportFunction(parse(json)?),
        "CheckFunction" => BatchOp::CheckFunction(parse(json)?),
        "AlterFunction" => BatchOp::AlterFunction(parse(json)?),
        "CreateValidator" => BatchOp::CreateValidator(parse(json)?),
        "DropValidator" => BatchOp::DropValidator(parse(json)?),
        "RenameValidator" => BatchOp::RenameValidator(parse(json)?),
        "BindValidator" => BatchOp::BindValidator(parse(json)?),
        "UnbindValidator" => BatchOp::UnbindValidator(parse(json)?),
        "ListValidators" => BatchOp::ListValidators(parse(json)?),
        "SetTableSchema" => BatchOp::SetTableSchema(parse(json)?),
        "GetTableSchema" => BatchOp::GetTableSchema(parse(json)?),
        "DescribeTable" => BatchOp::DescribeTable(parse(json)?),
        "DescribeRepo" => BatchOp::DescribeRepo(parse(json)?),
        "CreateFunctionFolder" => BatchOp::CreateFunctionFolder(parse(json)?),
        "RenameFunctionFolder" => BatchOp::RenameFunctionFolder(parse(json)?),
        "PurgeHistory" => BatchOp::PurgeHistory(parse(json)?),
        "SetRetention" => BatchOp::SetRetention(parse(json)?),
        "ChangesSince" => BatchOp::ChangesSince(parse(json)?),
        "Call" => BatchOp::Call(parse(json)?),
        "Subscribe" => BatchOp::Subscribe(parse(json)?),
        "Unsubscribe" => BatchOp::Unsubscribe(parse(json)?),
        "CreateReplicationProfile" => BatchOp::CreateReplicationProfile(parse(json)?),
        "DropReplicationProfile" => BatchOp::DropReplicationProfile(parse(json)?),
        "CreatePublication" => BatchOp::CreatePublication(parse(json)?),
        "DropPublication" => BatchOp::DropPublication(parse(json)?),
        "CreateSubscription" => BatchOp::CreateSubscription(parse(json)?),
        "DropSubscription" => BatchOp::DropSubscription(parse(json)?),
        "AlterSubscription" => BatchOp::AlterSubscription(parse(json)?),
        "ListPublications" => BatchOp::ListPublications(parse(json)?),
        "ListSubscriptions" => BatchOp::ListSubscriptions(parse(json)?),
        "ReplicationStatus" => BatchOp::ReplicationStatus(parse(json)?),
        "ApplicationSchema" => {
            // The legacy JSON carries an extra variant-level
            // `{"application_schema": true}` marker that the numeric-only
            // inner DTO never admits; build it typed.
            BatchOp::ApplicationSchema(SchemaMigrationAdminOp::ApplicationSchemaStatus(
                SchemaMigrationStatusRequest {
                    protocol_version: 1,
                    target: SchemaMigrationTarget {
                        database_identity: "8DfbjXLth7APvt3qQPgtf"
                            .parse()
                            .expect("valid record id"),
                    },
                },
            ))
        }
        "StartBackup" => BatchOp::StartBackup(parse(json)?),
        "BackupStatus" => BatchOp::BackupStatus(parse(json)?),
        "CancelBackup" => BatchOp::CancelBackup(parse(json)?),
        "StartExport" => BatchOp::StartExport(parse(json)?),
        "ExportStatus" => BatchOp::ExportStatus(parse(json)?),
        "CancelExport" => BatchOp::CancelExport(parse(json)?),
        "CancelRequest" => {
            let value: serde_json::Value = parse(json)?;
            let id = value
                .as_object()
                .and_then(|map| map.values().next())
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| "CancelRequest: expected a single numeric field".to_string())?;
            BatchOp::CancelRequest(RequestExecId(id))
        }
        "CancelTx" => {
            let value: serde_json::Value = parse(json)?;
            let id = value
                .as_object()
                .and_then(|map| map.values().next())
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| "CancelTx: expected a single numeric field".to_string())?;
            BatchOp::CancelTx(id)
        }
        "CancelCursorAdmin" => {
            let value: serde_json::Value = parse(json)?;
            let id = value
                .as_object()
                .and_then(|map| map.values().next())
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| "CancelCursorAdmin: expected a single numeric field".to_string())?;
            BatchOp::CancelCursorAdmin(CursorId(id))
        }
        "ListActivity" => BatchOp::ListActivity(parse(json)?),
        "ListShapeStats" => BatchOp::ListShapeStats(parse(json)?),
        "ResetShapeStats" => BatchOp::ResetShapeStats(parse(json)?),
        "ListJournalHolds" => BatchOp::ListJournalHolds(parse(json)?),
        "CancelJournalHold" => BatchOp::CancelJournalHold(parse(json)?),
        other => return Err(format!("{other}: no payload sample constructor")),
    })
}

fn samples() -> Vec<(&'static str, BatchOp)> {
    let mut decoded = Vec::new();
    let mut failures = Vec::new();
    for (variant, json) in SAMPLE_JSON {
        let value = if let Some(value) = typed_sample(variant) {
            value
        } else if *variant == "Insert" {
            BatchOp::Insert(InsertOp {
                insert_into: TableRef::new("x"),
                records_idmsgpack: vec![],
                select: None,
                on_conflict: None,
            })
        } else {
            match payload_sample(variant, json) {
                Ok(value) => value,
                Err(error) => {
                    failures.push(error);
                    continue;
                }
            }
        };
        decoded.push((*variant, value));
    }
    assert!(
        failures.is_empty(),
        "samples that must decode on the named payload path:
{}",
        failures.join(
            "
"
        )
    );
    decoded
}

/// Exhaustive over `BatchOp`: a new variant must fail to compile here.
fn exhaustive(value: &BatchOp) {
    match value {
        B::Read(_)
        | B::Insert(_)
        | B::Update(_)
        | B::Set(_)
        | B::Delete(_)
        | B::CreateDb(_)
        | B::DropDb(_)
        | B::CreateRepo(_)
        | B::DropRepo(_)
        | B::RenameRepo(_)
        | B::AlterRepo(_)
        | B::RenameDb(_)
        | B::CreateTable(_)
        | B::DropTable(_)
        | B::RenameTable(_)
        | B::CreateIndex(_)
        | B::DropIndex(_)
        | B::RenameIndex(_)
        | B::SetBufferConfig(_)
        | B::GetBufferConfig(_)
        | B::AlterBufferConfig(_)
        | B::List(_)
        | B::CreateUser(_)
        | B::DropUser(_)
        | B::GrantRole(_)
        | B::RevokeRole(_)
        | B::Chmod(_)
        | B::Chown(_)
        | B::Chgrp(_)
        | B::CreateGroup(_)
        | B::DropGroup(_)
        | B::RenameGroup(_)
        | B::AddGroupMember(_)
        | B::RemoveGroupMember(_)
        | B::AccessTree(_)
        | B::CreateFunction(_)
        | B::DropFunction(_)
        | B::RenameFunction(_)
        | B::DescribeFunction(_)
        | B::ExportFunction(_)
        | B::CheckFunction(_)
        | B::AlterFunction(_)
        | B::CreateValidator(_)
        | B::DropValidator(_)
        | B::RenameValidator(_)
        | B::BindValidator(_)
        | B::UnbindValidator(_)
        | B::ListValidators(_)
        | B::SetTableSchema(_)
        | B::AddSchemaRule(_)
        | B::RemoveSchemaRule(_)
        | B::GetTableSchema(_)
        | B::DescribeTable(_)
        | B::DescribeRepo(_)
        | B::CreateFunctionFolder(_)
        | B::RenameFunctionFolder(_)
        | B::InternerDump(_)
        | B::InternerTouch(_)
        | B::PurgeHistory(_)
        | B::SetRetention(_)
        | B::ChangesSince(_)
        | B::Call(_)
        | B::Batch(_)
        | B::ForEach(_)
        | B::Subscribe(_)
        | B::Unsubscribe(_)
        | B::CreateReplicationProfile(_)
        | B::DropReplicationProfile(_)
        | B::CreatePublication(_)
        | B::DropPublication(_)
        | B::CreateSubscription(_)
        | B::DropSubscription(_)
        | B::AlterSubscription(_)
        | B::ListPublications(_)
        | B::ListSubscriptions(_)
        | B::ReplicationStatus(_)
        | B::ApplicationSchema(_)
        | B::StartBackup(_)
        | B::BackupStatus(_)
        | B::CancelBackup(_)
        | B::ListActivity(_)
        | B::StartExport(_)
        | B::ExportStatus(_)
        | B::CancelExport(_)
        | B::CancelRequest(_)
        | B::CancelTx(_)
        | B::CancelCursorAdmin(_)
        | B::ListShapeStats(_)
        | B::ResetShapeStats(_)
        | B::ListJournalHolds(_)
        | B::CancelJournalHold(_)
        | B::ReadLog(_)
        | B::ReadAudit(_)
        | B::ServerMetrics(_) => {}
    }
}

#[test]
fn batch_op_samples_cover_every_snapshot_variant_with_ids_and_bytes() {
    let ids = snapshot_ops();
    let cases = samples();
    assert_eq!(ids.len(), 94);
    assert_eq!(cases.len(), 94);
    assert_eq!(BLOCKED.len(), BLOCKED_COUNT);
    let mut cases = cases.iter();
    for (snapshot_variant, wire_id) in ids.iter() {
        let (variant, value) = cases.next().expect("sample for snapshot variant");
        assert_eq!(
            variant, snapshot_variant,
            "table order must follow the snapshot ops array"
        );
        exhaustive(value);
        let numeric = wire_encode(value).unwrap();
        assert_eq!(
            &numeric[..2],
            &[0x81, *wire_id as u8],
            "{variant}: numeric form must start with the map marker and wire id"
        );
        // The BatchOp serializer is manual numeric, so a plain serializer
        // never emits the retired flattened payload body; it either refuses
        // (a payload type that refuses plain serializers) or emits the same numeric
        // `{id: payload}` envelope as the wire codec (checked below). The
        // dedicated retired-legacy-frame refusal oracle lives in
        // `batch_op_numeric_refuses_each_retired_named_variant_frame`.
        if let Ok(plain) = rmp_serde::to_vec_named(value) {
            assert_eq!(
                &plain[..2],
                &[0x81, *wire_id as u8],
                "{variant}: plain encode must keep the numeric BatchOp envelope"
            );
            if matches!(
                *variant,
                "Read"
                    | "Insert"
                    | "Update"
                    | "Set"
                    | "Delete"
                    | "Call"
                    | "Batch"
                    | "ForEach"
                    | "Subscribe"
            ) {
                assert_eq!(
                    plain, numeric,
                    "{variant}: fully numeric payload must match the wire frame"
                );
            }
        }
        match blocked_type(variant) {
            // Blocked payload type: the member assertions above already pin
            // this variant's numeric frame; the blocked-type oracle lives in
            // the typed-error contract tests.
            Some(_pending) => {}
            None => {
                assert_eq!(
                    wire_decode::<crate::batch::BatchOp>(&numeric).unwrap(),
                    *value,
                    "{variant}: numeric roundtrip"
                );
            }
        }
    }
}

/// The retired variants whose named forms the numeric decoder must refuse.
const RETIRED_NAMED: &[&str] = &[
    "Read",
    "Insert",
    "Update",
    "Set",
    "Delete",
    "CreateIndex",
    "AddSchemaRule",
    "RemoveSchemaRule",
    "Batch",
    "ForEach",
];

#[test]
fn batch_op_numeric_refuses_each_retired_named_variant_frame() {
    // The manual numeric serializer always writes the numeric
    // `{id: payload}` envelope and never the legacy flattened payload body.
    // The refusal stimulus is each variant's LEGACY named payload body,
    // preserved verbatim in `SAMPLE_JSON`; it is transcoded JSON value ->
    // MessagePack (text keys) exactly as the old flattened named serializer
    // emitted it. Insert keeps its hand-built legacy frame because its
    // legacy serializer was already refused pre-conversion.
    const INSERT_NAMED: &[u8] = &[
        0x82, 0xab, b'i', b'n', b's', b'e', b'r', b't', b'_', b'i', b'n', b't', b'o', 0xa5, b'u',
        b's', b'e', b'r', b's', 0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's',
        b'u', b'l', b't', 0xc3,
    ];
    assert_eq!(INSERT_NAMED.len(), 34);
    assert_eq!(RETIRED_NAMED.len(), 10);
    for name in RETIRED_NAMED {
        let frame = if *name == "Insert" {
            INSERT_NAMED.to_vec()
        } else {
            let json = SAMPLE_JSON
                .iter()
                .find(|(variant, _)| variant == name)
                .unwrap_or_else(|| panic!("{name}: sample source must cover every retired variant"))
                .1;
            let legacy: serde_json::Value =
                serde_json::from_str(json).expect("legacy named sample JSON");
            rmp_serde::to_vec_named(&legacy)
                .unwrap_or_else(|error| panic!("{name}: legacy named frame generation: {error}"))
        };
        assert!(
            frame.iter().any(|byte| *byte >= 0xa0 && *byte <= 0xbf),
            "{name}: legacy named frame must carry text keys"
        );
        let error = wire_decode::<crate::batch::BatchOp>(&frame).unwrap_err();
        assert!(
            matches!(error, StrictIdsError::InvalidIdentifier),
            "{name}: legacy named frame must be refused as an invalid (text) field key, got {error:?}"
        );
    }
}

#[test]
fn batch_op_hand_derived_numeric_bytes_pin_the_simple_payloads() {
    let cases = samples();
    let by_name = |name: &str| {
        cases
            .iter()
            .find(|(variant, _)| *variant == name)
            .map(|(_, value)| value)
            .unwrap()
    };
    // CreateDb {"create_db":"x"}: id 5, payload field 0, skipped defaults.
    assert_eq!(
        wire_encode(by_name("CreateDb")).unwrap(),
        &[0x81, 0x05, 0x81, 0x00, 0xa1, b'x']
    );
    // DropDb {"drop_db":"x"}: id 6.
    assert_eq!(
        wire_encode(by_name("DropDb")).unwrap(),
        &[0x81, 0x06, 0x81, 0x00, 0xa1, b'x']
    );
    // GetBufferConfig {"get_buffer_config":"x"}: id 19, repo defaults to "main" and serializes.
    assert_eq!(
        wire_encode(by_name("GetBufferConfig")).unwrap(),
        &[0x81, 0x13, 0x82, 0x00, 0xa1, b'x', 0x01, 0xa4, b'm', b'a', b'i', b'n']
    );
    // The three Cancel variants carry the bare scalar.
    assert_eq!(wire_encode(by_name("CancelRequest")).unwrap(), &[0x81, 0x58, 0x07]);
    assert_eq!(wire_encode(by_name("CancelTx")).unwrap(), &[0x81, 0x59, 0x07]);
    assert_eq!(
        wire_encode(by_name("CancelCursorAdmin")).unwrap(),
        &[0x81, 0x5a, 0x07]
    );
    // InternerDump {repo:"main", since:5, Inc:BIN16 zeros}: id 60.
    {
        let mut expected = vec![
            0x81, 0x3c, 0x83, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x01, 0x05, 0x02, 0xc4, 0x10,
        ];
        expected.extend_from_slice(&SAMPLE_INC);
        assert_eq!(wire_encode(by_name("InternerDump")).unwrap(), expected);
    }
    // InternerTouch {repo:"main", names:["age","name"], Inc}: id 61.
    {
        let mut expected = vec![
            0x81, 0x3d, 0x83, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x01, 0x92, 0xa3, b'a', b'g',
            b'e', 0xa4, b'n', b'a', b'm', b'e', 0x02, 0xc4, 0x10,
        ];
        expected.extend_from_slice(&SAMPLE_INC);
        assert_eq!(wire_encode(by_name("InternerTouch")).unwrap(), expected);
    }
}

#[test]
fn batch_op_numeric_rejects_invalid_external_shapes_with_typed_errors() {
    type DecodeError = StrictIdsError<rmp_serde::decode::Error>;
    type Probe = (&'static [u8], fn(&DecodeError) -> bool);
    // A valid CancelTx payload comes BEFORE every malformed probe.
    assert_eq!(
        wire_decode::<crate::batch::BatchOp>(&[0x81, 0x59, 0x07]).unwrap(),
        crate::batch::BatchOp::CancelTx(7)
    );
    let probes: &[Probe] = &[
        // a second map entry after a valid payload
        (&[0x82, 0x59, 0x07, 0x00, 0xc0], |e| {
            matches!(e, StrictIdsError::MultipleEntries)
        }),
        // trailing bytes
        (&[0x81, 0x59, 0x07, 0xff], |e| {
            matches!(e, StrictIdsError::Decode(_))
        }),
        // a bare string against a string map key
        (&[0x81, 0xa1, b'x', 0xc0], |e| {
            matches!(e, StrictIdsError::InvalidIdentifier)
        }),
        // a signed marker carrying a valid id
        (&[0x81, 0xd0, 0x59, 0x07], |e| {
            matches!(e, StrictIdsError::InvalidIdentifier)
        }),
        // an unknown unsigned id (95 and above)
        (&[0x81, 0x5f, 0xc0], |e| {
            matches!(e, StrictIdsError::InvalidIdentifier)
        }),
        // the empty map
        (&[0x80], |e| matches!(e, StrictIdsError::InvalidShape)),
        // nil
        (&[0xc0], |e| matches!(e, StrictIdsError::InvalidShape)),
        // a bare id of a payload variant
        (&[0x04], |e| matches!(e, StrictIdsError::InvalidShape)),
        // a positional array payload
        (&[0x81, 0x04, 0x91, 0xa1, b'x'], |e| {
            matches!(e, StrictIdsError::PositionalStruct)
        }),
    ];
    for (bytes, expected) in probes {
        let error = wire_decode::<crate::batch::BatchOp>(bytes).unwrap_err();
        assert!(expected(&error), "{error:?}");
    }
}

/// The retired table-migration op ids (FK1: a retired wire number is never
/// handed out again) decode as unknown op ids, whatever payload follows.
#[test]
fn batch_op_numeric_refuses_each_retired_migration_op_id() {
    for id in [22u8, 23, 24, 25] {
        let frame = [0x81, id, 0xc0];
        let error = wire_decode::<crate::batch::BatchOp>(&frame).unwrap_err();
        assert!(
            matches!(error, StrictIdsError::InvalidIdentifier),
            "{id}: retired op id must be refused as an unknown id, got {error:?}"
        );
    }
}

/// The removed ops have no named surface either: a named one-entry map is
/// refused on this wire before any op id is resolved.
#[test]
fn batch_op_numeric_refuses_the_retired_migration_named_frame() {
    let legacy: serde_json::Value =
        serde_json::from_str(r#"{"start_migration":"x"}"#).expect("legacy named sample JSON");
    let frame = rmp_serde::to_vec_named(&legacy).expect("legacy named frame generation");
    assert!(
        frame.iter().any(|byte| *byte >= 0xa0 && *byte <= 0xbf),
        "legacy named frame must carry text keys"
    );
    let error = wire_decode::<crate::batch::BatchOp>(&frame).unwrap_err();
    assert!(
        matches!(error, StrictIdsError::InvalidIdentifier),
        "named frame must be refused as an invalid (text) field key, got {error:?}"
    );
}
