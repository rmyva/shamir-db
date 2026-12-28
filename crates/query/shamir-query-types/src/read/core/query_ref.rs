//! Slot-native query navigation DTOs for batch references.

use std::fmt;

use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::read::core::field_path::{FieldId, OpSlot, OutputSlot};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};

/// One typed navigation step in a query reference.
///
/// Row-10 value navigation (`FilterValue::Navigation`) reuses this type; the
/// `IndexFromEnd` variant carries its negative-from-end list index (wire
/// `{1: i64}` with a negative payload). Batch `RefStep` references keep a
/// strictly unsigned index and reject `IndexFromEnd` in both directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavStep {
    Field(FieldId),
    Index(u64),
    /// Negative list index counting from the end (row-10 value navigation).
    IndexFromEnd(i64),
    All,
    Count,
    ProjectedColumn(OutputSlot),
    Identity,
    NestedResult(OpSlot),
}

impl Serialize for NavStep {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Field(value) => serialize_tagged(serializer, 0, value),
            Self::Index(value) => serialize_tagged(serializer, 1, value),
            Self::IndexFromEnd(value) => serialize_tagged(serializer, 1, value),
            Self::All => serializer.serialize_u64(2),
            Self::Count => serializer.serialize_u64(3),
            Self::ProjectedColumn(value) => serialize_tagged(serializer, 4, value),
            Self::Identity => serializer.serialize_u64(5),
            Self::NestedResult(value) => serialize_tagged(serializer, 6, value),
        }
    }
}

impl<'de> Deserialize<'de> for NavStep {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NavStepVisitor)
    }
}

struct NavStepVisitor;

impl<'de> Visitor<'de> for NavStepVisitor {
    type Value = NavStep;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric navigation tag or a one-entry tagged map")
    }

    fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }
    fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }
    fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }
    fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
        match value {
            2 => Ok(NavStep::All),
            3 => Ok(NavStep::Count),
            5 => Ok(NavStep::Identity),
            _ => Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        }
    }
    fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
        u64::try_from(value)
            .map_err(|_| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            .and_then(|value| self.visit_u64(value))
    }
    fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let tag = map
            .next_key::<Unsigned>()?
            .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
            .0;
        let step = match tag {
            0 => NavStep::Field(map.next_value::<FieldId>()?),
            1 => map.next_value::<RowIndex>()?.into_step(),
            4 => NavStep::ProjectedColumn(OutputSlot(map.next_value::<Unsigned>()?.0)),
            6 => NavStep::NestedResult(OpSlot(map.next_value::<Unsigned>()?.0)),
            _ => {
                return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER));
            }
        };
        if map.next_key::<Unsigned>()?.is_some() {
            return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
        }
        Ok(step)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
    fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
}

/// Signed-or-unsigned payload of the shared index tag (`1`) that maps to
/// `NavStep::Index` (nonnegative) or `NavStep::IndexFromEnd` (negative).
pub(crate) enum RowIndex {
    Unsigned(u64),
    Negative(i64),
}

impl RowIndex {
    fn into_step(self) -> NavStep {
        match self {
            Self::Unsigned(value) => NavStep::Index(value),
            Self::Negative(value) => NavStep::IndexFromEnd(value),
        }
    }
}

impl<'de> Deserialize<'de> for RowIndex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RowIndexVisitor;
        impl<'de> Visitor<'de> for RowIndexVisitor {
            type Value = RowIndex;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a signed or unsigned navigation index")
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(RowIndex::Unsigned(value))
            }
            fn visit_i64<E: Error>(self, value: i64) -> Result<Self::Value, E> {
                RowIndex::from_signed(value)
            }
            fn visit_i8<E: Error>(self, value: i8) -> Result<Self::Value, E> {
                RowIndex::from_signed(i64::from(value))
            }
            fn visit_i16<E: Error>(self, value: i16) -> Result<Self::Value, E> {
                RowIndex::from_signed(i64::from(value))
            }
            fn visit_i32<E: Error>(self, value: i32) -> Result<Self::Value, E> {
                RowIndex::from_signed(i64::from(value))
            }
            fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                let value = i64::try_from(value)
                    .map_err(|_| E::custom("navigation index must fit a signed 64-bit integer"))?;
                RowIndex::from_signed::<E>(value)
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("navigation index must be an integer"))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom("navigation index must be an integer"))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom("navigation index must be an integer"))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom("navigation index must be an integer"))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("navigation index must be an integer"))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom("navigation index must be an integer"))
            }
        }
        deserializer.deserialize_any(RowIndexVisitor)
    }
}

impl RowIndex {
    fn from_signed<E: Error>(value: i64) -> Result<Self, E> {
        if value < 0 {
            Ok(RowIndex::Negative(value))
        } else {
            Ok(RowIndex::Unsigned(u64::try_from(value).map_err(|_| {
                <E as Error>::custom("navigation index must be an integer")
            })?))
        }
    }
}

fn serialize_tagged<S: Serializer, T: Serialize>(
    serializer: S,
    tag: u64,
    value: &T,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&tag, value)?;
    map.end()
}

/// Query reference root (operation slot) and navigation sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefStep {
    pub op: OpSlot,
    pub steps: Vec<NavStep>,
}

