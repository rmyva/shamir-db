use std::fmt;

use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A nonzero field identifier published by the owning repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldId(u64);

impl FieldId {
    pub fn new(value: u64) -> Option<Self> {
        (value != 0).then_some(Self(value))
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// Whether this is an id no dictionary ever issues: a client lowers a name
    /// it may not register to one of these, so that it matches nothing.
    pub const fn is_reserved_absent(self) -> bool {
        self.0 >= RESERVED_ABSENT_FIELD_ID_FLOOR
    }
}

/// Dictionaries issue ids from 1 upwards and never reach this half.
pub const RESERVED_ABSENT_FIELD_ID_FLOOR: u64 = 1 << 63;

impl Serialize for FieldId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for FieldId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FieldIdVisitor)
    }
}

struct FieldIdVisitor;

impl<'de> Visitor<'de> for FieldIdVisitor {
    type Value = FieldId;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a nonzero unsigned field identifier")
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
        FieldId::new(value).ok_or_else(|| E::custom("field id must be nonzero"))
    }

    // Fixed generic identifier errors: no visitor callback may interpolate
    // the observed (attacker-supplied) content into the diagnostic — serde's
    // default `visit_str` would echo the string into `invalid type` text.
    fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("field id must be an unsigned integer"))
    }

    fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("field id must be an unsigned integer"))
    }

    fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("field id must be an unsigned integer"))
    }

    fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("field id must be an unsigned integer"))
    }
}

/// An ordered, nonempty path of repository-published field identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct IdPath(Vec<FieldId>);

impl IdPath {
    pub fn new(segments: Vec<FieldId>) -> Option<Self> {
        (!segments.is_empty()).then_some(Self(segments))
    }

    pub fn segments(&self) -> &[FieldId] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for IdPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PathVisitor;
        impl<'de> Visitor<'de> for PathVisitor {
            type Value = IdPath;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a nonempty array of field identifiers")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut segments = Vec::new();
                while let Some(segment) = seq.next_element::<FieldId>()? {
                    segments.push(segment);
                }
                IdPath::new(segments)
                    .ok_or_else(|| serde::de::Error::custom("field path must not be empty"))
            }

            // Fixed generic identifier errors: no visitor callback may
            // interpolate the observed (attacker-supplied) content into the
            // diagnostic — serde's default string callbacks would echo it.
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field path must be an array of unsigned field identifiers",
                ))
            }

            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field path must be an array of unsigned field identifiers",
                ))
            }

            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field path must be an array of unsigned field identifiers",
                ))
            }

            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field path must be an array of unsigned field identifiers",
                ))
            }
        }
        deserializer.deserialize_any(PathVisitor)
    }
}

/// Request-local operation slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct OpSlot(pub u64);

impl<'de> Deserialize<'de> for OpSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SlotVisitor;
        impl<'de> Visitor<'de> for SlotVisitor {
            type Value = OpSlot;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned operation slot")
            }
            fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(OpSlot(u64::from(value)))
            }
            fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(OpSlot(u64::from(value)))
            }
            fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(OpSlot(u64::from(value)))
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(OpSlot(value))
            }
            fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(OpSlot)
                    .map_err(|_| E::custom("operation slot exceeds unsigned 64-bit range"))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be unsigned"))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be unsigned"))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be unsigned"))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be unsigned"))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be unsigned"))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be an integer"))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be an unsigned integer"))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be an unsigned integer"))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be an unsigned integer"))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be an unsigned integer"))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom("operation slot must be an unsigned integer"))
            }
        }
        deserializer.deserialize_any(SlotVisitor)
    }
}

/// Request-local binding slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct BindingSlot(pub u64);

impl<'de> Deserialize<'de> for BindingSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SlotVisitor;
        impl<'de> Visitor<'de> for SlotVisitor {
            type Value = BindingSlot;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned binding slot")
            }
            fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(BindingSlot(u64::from(value)))
            }
            fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(BindingSlot(u64::from(value)))
            }
            fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(BindingSlot(u64::from(value)))
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(BindingSlot(value))
            }
            fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(BindingSlot)
                    .map_err(|_| E::custom("binding slot exceeds unsigned 64-bit range"))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be unsigned"))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be unsigned"))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be unsigned"))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be unsigned"))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be unsigned"))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be an integer"))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be an unsigned integer"))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom("binding slot must be an unsigned integer"))
            }
        }
        deserializer.deserialize_any(SlotVisitor)
    }
}

/// Request-local output-column slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct OutputSlot(pub u64);

