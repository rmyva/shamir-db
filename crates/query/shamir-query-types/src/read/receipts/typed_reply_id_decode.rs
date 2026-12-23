use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer};

use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
};

use super::typed_reply_id::ReplyTypeId;

impl<'de> Deserialize<'de> for ReplyTypeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ReplyTypeIdVisitor)
    }
}

struct ReplyTypeIdVisitor;

impl<'de> Visitor<'de> for ReplyTypeIdVisitor {
    type Value = ReplyTypeId;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a pinned unsigned reply-type identifier")
    }

    fn visit_u8<E: de::Error>(self, id: u8) -> Result<Self::Value, E> {
        self.visit_id(u64::from(id))
    }

    fn visit_u16<E: de::Error>(self, id: u16) -> Result<Self::Value, E> {
        self.visit_id(u64::from(id))
    }

    fn visit_u32<E: de::Error>(self, id: u32) -> Result<Self::Value, E> {
        self.visit_id(u64::from(id))
    }

    fn visit_u64<E: de::Error>(self, id: u64) -> Result<Self::Value, E> {
        self.visit_id(id)
    }

    fn visit_i8<E: de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i16<E: de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i32<E: de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f32<E: de::Error>(self, _: f32) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_char<E: de::Error>(self, _: char) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
}

impl ReplyTypeIdVisitor {
    fn visit_id<E: de::Error>(self, id: u64) -> Result<ReplyTypeId, E> {
        let reply_id = match id {
            0 => ReplyTypeId::ExportStartReceipt,
            1 => ReplyTypeId::ExportStatusReceipt,
            2 => ReplyTypeId::ExportCancelReceipt,
            3 => ReplyTypeId::SeedRepositoryStatusReserved,
            4 => ReplyTypeId::ChangesSinceResponseDeferred,
            5 => ReplyTypeId::SchemaMigrationApplyResultDeferred,
            6 => ReplyTypeId::SchemaMigrationPlanResultDeferred,
            7 => ReplyTypeId::SchemaMigrationStatusResultDeferred,
            8 => ReplyTypeId::SeedRepositoryStatusLive,
            11 => ReplyTypeId::ListSubscriptions,
            12 => ReplyTypeId::ListPublications,
            13 => ReplyTypeId::ListIndexes,
            14 => ReplyTypeId::TableIndexDdlReceipt,
            15 => ReplyTypeId::RepoReceipt,
            16 => ReplyTypeId::AccessTree,
            17 => ReplyTypeId::FunctionValidatorReceipt,
            18 => ReplyTypeId::SchemaReceipt,
            19 => ReplyTypeId::RetentionReceipt,
            20 => ReplyTypeId::BufferConfig,
            21 => ReplyTypeId::DictionaryReceipt,
            25 => ReplyTypeId::DescribeTable,
            26 => ReplyTypeId::ListDirectory,
            27 => ReplyTypeId::BackupReceipt,
            _ => return Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        };
        Ok(reply_id)
    }
}
