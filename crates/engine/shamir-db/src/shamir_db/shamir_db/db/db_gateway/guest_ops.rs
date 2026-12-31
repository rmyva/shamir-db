//! Typed guest op classification for the function database gateway.

use crate::engine::function::DbGatewayError;
use crate::engine::query::batch::{BatchOp, BatchRequest};
use shamir_query_types::batch::BatchTreeVisitor;

/// Return the refusal kind for a disallowed op, `None` when allowed.
fn guest_op_kind(op: &BatchOp) -> Option<&'static str> {
    match op {
        BatchOp::Read(_) => None,
        BatchOp::Insert(_) => None,
        BatchOp::Update(_) => None,
        BatchOp::Set(_) => None,
        BatchOp::Delete(_) => None,
        BatchOp::CreateDb(_) => Some("CreateDb"),
        BatchOp::DropDb(_) => Some("DropDb"),
        BatchOp::CreateRepo(_) => Some("CreateRepo"),
        BatchOp::DropRepo(_) => Some("DropRepo"),
        BatchOp::RenameRepo(_) => Some("RenameRepo"),
        BatchOp::AlterRepo(_) => Some("AlterRepo"),
        BatchOp::RenameDb(_) => Some("RenameDb"),
        BatchOp::CreateTable(_) => Some("CreateTable"),
        BatchOp::DropTable(_) => Some("DropTable"),
        BatchOp::RenameTable(_) => Some("RenameTable"),
        BatchOp::CreateIndex(_) => Some("CreateIndex"),
        BatchOp::DropIndex(_) => Some("DropIndex"),
        BatchOp::RenameIndex(_) => Some("RenameIndex"),
        BatchOp::SetBufferConfig(_) => Some("SetBufferConfig"),
        BatchOp::GetBufferConfig(_) => Some("GetBufferConfig"),
        BatchOp::AlterBufferConfig(_) => Some("AlterBufferConfig"),
        BatchOp::List(_) => Some("List"),
        BatchOp::CreateUser(_) => Some("CreateUser"),
        BatchOp::DropUser(_) => Some("DropUser"),
        BatchOp::GrantRole(_) => Some("GrantRole"),
        BatchOp::RevokeRole(_) => Some("RevokeRole"),
        BatchOp::Chmod(_) => Some("Chmod"),
        BatchOp::Chown(_) => Some("Chown"),
        BatchOp::Chgrp(_) => Some("Chgrp"),
        BatchOp::CreateGroup(_) => Some("CreateGroup"),
        BatchOp::DropGroup(_) => Some("DropGroup"),
        BatchOp::RenameGroup(_) => Some("RenameGroup"),
        BatchOp::AddGroupMember(_) => Some("AddGroupMember"),
        BatchOp::RemoveGroupMember(_) => Some("RemoveGroupMember"),
        BatchOp::AccessTree(_) => Some("AccessTree"),
        BatchOp::CreateFunction(_) => Some("CreateFunction"),
        BatchOp::DropFunction(_) => Some("DropFunction"),
        BatchOp::RenameFunction(_) => Some("RenameFunction"),
        BatchOp::DescribeFunction(_) => Some("DescribeFunction"),
        BatchOp::ExportFunction(_) => Some("ExportFunction"),
        BatchOp::CheckFunction(_) => Some("CheckFunction"),
        BatchOp::AlterFunction(_) => Some("AlterFunction"),
        BatchOp::CreateValidator(_) => Some("CreateValidator"),
        BatchOp::DropValidator(_) => Some("DropValidator"),
        BatchOp::RenameValidator(_) => Some("RenameValidator"),
        BatchOp::BindValidator(_) => Some("BindValidator"),
        BatchOp::UnbindValidator(_) => Some("UnbindValidator"),
        BatchOp::ListValidators(_) => Some("ListValidators"),
        BatchOp::SetTableSchema(_) => Some("SetTableSchema"),
        BatchOp::AddSchemaRule(_) => Some("AddSchemaRule"),
        BatchOp::RemoveSchemaRule(_) => Some("RemoveSchemaRule"),
        BatchOp::GetTableSchema(_) => Some("GetTableSchema"),
        BatchOp::DescribeTable(_) => Some("DescribeTable"),
        BatchOp::DescribeRepo(_) => Some("DescribeRepo"),
        BatchOp::CreateFunctionFolder(_) => Some("CreateFunctionFolder"),
        BatchOp::RenameFunctionFolder(_) => Some("RenameFunctionFolder"),
        BatchOp::InternerDump(_) => Some("InternerDump"),
        BatchOp::InternerTouch(_) => Some("InternerTouch"),
        BatchOp::PurgeHistory(_) => Some("PurgeHistory"),
        BatchOp::SetRetention(_) => Some("SetRetention"),
        BatchOp::ChangesSince(_) => Some("ChangesSince"),
        BatchOp::Call(_) => Some("Call"),
        BatchOp::Batch(_) => Some("Batch"),
        BatchOp::ForEach(_) => Some("ForEach"),
        BatchOp::Subscribe(_) => Some("Subscribe"),
        BatchOp::Unsubscribe(_) => Some("Unsubscribe"),
        BatchOp::CreateReplicationProfile(_) => Some("CreateReplicationProfile"),
        BatchOp::DropReplicationProfile(_) => Some("DropReplicationProfile"),
        BatchOp::CreatePublication(_) => Some("CreatePublication"),
        BatchOp::DropPublication(_) => Some("DropPublication"),
        BatchOp::CreateSubscription(_) => Some("CreateSubscription"),
        BatchOp::DropSubscription(_) => Some("DropSubscription"),
        BatchOp::AlterSubscription(_) => Some("AlterSubscription"),
        BatchOp::ListPublications(_) => Some("ListPublications"),
        BatchOp::ListSubscriptions(_) => Some("ListSubscriptions"),
        BatchOp::ReplicationStatus(_) => Some("ReplicationStatus"),
        BatchOp::ApplicationSchema(_) => Some("ApplicationSchema"),
        BatchOp::StartBackup(_) => Some("StartBackup"),
        BatchOp::BackupStatus(_) => Some("BackupStatus"),
        BatchOp::CancelBackup(_) => Some("CancelBackup"),
        BatchOp::ListActivity(_) => Some("ListActivity"),
        BatchOp::StartExport(_) => Some("StartExport"),
        BatchOp::ExportStatus(_) => Some("ExportStatus"),
        BatchOp::CancelExport(_) => Some("CancelExport"),
        BatchOp::CancelRequest(_) => Some("CancelRequest"),
        BatchOp::CancelTx(_) => Some("CancelTx"),
        BatchOp::CancelCursorAdmin(_) => Some("CancelCursorAdmin"),
        BatchOp::ListShapeStats(_) => Some("ListShapeStats"),
        BatchOp::ResetShapeStats(_) => Some("ResetShapeStats"),
        BatchOp::ListJournalHolds(_) => Some("ListJournalHolds"),
        BatchOp::CancelJournalHold(_) => Some("CancelJournalHold"),
        BatchOp::ReadLog(_) => Some("ReadLog"),
        BatchOp::ReadAudit(_) => Some("ReadAudit"),
        BatchOp::ServerMetrics(_) => Some("ServerMetrics"),
        // `BatchOp` is `#[non_exhaustive]`: unknown variants are refused by
        // name-less classification instead of silently allowed.
        _ => Some("Unknown"),
    }
}

/// Reject the first disallowed op in the full request tree.
pub(super) fn check_guest_ops(req: &BatchRequest) -> Result<(), DbGatewayError> {
    for visit in BatchTreeVisitor::new(&req.queries) {
        if let Some(kind) = guest_op_kind(&visit.entry.op) {
            return Err(DbGatewayError::ExecutionSource {
                message: format!(
                    "execute: operation kind is not allowed through a function database gateway: {kind}"
                ),
                code: Some("gateway_op_disallowed".to_string()),
                source: Box::new(std::io::Error::new(std::io::ErrorKind::InvalidInput, kind)),
            });
        }
    }
    Ok(())
}
