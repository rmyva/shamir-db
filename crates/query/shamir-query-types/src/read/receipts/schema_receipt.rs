use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::admin::{BufferConfigDto, FieldRuleDto, Retention};
use crate::wire::codec::is_wire_mode;

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SchemaGetReceipt {
    pub table: String,
    pub repo: String,
    pub schema: Vec<FieldRuleDto>,
    pub schema_version: u64,
}

#[derive(Debug, Clone, PartialEq)]
/// Schema mutation payload. Double options preserve omitted versus explicit nil.
pub struct SchemaMutationReceipt {
    pub table: Option<Option<String>>,
    pub repo: Option<Option<String>>,
    pub ok: Option<Option<bool>>,
    pub schema_version: u64,
    pub removed: Option<Option<bool>>,
}

/// Catalogue index entry; index names are strings, never field paths.
#[derive(Debug, Clone, PartialEq)]
pub struct SchemaIndexEntry {
    pub name: String,
    pub unique: bool,
    pub kind: Option<String>,
}

/// Validator catalogue binding.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatorBindingDto {
    pub validator_id: String,
    pub priority: u16,
}

/// Numeric record-25 DESCRIBE TABLE body, members 0 through 10.
#[derive(Debug, Clone, PartialEq)]
pub struct DescribeTableReceipt {
    pub table: String,
    pub repo: String,
    pub schema: Vec<FieldRuleDto>,
    pub schema_version: u64,
    pub indexes: Vec<SchemaIndexEntry>,
    pub validators: Vec<ValidatorBindingDto>,
    pub retention: Option<Option<Retention>>,
    pub buffer: Option<Option<BufferConfigDto>>,
    pub owner: Option<Option<String>>,
    pub group: Option<Option<String>>,
    pub mode: Option<Option<u32>>,
}

fn serialize_list_indexes_target<S: Serializer>(
    target: &u8,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if *target != 3 {
        return Err(serde::ser::Error::custom("LIST INDEXES target must be 3"));
    }
    serializer.serialize_u8(*target)
}

const UNSIGNED_U8_OUT_OF_RANGE: &str = "schema receipt integer out of u8 range";

/// Strict unsigned MessagePack marker for receipt identifiers: accepts any
/// unsigned marker whose value fits `u8`; rejects signed markers outright.
struct UnsignedU8(u8);

impl<'de> Deserialize<'de> for UnsignedU8 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UnsignedU8Visitor;

        impl serde::de::Visitor<'_> for UnsignedU8Visitor {
            type Value = UnsignedU8;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an unsigned integer marker")
            }

            fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(UnsignedU8(value))
            }

            fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Self::Value, E> {
                u8::try_from(value)
                    .map(UnsignedU8)
                    .map_err(|_| E::custom(UNSIGNED_U8_OUT_OF_RANGE))
            }

            fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Self::Value, E> {
                u8::try_from(value)
                    .map(UnsignedU8)
                    .map_err(|_| E::custom(UNSIGNED_U8_OUT_OF_RANGE))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                u8::try_from(value)
                    .map(UnsignedU8)
                    .map_err(|_| E::custom(UNSIGNED_U8_OUT_OF_RANGE))
            }

            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }

            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }

            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }

            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }

            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
        }

        // `deserialize_any` keeps exact MessagePack marker provenance under
        // `StrictIds`, whose typed entry points bypass `StrictVisitor`; the
        // signed callbacks above are the sole strictness guarantee.
        deserializer.deserialize_any(UnsignedU8Visitor)
    }
}

fn deserialize_list_indexes_target<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u8, D::Error> {
    let target = UnsignedU8::deserialize(deserializer)?.0;
    if target != 3 {
        return Err(serde::de::Error::custom("LIST INDEXES target must be 3"));
    }
    Ok(target)
}

/// LIST INDEXES target 3; table/repo are recovered from the request.
#[derive(Debug, Clone, PartialEq)]
pub struct ListIndexesReceipt {
    pub target: u8,
    pub indexes: Vec<SchemaIndexEntry>,
}

