use std::fmt;

use serde::de::{self, IgnoredAny, Visitor};
use serde::{Deserialize, Deserializer};

use crate::read::receipts::{AccessAckReceipt, AccessReceiptDto, ReplyTypeId, TypedReplyDto};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};
use crate::wire::codec::strict_ids::TolerantReplyScope;

impl<'de> Deserialize<'de> for TypedReplyDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // #2618: inside this typed-reply payload an unknown optional member
        // is skipped together with everything nested inside it; duplicates,
        // wrong types, missing required members, unknown variants and depth
        // stay refused. The same types stay strict as request payloads.
        let _scope = TolerantReplyScope::enter();
        deserializer.deserialize_any(TypedReplyDtoVisitor)
    }
}

struct TypedReplyDtoVisitor;

impl<'de> Visitor<'de> for TypedReplyDtoVisitor {
    type Value = TypedReplyDto;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a one-entry unsigned reply-id map")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Some(id) = map.next_key::<ReplyTypeId>()? else {
            return Err(de::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE));
        };
        let value = match id {
            ReplyTypeId::ExportStartReceipt => TypedReplyDto::ExportStartReceipt(map.next_value()?),
            ReplyTypeId::ExportStatusReceipt => {
                TypedReplyDto::ExportStatusReceipt(map.next_value()?)
            }
            ReplyTypeId::ExportCancelReceipt => {
                TypedReplyDto::ExportCancelReceipt(map.next_value()?)
            }
            ReplyTypeId::ChangesSinceResponseDeferred => {
                TypedReplyDto::ChangesSinceResponse(map.next_value()?)
            }
            ReplyTypeId::SchemaMigrationApplyResultDeferred => {
                TypedReplyDto::SchemaMigrationApplyResult(map.next_value()?)
            }
            ReplyTypeId::SchemaMigrationPlanResultDeferred => {
                TypedReplyDto::SchemaMigrationPlanResult(map.next_value()?)
            }
            ReplyTypeId::SchemaMigrationStatusResultDeferred => {
                TypedReplyDto::SchemaMigrationStatusResult(map.next_value()?)
            }
            ReplyTypeId::ListSubscriptions => TypedReplyDto::ListSubscriptions(map.next_value()?),
            ReplyTypeId::ListPublications => TypedReplyDto::ListPublications(map.next_value()?),
            ReplyTypeId::ListIndexes => TypedReplyDto::ListIndexes(map.next_value()?),
            ReplyTypeId::RepoReceipt => TypedReplyDto::RepoReceipt(map.next_value()?),
            ReplyTypeId::AccessTree => {
                let receipt: AccessReceiptDto = map.next_value()?;
                match receipt {
                    AccessReceiptDto::AccessTree(value) => TypedReplyDto::AccessTree(value),
                    AccessReceiptDto::Chmod(value) => {
                        TypedReplyDto::AccessAck(AccessAckReceipt::Chmod(value))
                    }
                    AccessReceiptDto::Chown(value) => {
                        TypedReplyDto::AccessAck(AccessAckReceipt::Chown(value))
                    }
                    AccessReceiptDto::Chgrp(value) => {
                        TypedReplyDto::AccessAck(AccessAckReceipt::Chgrp(value))
                    }
                }
            }
            ReplyTypeId::FunctionValidatorReceipt => {
                TypedReplyDto::FunctionValidatorReceipt(map.next_value()?)
            }
            ReplyTypeId::SchemaReceipt => TypedReplyDto::SchemaReceipt(map.next_value()?),
            ReplyTypeId::BufferConfig => TypedReplyDto::BufferConfig(map.next_value()?),
            ReplyTypeId::DescribeTable => TypedReplyDto::DescribeTable(map.next_value()?),
            ReplyTypeId::ListDirectory => TypedReplyDto::ListDirectory(map.next_value()?),
            ReplyTypeId::BackupReceipt => TypedReplyDto::BackupReceipt(map.next_value()?),
            ReplyTypeId::DictionaryReceipt => TypedReplyDto::DictionaryReceipt(map.next_value()?),
            ReplyTypeId::SeedRepositoryStatusLive => {
                TypedReplyDto::SeedRepositoryStatusLive(map.next_value()?)
            }
            ReplyTypeId::SeedRepositoryStatusReserved
            | ReplyTypeId::TableIndexDdlReceipt
            | ReplyTypeId::RetentionReceipt => {
                return Err(de::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER));
            }
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(de::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
        }
        Ok(value)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
}
