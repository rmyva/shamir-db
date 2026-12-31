//! Second exhaustive `BatchOp` match: a unique dense index per variant.
//!
//! The ledger test checks that the indices of [`super::all_variants`]
//! form exactly `0..N` with no gaps or duplicates, so a variant added to
//! one of the two exhaustive matches but forgotten in the other fails the
//! test (and a variant removed from the enum fails to compile both).

use shamir_query_types::batch::BatchOp;

/// Number of `BatchOp` variants: the last arm index below plus one. Bump it
/// together with a new arm; the ledger test pins it against `all_variants()`.
pub const VARIANT_COUNT: usize = 94;
/// Sentinel index for a `BatchOp` variant the ledger does not know yet
/// (`BatchOp` is `#[non_exhaustive]`); never equal to a known index.
pub const UNKNOWN_VARIANT_INDEX: usize = usize::MAX;

/// A unique index per `BatchOp` variant; unknown variants get the sentinel.
pub fn variant_index(op: &BatchOp) -> usize {
    match op {
        BatchOp::Read(_) => 0,
        BatchOp::Insert(_) => 1,
        BatchOp::Update(_) => 2,
        BatchOp::Set(_) => 3,
        BatchOp::Delete(_) => 4,
        BatchOp::CreateDb(_) => 5,
        BatchOp::DropDb(_) => 6,
        BatchOp::CreateRepo(_) => 7,
        BatchOp::DropRepo(_) => 8,
        BatchOp::RenameRepo(_) => 9,
        BatchOp::AlterRepo(_) => 10,
        BatchOp::RenameDb(_) => 11,
        BatchOp::CreateTable(_) => 12,
        BatchOp::DropTable(_) => 13,
        BatchOp::RenameTable(_) => 14,
        BatchOp::CreateIndex(_) => 15,
        BatchOp::DropIndex(_) => 16,
        BatchOp::RenameIndex(_) => 17,
        BatchOp::SetBufferConfig(_) => 18,
        BatchOp::GetBufferConfig(_) => 19,
        BatchOp::AlterBufferConfig(_) => 20,
        BatchOp::List(_) => 21,
        BatchOp::CreateUser(_) => 22,
        BatchOp::DropUser(_) => 23,
        BatchOp::GrantRole(_) => 24,
        BatchOp::RevokeRole(_) => 25,
        BatchOp::Chmod(_) => 26,
        BatchOp::Chown(_) => 27,
        BatchOp::Chgrp(_) => 28,
        BatchOp::CreateGroup(_) => 29,
        BatchOp::DropGroup(_) => 30,
        BatchOp::RenameGroup(_) => 31,
        BatchOp::AddGroupMember(_) => 32,
        BatchOp::RemoveGroupMember(_) => 33,
        BatchOp::AccessTree(_) => 34,
        BatchOp::CreateFunction(_) => 35,
        BatchOp::DropFunction(_) => 36,
        BatchOp::RenameFunction(_) => 37,
        BatchOp::DescribeFunction(_) => 38,
        BatchOp::ExportFunction(_) => 39,
        BatchOp::CheckFunction(_) => 40,
        BatchOp::AlterFunction(_) => 41,
        BatchOp::CreateValidator(_) => 42,
        BatchOp::DropValidator(_) => 43,
        BatchOp::RenameValidator(_) => 44,
        BatchOp::BindValidator(_) => 45,
        BatchOp::UnbindValidator(_) => 46,
        BatchOp::ListValidators(_) => 47,
        BatchOp::SetTableSchema(_) => 48,
        BatchOp::AddSchemaRule(_) => 49,
        BatchOp::RemoveSchemaRule(_) => 50,
        BatchOp::GetTableSchema(_) => 51,
        BatchOp::DescribeTable(_) => 52,
        BatchOp::DescribeRepo(_) => 53,
        BatchOp::CreateFunctionFolder(_) => 54,
        BatchOp::RenameFunctionFolder(_) => 55,
        BatchOp::InternerDump(_) => 56,
        BatchOp::InternerTouch(_) => 57,
        BatchOp::PurgeHistory(_) => 58,
        BatchOp::SetRetention(_) => 59,
        BatchOp::ChangesSince(_) => 60,
        BatchOp::Call(_) => 61,
        BatchOp::Batch(_) => 62,
        BatchOp::ForEach(_) => 63,
        BatchOp::Subscribe(_) => 64,
        BatchOp::Unsubscribe(_) => 65,
        BatchOp::CreateReplicationProfile(_) => 66,
        BatchOp::DropReplicationProfile(_) => 67,
        BatchOp::CreatePublication(_) => 68,
        BatchOp::DropPublication(_) => 69,
        BatchOp::CreateSubscription(_) => 70,
        BatchOp::DropSubscription(_) => 71,
        BatchOp::AlterSubscription(_) => 72,
        BatchOp::ListPublications(_) => 73,
        BatchOp::ListSubscriptions(_) => 74,
        BatchOp::ReplicationStatus(_) => 75,
        BatchOp::ApplicationSchema(_) => 76,
        BatchOp::StartBackup(_) => 77,
        BatchOp::BackupStatus(_) => 78,
        BatchOp::CancelBackup(_) => 79,
        BatchOp::ListActivity(_) => 80,
        BatchOp::StartExport(_) => 81,
        BatchOp::ExportStatus(_) => 82,
        BatchOp::CancelExport(_) => 83,
        BatchOp::CancelRequest(_) => 84,
        BatchOp::CancelTx(_) => 85,
        BatchOp::CancelCursorAdmin(_) => 86,
        BatchOp::ListShapeStats(_) => 87,
        BatchOp::ResetShapeStats(_) => 88,
        BatchOp::ListJournalHolds(_) => 89,
        BatchOp::CancelJournalHold(_) => 90,
        BatchOp::ReadLog(_) => 91,
        BatchOp::ReadAudit(_) => 92,
        BatchOp::ServerMetrics(_) => 93,
        // `BatchOp` is `#[non_exhaustive]`: unknown variants get the sentinel
        // instead of silently reusing a known index.
        _ => UNKNOWN_VARIANT_INDEX,
    }
}