// Private serde DTOs retain declaration-order numeric member IDs through IndexedKeys.
// Keeping these separate prevents the public DTOs from being accidentally used in named mode.
mod numeric {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Get {
        pub table: String,
        pub repo: String,
        pub schema: Vec<FieldRuleDto>,
        pub schema_version: u64,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Mutation {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub table: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub repo: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub ok: Option<Option<bool>>,
        pub schema_version: u64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub removed: Option<Option<bool>>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Index {
        pub name: String,
        pub unique: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub kind: Option<String>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Validator {
        pub validator_id: String,
        pub priority: u16,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Describe {
        pub table: String,
        pub repo: String,
        pub schema: Vec<FieldRuleDto>,
        pub schema_version: u64,
        pub indexes: Vec<Index>,
        pub validators: Vec<Validator>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub retention: Option<Option<Retention>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub buffer: Option<Option<BufferConfigDto>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub owner: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub group: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        pub mode: Option<Option<u32>>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct ListIndexes {
        #[serde(
            serialize_with = "serialize_list_indexes_target",
            deserialize_with = "deserialize_list_indexes_target"
        )]
        pub target: u8,
        pub indexes: Vec<Index>,
    }
}

macro_rules! numeric_serde {
    ($ty:ty, $helper:ty, $to:expr, $from:expr) => {
        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                if !is_wire_mode() {
                    return Err(serde::ser::Error::custom(
                        "schema receipt requires numeric wire encoding",
                    ));
                }
                let helper: $helper = ($to)(self);
                helper.serialize(serializer)
            }
        }
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                if !is_wire_mode() {
                    return Err(serde::de::Error::custom(
                        "schema receipt requires numeric wire decoding",
                    ));
                }
                let helper = <$helper>::deserialize(deserializer)?;
                Ok(($from)(helper))
            }
        }
    };
}

numeric_serde!(
    SchemaGetReceipt,
    numeric::Get,
    |v: &SchemaGetReceipt| numeric::Get {
        table: v.table.clone(),
        repo: v.repo.clone(),
        schema: v.schema.clone(),
        schema_version: v.schema_version
    },
    |v: numeric::Get| SchemaGetReceipt {
        table: v.table,
        repo: v.repo,
        schema: v.schema,
        schema_version: v.schema_version
    }
);
numeric_serde!(
    SchemaMutationReceipt,
    numeric::Mutation,
    |v: &SchemaMutationReceipt| numeric::Mutation {
        table: v.table.clone(),
        repo: v.repo.clone(),
        ok: v.ok,
        schema_version: v.schema_version,
        removed: v.removed
    },
    |v: numeric::Mutation| SchemaMutationReceipt {
        table: v.table,
        repo: v.repo,
        ok: v.ok,
        schema_version: v.schema_version,
        removed: v.removed
    }
);
numeric_serde!(
    SchemaIndexEntry,
    numeric::Index,
    |v: &SchemaIndexEntry| numeric::Index {
        name: v.name.clone(),
        unique: v.unique,
        kind: v.kind.clone()
    },
    |v: numeric::Index| SchemaIndexEntry {
        name: v.name,
        unique: v.unique,
        kind: v.kind
    }
);
numeric_serde!(
    ValidatorBindingDto,
    numeric::Validator,
    |v: &ValidatorBindingDto| numeric::Validator {
        validator_id: v.validator_id.clone(),
        priority: v.priority
    },
    |v: numeric::Validator| ValidatorBindingDto {
        validator_id: v.validator_id,
        priority: v.priority
    }
);
numeric_serde!(
    DescribeTableReceipt,
    numeric::Describe,
    |v: &DescribeTableReceipt| numeric::Describe {
        table: v.table.clone(),
        repo: v.repo.clone(),
        schema: v.schema.clone(),
        schema_version: v.schema_version,
        indexes: v
            .indexes
            .iter()
            .map(|i| numeric::Index {
                name: i.name.clone(),
                unique: i.unique,
                kind: i.kind.clone()
            })
            .collect(),
        validators: v
            .validators
            .iter()
            .map(|i| numeric::Validator {
                validator_id: i.validator_id.clone(),
                priority: i.priority
            })
            .collect(),
        retention: v.retention.clone(),
        buffer: v.buffer.clone(),
        owner: v.owner.clone(),
        group: v.group.clone(),
        mode: v.mode,
    },
    |v: numeric::Describe| DescribeTableReceipt {
        table: v.table,
        repo: v.repo,
        schema: v.schema,
        schema_version: v.schema_version,
        indexes: v
            .indexes
            .into_iter()
            .map(|i| SchemaIndexEntry {
                name: i.name,
                unique: i.unique,
                kind: i.kind
            })
            .collect(),
        validators: v
            .validators
            .into_iter()
            .map(|i| ValidatorBindingDto {
                validator_id: i.validator_id,
                priority: i.priority
            })
            .collect(),
        retention: v.retention,
        buffer: v.buffer,
        owner: v.owner,
        group: v.group,
        mode: v.mode,
    }
);
numeric_serde!(
    ListIndexesReceipt,
    numeric::ListIndexes,
    |v: &ListIndexesReceipt| numeric::ListIndexes {
        target: v.target,
        indexes: v
            .indexes
            .iter()
            .map(|i| numeric::Index {
                name: i.name.clone(),
                unique: i.unique,
                kind: i.kind.clone()
            })
            .collect(),
    },
    |v: numeric::ListIndexes| ListIndexesReceipt {
        target: v.target,
        indexes: v
            .indexes
            .into_iter()
            .map(|i| SchemaIndexEntry {
                name: i.name,
                unique: i.unique,
                kind: i.kind
            })
            .collect(),
    }
);

