use std::cell::Cell;
use std::fmt;
use std::hash::{Hash, Hasher};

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

    /// Whether a program without a server gave this id to a name, for a request
    /// it writes by name. It means nothing outside of that program.
    pub const fn is_local(self) -> bool {
        self.0 >= LOCAL_FIELD_ID_FLOOR && self.0 < LOCAL_FIELD_ID_END
    }

    /// The codec takes a local id only inside of [`with_local_field_ids`], so
    /// that none gets into a numeric request, whatever carried it there.
    pub(crate) fn on_the_wire(self) -> Result<Self, &'static str> {
        if self.is_local() && !LOCAL_IDS_ALLOWED.get() {
            return Err(LOCAL_ID_REFUSED);
        }
        Ok(self)
    }
}

/// Dictionaries issue ids from 1 upwards and never reach this half.
pub const RESERVED_ABSENT_FIELD_ID_FLOOR: u64 = 1 << 63;

/// The ids of [`FieldId::is_local`]. They are of the half above, in a place no
/// client takes the ids of absent names from: those count down from the end.
pub const LOCAL_FIELD_ID_FLOOR: u64 = RESERVED_ABSENT_FIELD_ID_FLOOR + (1 << 40);
/// The first id after them.
pub const LOCAL_FIELD_ID_END: u64 = LOCAL_FIELD_ID_FLOOR + (1 << 40);

const LOCAL_ID_REFUSED: &str =
    "a field id of a program without a server has no place in a numeric request";

thread_local! {
    /// Whether this thread writes a request by name, see [`with_local_field_ids`].
    static LOCAL_IDS_ALLOWED: Cell<bool> = const { Cell::new(false) };
}

/// Run `codec` with local field ids allowed: for the builder of requests by name,
/// which turns each of them back into its name.
#[doc(hidden)]
pub fn with_local_field_ids<T>(codec: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            LOCAL_IDS_ALLOWED.set(self.0);
        }
    }
    let _restore = Restore(LOCAL_IDS_ALLOWED.replace(true));
    codec()
}

impl Serialize for FieldId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let id = self
            .on_the_wire()
            .map_err(<S::Error as serde::ser::Error>::custom)?;
        serializer.serialize_u64(id.0)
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
        FieldId::new(value)
            .ok_or("field id must be nonzero")
            .and_then(FieldId::on_the_wire)
            .map_err(E::custom)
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

/// Dictionary incarnation from which a typed field path was read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct FieldIdDictionaryOrigin {
    /// Database of the dictionary.
    pub database: String,
    /// Repository of the dictionary.
    pub repo: String,
    /// Server-issued dictionary incarnation.
    pub incarnation: [u8; 16],
}

/// An ordered, nonempty path of repository-published field identifiers.
#[derive(Debug, Clone)]
pub struct IdPath {
    segments: Vec<FieldId>,
    /// Client-side origin metadata for schema rules. It is not encoded and is
    /// ignored by equality and hashing; clones retain it for safe reuse.
    dictionary_origin: Option<Box<FieldIdDictionaryOrigin>>,
}

impl PartialEq for IdPath {
    fn eq(&self, other: &Self) -> bool {
        self.segments == other.segments
    }
}

impl Eq for IdPath {}

impl Hash for IdPath {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.segments.hash(state);
    }
}

impl Serialize for IdPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.segments.serialize(serializer)
    }
}

impl IdPath {
    pub fn new(segments: Vec<FieldId>) -> Option<Self> {
        (!segments.is_empty()).then_some(Self {
            segments,
            dictionary_origin: None,
        })
    }

    pub fn segments(&self) -> &[FieldId] {
        &self.segments
    }

    /// Client-only origin metadata for schema rules. Never serialized.
    #[doc(hidden)]
    pub fn dictionary_origin(&self) -> Option<&FieldIdDictionaryOrigin> {
        self.dictionary_origin.as_deref()
    }

    /// Attach the dictionary that supplied a typed schema rule.
    #[doc(hidden)]
    pub fn set_dictionary_origin(&mut self, origin: FieldIdDictionaryOrigin) {
        self.dictionary_origin = Some(Box::new(origin));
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
