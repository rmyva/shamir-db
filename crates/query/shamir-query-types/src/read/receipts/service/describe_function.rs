//! Reply id 17: function and validator receipts, keyed by an op-kind member.
//!
//! `{0: op_kind, 1: payload}` where op-kind 0 is DescribeFunction and op-kind 1
//! is the ListValidators binding list (`{0: [binding], 1: table}`).

use std::fmt;

use serde::de::{self, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::read::receipts::base::numeric_wire::numeric_serde_fields;
use crate::read::receipts::base::numeric_wire::numeric_u8_enum;
use crate::read::receipts::base::numeric_wire::StrictU8;

use super::list_directory::ListValidatorsReceipt;

/// Reply id 17 payload.
#[derive(Debug, Clone, PartialEq)]
pub enum FunctionValidatorReceiptDto {
    DescribeFunction(DescribeFunctionReceipt),
    ListValidators(ListValidatorsReceipt),
}

/// Op-kind 0: DESCRIBE FUNCTION (`{0: name, 1: lang, 2: origin, 3: abi,
/// 4: hash, 5: size, 6: optimize, 7: tier, 8: state, 9: lang_version}`).
/// Member 9 is optional and absent for rows compiled before the language
/// version was recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct DescribeFunctionReceipt {
    pub name: String,
    pub lang: String,
    /// Member 9, optional: version of the `shamir` language the stored
    /// source was compiled with; absent for old rows and non-shamir.
    pub lang_version: Option<Option<u32>>,
    pub origin: Option<Option<String>>,
    pub abi: Option<Option<u32>>,
    pub hash: Option<Option<String>>,
    pub size: Option<Option<u64>>,
    pub optimize: FunctionTierMode,
    pub tier: Option<Option<DescribeFunctionTier>>,
    pub state: DescribeFunctionState,
}

/// Live tier report (`{0: tier, 1: mode, 2: calls_observed, 3: upgrade_state}`).
#[derive(Debug, Clone, PartialEq)]
pub struct DescribeFunctionTier {
    pub tier: FunctionTierKind,
    pub mode: FunctionTierMode,
    pub calls_observed: u64,
    pub upgrade_state: FunctionUpgradeState,
}

/// Live tier kind; tags 0 Fast, 1 Optimized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionTierKind {
    Fast,
    Optimized,
}

/// Optimize policy / tier mode; tags 0 Auto, 1 Now, 2 Never.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionTierMode {
    Auto,
    Now,
    Never,
}

/// Tier upgrade state; tags 0 Idle, 1 Scheduled, 2 Failed, 3 Done, 4 Exhausted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionUpgradeState {
    Idle,
    Scheduled,
    Failed,
    Done,
    Exhausted,
}

numeric_u8_enum!(FunctionTierKind, Fast => 0, Optimized => 1);
numeric_u8_enum!(FunctionTierMode, Auto => 0, Now => 1, Never => 2);
numeric_u8_enum!(
    FunctionUpgradeState,
    Idle => 0,
    Scheduled => 1,
    Failed => 2,
    Done => 3,
    Exhausted => 4
);

/// Runtime availability; member 0 kind (0 loaded, 1 unloadable, 2 corrupt),
/// member 1 reason (unloadable) or expected hash (corrupt), member 2 actual
/// hash (corrupt).
#[derive(Debug, Clone, PartialEq)]
pub enum DescribeFunctionState {
    Loaded,
    Unloadable { reason: String },
    Corrupt { expected: String, actual: String },
}

impl Serialize for DescribeFunctionState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(match self {
            Self::Loaded => 1,
            Self::Unloadable { .. } => 2,
            Self::Corrupt { .. } => 3,
        }))?;
        match self {
            Self::Loaded => map.serialize_entry(&0u8, &0u8)?,
            Self::Unloadable { reason } => {
                map.serialize_entry(&0u8, &1u8)?;
                map.serialize_entry(&1u8, reason)?;
            }
            Self::Corrupt { expected, actual } => {
                map.serialize_entry(&0u8, &2u8)?;
                map.serialize_entry(&1u8, expected)?;
                map.serialize_entry(&2u8, actual)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for DescribeFunctionState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(DescribeFunctionStateVisitor)
    }
}

struct DescribeFunctionStateVisitor;

