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
use crate::wire::codec::is_wire_mode;

use super::typed_reply_id::ReplyTypeId;

/// Typed payloads supported at the reply-record slot.
#[derive(Debug, Clone, PartialEq)]
pub enum TypedReplyDto {
    ExportStartReceipt(ExportStartReceipt),
    ExportStatusReceipt(ExportStatusReceipt),
    ExportCancelReceipt(ExportCancelReceipt),
    ChangesSinceResponse(ChangesSinceResponse),
    SchemaMigrationApplyResult(SchemaMigrationApplyResult),
    SchemaMigrationPlanResult(SchemaMigrationPlanResult),
    SchemaMigrationStatusResult(SchemaMigrationStatusResult),
    ListIndexes(crate::read::receipts::ListIndexesReceipt),
    SchemaReceipt(crate::read::receipts::SchemaReceiptDto),
    SeedRepositoryStatusLive(SeedSubscriptionLiveStatus),
    DescribeTable(crate::read::receipts::DescribeTableReceipt),
    DictionaryReceipt(crate::admin::types::DictionaryReceipt),
}

impl Serialize for TypedReplyDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if is_wire_mode() {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&self.reply_type_id().id(), &TypedReplyPayload(self))?;
            map.end()
        } else {
            self.serialize_payload(serializer)
        }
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
            Self::ListIndexes(_) => ReplyTypeId::ListIndexes,
            Self::SchemaReceipt(_) => ReplyTypeId::SchemaReceipt,
            Self::SeedRepositoryStatusLive(_) => ReplyTypeId::SeedRepositoryStatusLive,
            Self::DescribeTable(_) => ReplyTypeId::DescribeTable,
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
            Self::ListIndexes(value) => value.serialize(serializer),
            Self::SchemaReceipt(value) => value.serialize(serializer),
            Self::SeedRepositoryStatusLive(value) => value.serialize(serializer),
            Self::DescribeTable(value) => value.serialize(serializer),
            Self::DictionaryReceipt(value) => value.serialize(serializer),
        }
    }
}