impl Serialize for RefStep {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self
            .steps
            .iter()
            .any(|step| matches!(step, NavStep::IndexFromEnd(_)))
        {
            return Err(serde::ser::Error::custom(
                "query-reference navigation index must be unsigned",
            ));
        }
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.op)?;
        map.serialize_entry(&1u64, &self.steps)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for RefStep {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(RefStepVisitor)
    }
}

struct RefStepVisitor;

impl<'de> Visitor<'de> for RefStepVisitor {
    type Value = RefStep;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric query-reference map with fields 0 and 1")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut id = None;
        let mut steps = None;
        // Unconditional duplicate detection (#2618): the same seen-set the
        // strict-ids struct map wraps every DTO with — a repeated reference
        // field id is refused even when the id itself is skippable inside a
        // reply scope. TSet::default() allocates only on first insert.
        let mut seen = shamir_collections::TSet::default();
        while let Some(Unsigned(field)) = map.next_key()? {
            if !seen.insert(field) {
                return Err(A::Error::custom("duplicate query-reference field"));
            }
            match field {
                0 => id = Some(map.next_value::<StrictSlot>()?.0),
                1 => steps = Some(map.next_value::<StrictRefSteps>()?.0),
                // #2618: inside a success reply (a schema-receipt `default`
                // expression) an unknown reference field is skipped with its
                // whole value; the request decode keeps refusing it.
                _ if crate::wire::codec::strict_ids::tolerant_reply_scope() => {
                    let _: serde::de::IgnoredAny = map.next_value()?;
                }
                _ => return Err(A::Error::custom("unknown query-reference field")),
            }
        }
        let steps = steps.ok_or_else(|| A::Error::missing_field("1"))?;
        if steps
            .iter()
            .any(|step| matches!(step, NavStep::IndexFromEnd(_)))
        {
            return Err(A::Error::custom(
                "query-reference navigation index must be unsigned",
            ));
        }
        Ok(RefStep {
            op: OpSlot(id.ok_or_else(|| A::Error::missing_field("0"))?),
            steps,
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(A::Error::custom("query reference must not be positional"))
    }
}

/// Strict step-sequence decode target for query references: unlike the shared
/// `NavStep` decode (which admits signed `{1: i64}` markers for row-10 value
/// navigation), every reference index must carry an unsigned marker
/// (design §7 `Step = {1: U}`).
#[derive(Debug)]
struct StrictRefSteps(Vec<NavStep>);

impl<'de> Deserialize<'de> for StrictRefSteps {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StepsVisitor;
        impl<'de> Visitor<'de> for StepsVisitor {
            type Value = StrictRefSteps;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence of query-reference navigation steps")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut steps = Vec::new();
                while let Some(StrictRefStep(step)) = seq.next_element::<StrictRefStep>()? {
                    steps.push(step);
                }
                Ok(StrictRefSteps(steps))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_u64<E: Error>(self, _: u64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_u128<E: Error>(self, _: u128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_map<A: MapAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }
        deserializer.deserialize_any(StepsVisitor)
    }
}

struct StrictRefStep(NavStep);

impl<'de> Deserialize<'de> for StrictRefStep {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StepVisitor;
        impl<'de> Visitor<'de> for StepVisitor {
            type Value = StrictRefStep;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric navigation tag or a one-entry unsigned tagged map")
            }
            fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(value))
            }
            fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(value))
            }
            fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(value))
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                match value {
                    2 => Ok(StrictRefStep(NavStep::All)),
                    3 => Ok(StrictRefStep(NavStep::Count)),
                    5 => Ok(StrictRefStep(NavStep::Identity)),
                    _ => Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
                }
            }
            fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map_err(|_| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    .and_then(|value| self.visit_u64(value))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let tag = map
                    .next_key::<Unsigned>()?
                    .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
                    .0;
                let step = match tag {
                    0 => NavStep::Field(map.next_value::<FieldId>()?),
                    1 => NavStep::Index(map.next_value::<Unsigned>()?.0),
                    4 => NavStep::ProjectedColumn(OutputSlot(map.next_value::<Unsigned>()?.0)),
                    6 => NavStep::NestedResult(OpSlot(map.next_value::<Unsigned>()?.0)),
                    _ => {
                        return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER));
                    }
                };
                if map.next_key::<Unsigned>()?.is_some() {
                    return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
                }
                Ok(StrictRefStep(step))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        deserializer.deserialize_any(StepVisitor)
    }
}

struct Unsigned(u64);

impl<'de> Deserialize<'de> for Unsigned {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UVisitor;
        impl<'de> Visitor<'de> for UVisitor {
            type Value = Unsigned;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned numeric identifier")
            }
            fn visit_u8<E: Error>(self, v: u8) -> Result<Self::Value, E> {
                Ok(Unsigned(u64::from(v)))
            }
            fn visit_u16<E: Error>(self, v: u16) -> Result<Self::Value, E> {
                Ok(Unsigned(u64::from(v)))
            }
            fn visit_u32<E: Error>(self, v: u32) -> Result<Self::Value, E> {
                Ok(Unsigned(u64::from(v)))
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(Unsigned(v))
            }
            fn visit_u128<E: Error>(self, v: u128) -> Result<Self::Value, E> {
                u64::try_from(v)
                    .map(Unsigned)
                    .map_err(|_| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        deserializer.deserialize_any(UVisitor)
    }
}

struct StrictSlot(u64);

impl<'de> Deserialize<'de> for StrictSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Unsigned::deserialize(deserializer).map(|value| Self(value.0))
    }
}