/// Tag-18 payload with the existing BatchOp tag and operation-specific payload.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaReceiptDto {
    Get(SchemaGetReceipt),
    Mutation {
        operation_tag: u8,
        receipt: SchemaMutationReceipt,
    },
}

impl Serialize for SchemaReceiptDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "schema receipt requires numeric wire encoding",
            ));
        }
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::Get(value) => {
                map.serialize_entry(&0u8, &55u8)?;
                map.serialize_entry(&1u8, value)?;
            }
            Self::Mutation {
                operation_tag,
                receipt,
            } => {
                if !matches!(*operation_tag, 52..=54) {
                    return Err(serde::ser::Error::custom(
                        "invalid schema mutation operation tag",
                    ));
                }
                map.serialize_entry(&0u8, operation_tag)?;
                map.serialize_entry(&1u8, receipt)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SchemaReceiptDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(serde::de::Error::custom(
                "schema receipt requires numeric wire decoding",
            ));
        }
        deserializer.deserialize_map(SchemaReceiptVisitor)
    }
}

struct SchemaReceiptVisitor;
impl<'de> serde::de::Visitor<'de> for SchemaReceiptVisitor {
    type Value = SchemaReceiptDto;
    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("schema receipt with numeric members 0 and 1")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut tag = None;
        let mut payload: Option<SchemaReceiptPayloadOwned> = None;
        while let Some(key) = map.next_key::<UnsignedU8>()? {
            match key.0 {
                0 if tag.is_none() => tag = Some(map.next_value::<UnsignedU8>()?.0),
                1 if payload.is_none() => {
                    let op = tag.ok_or_else(|| {
                        serde::de::Error::custom("schema op tag must precede payload")
                    })?;
                    payload = Some(match op {
                        55 => SchemaReceiptPayloadOwned::Get(map.next_value()?),
                        52..=54 => SchemaReceiptPayloadOwned::Mutation(map.next_value()?),
                        _ => return Err(serde::de::Error::custom("unknown schema operation tag")),
                    });
                }
                _ => {
                    return Err(serde::de::Error::custom(
                        "invalid or duplicate schema receipt member",
                    ));
                }
            }
        }
        match (tag, payload) {
            (Some(55), Some(SchemaReceiptPayloadOwned::Get(value))) => {
                Ok(SchemaReceiptDto::Get(value))
            }
            (Some(op @ 52..=54), Some(SchemaReceiptPayloadOwned::Mutation(receipt))) => {
                Ok(SchemaReceiptDto::Mutation {
                    operation_tag: op,
                    receipt,
                })
            }
            _ => Err(serde::de::Error::custom("incomplete schema receipt")),
        }
    }
}

enum SchemaReceiptPayloadOwned {
    Get(SchemaGetReceipt),
    Mutation(SchemaMutationReceipt),
}
