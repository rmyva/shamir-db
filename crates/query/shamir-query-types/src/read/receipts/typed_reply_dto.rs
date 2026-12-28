use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use crate::admin::types::changes_since_response::ChangesSinceResponse;
use crate::admin::types::migration_ops::{
    ExportCancelReceipt, ExportStartReceipt, ExportStatusReceipt,
};
use crate::admin::types::repl_ops::SeedSubscriptionLiveStatus;
use crate::admin::types::schema_migration::protocol::{
    SchemaMigrationApplyResult, SchemaMigrationPlanResult, SchemaMigrationStatusResult,
};

use super::typed_reply_id::ReplyTypeId;

/// Typed payloads supported at the reply-record slot.
///
/// `#[non_exhaustive]`: new typed receipts are added over releases, so
/// downstream `match`es must carry a wildcard arm that refuses an unknown
/// payload, never silently accept it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TypedReplyDto {
    ExportStartReceipt(ExportStartReceipt),
    ExportStatusReceipt(ExportStatusReceipt),
    ExportCancelReceipt(ExportCancelReceipt),
    ChangesSinceResponse(ChangesSinceResponse),
    SchemaMigrationApplyResult(SchemaMigrationApplyResult),
    SchemaMigrationPlanResult(SchemaMigrationPlanResult),
    SchemaMigrationStatusResult(SchemaMigrationStatusResult),
    ListSubscriptions(crate::read::receipts::ListSubscriptionsReceipt),
    ListPublications(crate::read::receipts::ListPublicationsReceipt),
    ListIndexes(crate::read::receipts::ListIndexesReceipt),
    RepoReceipt(crate::read::receipts::RepoReceiptDto),
    AccessTree(crate::read::receipts::AccessTreeReceipt),
    AccessAck(crate::read::receipts::AccessAckReceipt),
    FunctionValidatorReceipt(crate::read::receipts::FunctionValidatorReceiptDto),
    SchemaReceipt(crate::read::receipts::SchemaReceiptDto),
    BufferConfig(crate::read::receipts::BufferConfigReceipt),
    SeedRepositoryStatusLive(SeedSubscriptionLiveStatus),
    DescribeTable(crate::read::receipts::DescribeTableReceipt),
    ListDirectory(crate::read::receipts::ListDirectoryReceipt),
    BackupReceipt(crate::read::receipts::BackupReceiptDto),
    DictionaryReceipt(crate::admin::types::DictionaryReceipt),
}

impl Serialize for TypedReplyDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.reply_type_id().id(), &TypedReplyPayload(self))?;
        map.end()
    }
}

struct TypedReplyPayload<'a>(&'a TypedReplyDto);

impl Serialize for TypedReplyPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_payload(serializer)
    }
}

impl TypedReplyDto {
    pub(crate) fn reply_type_id(&self) -> ReplyTypeId {
        match self {
            Self::ExportStartReceipt(_) => ReplyTypeId::ExportStartReceipt,
            Self::ExportStatusReceipt(_) => ReplyTypeId::ExportStatusReceipt,
            Self::ExportCancelReceipt(_) => ReplyTypeId::ExportCancelReceipt,
            Self::ChangesSinceResponse(_) => ReplyTypeId::ChangesSinceResponseDeferred,
            Self::SchemaMigrationApplyResult(_) => ReplyTypeId::SchemaMigrationApplyResultDeferred,
            Self::SchemaMigrationPlanResult(_) => ReplyTypeId::SchemaMigrationPlanResultDeferred,
            Self::SchemaMigrationStatusResult(_) => {
                ReplyTypeId::SchemaMigrationStatusResultDeferred
            }
            Self::ListSubscriptions(_) => ReplyTypeId::ListSubscriptions,
            Self::ListPublications(_) => ReplyTypeId::ListPublications,
            Self::ListIndexes(_) => ReplyTypeId::ListIndexes,
            Self::RepoReceipt(_) => ReplyTypeId::RepoReceipt,
            Self::AccessTree(_) | Self::AccessAck(_) => ReplyTypeId::AccessTree,
            Self::FunctionValidatorReceipt(_) => ReplyTypeId::FunctionValidatorReceipt,
            Self::SchemaReceipt(_) => ReplyTypeId::SchemaReceipt,
            Self::BufferConfig(_) => ReplyTypeId::BufferConfig,
            Self::SeedRepositoryStatusLive(_) => ReplyTypeId::SeedRepositoryStatusLive,
            Self::DescribeTable(_) => ReplyTypeId::DescribeTable,
            Self::ListDirectory(_) => ReplyTypeId::ListDirectory,
            Self::BackupReceipt(_) => ReplyTypeId::BackupReceipt,
            Self::DictionaryReceipt(_) => ReplyTypeId::DictionaryReceipt,
        }
    }

    pub(crate) fn serialize_payload<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match self {
            Self::ExportStartReceipt(value) => value.serialize(serializer),
            Self::ExportStatusReceipt(value) => value.serialize(serializer),
            Self::ExportCancelReceipt(value) => value.serialize(serializer),
            Self::ChangesSinceResponse(value) => value.serialize(serializer),
            Self::SchemaMigrationApplyResult(value) => value.serialize(serializer),
            Self::SchemaMigrationPlanResult(value) => value.serialize(serializer),
            Self::SchemaMigrationStatusResult(value) => value.serialize(serializer),
            Self::ListSubscriptions(value) => value.serialize(serializer),
            Self::ListPublications(value) => value.serialize(serializer),
            Self::ListIndexes(value) => value.serialize(serializer),
            Self::RepoReceipt(value) => value.serialize(serializer),
            Self::AccessTree(value) => {
                crate::read::receipts::AccessReceiptDto::AccessTree(value.clone())
                    .serialize(serializer)
            }
            Self::AccessAck(value) => value.serialize(serializer),
            Self::FunctionValidatorReceipt(value) => value.serialize(serializer),
            Self::SchemaReceipt(value) => value.serialize(serializer),
            Self::BufferConfig(value) => value.serialize(serializer),
            Self::SeedRepositoryStatusLive(value) => value.serialize(serializer),
            Self::DescribeTable(value) => value.serialize(serializer),
            Self::ListDirectory(value) => value.serialize(serializer),
            Self::BackupReceipt(value) => value.serialize(serializer),
            Self::DictionaryReceipt(value) => value.serialize(serializer),
        }
    }
}