impl<'de> Deserialize<'de> for OutputSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SlotVisitor;
        impl<'de> Visitor<'de> for SlotVisitor {
            type Value = OutputSlot;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned output column slot")
            }
            fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(OutputSlot(u64::from(value)))
            }
            fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(OutputSlot(u64::from(value)))
            }
            fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(OutputSlot(u64::from(value)))
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(OutputSlot(value))
            }
            fn visit_u128<E: Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(OutputSlot)
                    .map_err(|_| E::custom("output column slot exceeds unsigned 64-bit range"))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be unsigned"))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be unsigned"))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be unsigned"))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be unsigned"))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be unsigned"))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be an integer"))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be an unsigned integer"))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be an unsigned integer"))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be an unsigned integer"))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be an unsigned integer"))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(E::custom("output column slot must be an unsigned integer"))
            }
        }
        deserializer.deserialize_any(SlotVisitor)
    }
}

/// Request-local presentation label associated with an output slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSlot(pub String);

/// A field source or a request-local projected column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldTarget {
    Source(IdPath),
    Output(OutputSlot),
    RecordIdentity,
}

impl Serialize for FieldTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            FieldTarget::Source(path) => path.serialize(serializer),
            FieldTarget::Output(slot) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&0u8, slot)?;
                map.end()
            }
            FieldTarget::RecordIdentity => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&1u8, &())?;
                map.end()
            }
        }
    }
}

/// Typed nil payload for `FieldTarget::RecordIdentity`: accepts only a
/// present nil and rejects every other payload (including strings/BIN,
/// whose serde `Unexpected` echo would otherwise leak attacker-controlled
/// content into the error) with a fixed generic shape error.
struct NilOnly;

impl<'de> Deserialize<'de> for NilOnly {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NilOnlyVisitor;

        impl<'de> Visitor<'de> for NilOnlyVisitor {
            type Value = NilOnly;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("nil")
            }

            fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
                Ok(NilOnly)
            }

            fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
                Ok(NilOnly)
            }

            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("record identity payload must be nil"))
            }

            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom("record identity payload must be nil"))
            }

            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("record identity payload must be nil"))
            }

            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom("record identity payload must be nil"))
            }
        }
        deserializer.deserialize_any(NilOnlyVisitor)
    }
}

struct FieldTargetId(u64);

impl<'de> Deserialize<'de> for FieldTargetId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = FieldTargetId;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned field target identifier")
            }

            fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(FieldTargetId(u64::from(value)))
            }
            fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(FieldTargetId(u64::from(value)))
            }
            fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(FieldTargetId(u64::from(value)))
            }
            fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(FieldTargetId(value))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }

            // Fixed generic identifier errors: never echo the observed key
            // content (serde's default string callbacks would interpolate it).
            fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }

            fn visit_string<E: Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }

            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }

            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom("field target identifier must be unsigned"))
            }
        }
        deserializer.deserialize_identifier(IdVisitor)
    }
}

impl<'de> Deserialize<'de> for FieldTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TargetVisitor;
        impl<'de> Visitor<'de> for TargetVisitor {
            type Value = FieldTarget;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a nonempty field path or one-entry numeric field target map")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                IdPath::deserialize(serde::de::value::SeqAccessDeserializer::new(seq))
                    .map(FieldTarget::Source)
            }

            // Fixed generic identifier errors: never echo the observed
            // content (serde's default string callbacks would interpolate it).
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field target must be a field path array or a one-entry numeric map",
                ))
            }

            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field target must be a field path array or a one-entry numeric map",
                ))
            }

            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field target must be a field path array or a one-entry numeric map",
                ))
            }

            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    "field target must be a field path array or a one-entry numeric map",
                ))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let id = map
                    .next_key::<FieldTargetId>()?
                    .ok_or_else(|| {
                        A::Error::custom("field target map must have exactly one entry")
                    })?
                    .0;
                let target = match id {
                    0 => FieldTarget::Output(map.next_value::<OutputSlot>()?),
                    1 => {
                        map.next_value::<NilOnly>()?;
                        FieldTarget::RecordIdentity
                    }
                    _ => return Err(A::Error::custom("unknown field target identifier")),
                };
                if map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(A::Error::custom(
                        "field target map must have exactly one entry",
                    ));
                }
                Ok(target)
            }
        }
        deserializer.deserialize_any(TargetVisitor)
    }
}

/// A request-local repository scope entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeTable {
    pub repo: String,
    pub incarnation: Vec<u8>,
}

/// Compatibility alias for builder-facing named paths, not a wire key.
pub type FieldPath = Vec<String>;