impl<'de> Visitor<'de> for DescribeFunctionStateVisitor {
    type Value = DescribeFunctionState;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a describe function state map")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut kind: Option<u8> = None;
        let mut first: Option<String> = None;
        let mut second: Option<String> = None;
        // Unconditional seen-set (#2618): a repeated member id is refused,
        // known or unknown; an UNKNOWN id's whole value is drained with
        // IgnoredAny and skipped (success replies only gain optional members).
        let mut seen: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<StrictU8>()? {
            match key.0 {
                0 if kind.is_none() => kind = Some(map.next_value::<StrictU8>()?.0),
                1 if first.is_none() => first = Some(map.next_value::<String>()?),
                2 if second.is_none() => second = Some(map.next_value::<String>()?),
                other if other != 0 && other != 1 && other != 2 && seen.insert(other) => {
                    // Old code refused any id outside {0, 1, 2}; the
                    // compatibility contract now skips an unknown member's
                    // value while still refusing a repeated id.
                    let _: de::IgnoredAny = map.next_value()?;
                }
                _ => {
                    return Err(de::Error::custom(
                        "invalid or duplicate describe function state member",
                    ));
                }
            }
        }
        match (kind, first, second) {
            (Some(0), None, None) => Ok(DescribeFunctionState::Loaded),
            (Some(1), Some(reason), None) => Ok(DescribeFunctionState::Unloadable { reason }),
            (Some(2), Some(expected), Some(actual)) => {
                Ok(DescribeFunctionState::Corrupt { expected, actual })
            }
            _ => Err(de::Error::custom(
                "incomplete or mismatched describe function state",
            )),
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("describe function state must be a map"))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("describe function state must be a map"))
    }
}

mod numeric {
    use serde::{Deserialize, Serialize};

    use super::{
        DescribeFunctionState, DescribeFunctionTier, FunctionTierKind, FunctionTierMode,
        FunctionUpgradeState,
    };

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorDescribeFunction {
        pub name: String,
        pub lang: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub origin: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub abi: Option<Option<u32>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub hash: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub size: Option<Option<u64>>,
        pub optimize: FunctionTierMode,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub tier: Option<Option<DescribeFunctionTier>>,
        pub state: DescribeFunctionState,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub lang_version: Option<Option<u32>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorDescribeFunctionTier {
        pub tier: FunctionTierKind,
        pub mode: FunctionTierMode,
        pub calls_observed: u64,
        pub upgrade_state: FunctionUpgradeState,
    }
}

numeric_serde_fields!(
    DescribeFunctionReceipt,
    numeric,
    MirrorDescribeFunction,
    [
        name,
        lang,
        origin,
        abi,
        hash,
        size,
        optimize,
        tier,
        state,
        lang_version
    ]
);
numeric_serde_fields!(
    DescribeFunctionTier,
    numeric,
    MirrorDescribeFunctionTier,
    [tier, mode, calls_observed, upgrade_state]
);

impl Serialize for FunctionValidatorReceiptDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::DescribeFunction(payload) => {
                map.serialize_entry(&0u8, &0u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::ListValidators(payload) => {
                map.serialize_entry(&0u8, &1u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for FunctionValidatorReceiptDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(FunctionValidatorReceiptVisitor)
    }
}

struct FunctionValidatorReceiptVisitor;

impl<'de> Visitor<'de> for FunctionValidatorReceiptVisitor {
    type Value = FunctionValidatorReceiptDto;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a function/validator receipt with numeric members 0 and 1")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut op_kind: Option<u8> = None;
        let mut payload: Option<FunctionValidatorPayload> = None;
        // Unconditional seen-set (#2618): a repeated member id is refused,
        // known or unknown; an UNKNOWN id's whole value is drained with
        // IgnoredAny and skipped (success replies only gain optional members).
        let mut seen: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<StrictU8>()? {
            match key.0 {
                0 if op_kind.is_none() => op_kind = Some(map.next_value::<StrictU8>()?.0),
                1 if payload.is_none() => {
                    let op_kind = op_kind.ok_or_else(|| {
                        de::Error::custom("function receipt op-kind must precede payload")
                    })?;
                    payload = Some(match op_kind {
                        0 => FunctionValidatorPayload::DescribeFunction(map.next_value()?),
                        1 => FunctionValidatorPayload::ListValidators(map.next_value()?),
                        _ => return Err(de::Error::custom("unknown function receipt op-kind")),
                    });
                }
                other if other != 0 && other != 1 && seen.insert(other) => {
                    // Old code refused any id outside {0, 1}; the
                    // compatibility contract now skips an unknown member's
                    // value while still refusing a repeated id.
                    let _: de::IgnoredAny = map.next_value()?;
                }
                _ => {
                    return Err(de::Error::custom(
                        "invalid or duplicate function receipt member",
                    ));
                }
            }
        }
        match (op_kind, payload) {
            (Some(0), Some(FunctionValidatorPayload::DescribeFunction(value))) => {
                Ok(FunctionValidatorReceiptDto::DescribeFunction(value))
            }
            (Some(1), Some(FunctionValidatorPayload::ListValidators(value))) => {
                Ok(FunctionValidatorReceiptDto::ListValidators(value))
            }
            _ => Err(de::Error::custom("incomplete function receipt")),
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("function receipt must be a map"))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("function receipt must be a map"))
    }
}

enum FunctionValidatorPayload {
    DescribeFunction(DescribeFunctionReceipt),
    ListValidators(ListValidatorsReceipt),
}
