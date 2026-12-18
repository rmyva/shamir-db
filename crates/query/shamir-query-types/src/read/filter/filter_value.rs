//! FilterValue — value types supported in filters.

use serde::{Deserialize, Serialize};
use shamir_types::types::value::QueryValue;

use super::filter_enum::validate_row10_navigation_step;
use super::{Cond, FilterExpr, FnCall};
use crate::ops::write::operand::DVal;
use crate::read::FieldId;
use crate::read::{BindingSlot, FieldTarget, NavStep, OpSlot, RefStep};

#[path = "../filter_value_decoder.rs"]
mod decoder;

/// Value types supported in filters
#[derive(Debug, Clone, PartialEq)]
pub enum FilterValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Binary(Vec<u8>),
    String(String),
    Array(Vec<FilterValue>),
    /// Reference to another field in the same document
    FieldRef {
        path: FieldTarget,
    },
    /// Reference to another query's result in the same batch
    QueryRef {
        reference: RefStep,
    },
    /// System function call ($fn)
    FnCall {
        call: FnCall,
    },
    /// Expression ($expr)
    Expr {
        expr: FilterExpr,
    },
    /// Conditional ($cond)
    Cond {
        cond: Box<Cond>,
    },
    /// Parameter reference to a request-local binding slot.
    Param {
        slot: BindingSlot,
    },
    /// Literal document key (row 10 reflection): `{13: {0: F}}`.
    LiteralKey {
        key: FieldId,
    },
    /// Value navigation (row 10 reflection): `{14: {0: [step, ...]}}`.
    /// An empty step list is the identity navigation.
    Navigation {
        steps: Vec<NavStep>,
    },
    /// Admitted literal document argument (row 10): `{15: {0: DVal}}`,
    /// never an executable map. Boxed to break the `DVal::Executable`
    /// recursion cycle.
    LiteralDocument {
        value: Box<DVal>,
    },
    /// Reactive builtin event field (wire tag 16): `16: {0: U}` where the
    /// unsigned member `U` in `0..=3` selects the built-in event member.
    /// A distinct variant from [`FilterValue::Param`]: it is never a user
    /// binding slot.
    Reactive {
        field: ReactiveEventField,
    },
}

/// Built-in event member selector for [`FilterValue::Reactive`].
///
/// Wire indices: `0` = table, `1` = op, `2` = key, `3` = commit_version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReactiveEventField {
    /// Event member index 0.
    Table,
    /// Event member index 1.
    Op,
    /// Event member index 2.
    Key,
    /// Event member index 3.
    CommitVersion,
}

impl ReactiveEventField {
    /// Wire member index for this field.
    pub fn index(self) -> u64 {
        match self {
            ReactiveEventField::Table => 0,
            ReactiveEventField::Op => 1,
            ReactiveEventField::Key => 2,
            ReactiveEventField::CommitVersion => 3,
        }
    }

    /// Strict, range-checked conversion from a wire member index.
    pub fn from_index(value: u64) -> Option<Self> {
        match value {
            0 => Some(ReactiveEventField::Table),
            1 => Some(ReactiveEventField::Op),
            2 => Some(ReactiveEventField::Key),
            3 => Some(ReactiveEventField::CommitVersion),
            _ => None,
        }
    }
}

fn is_wire_mode() -> bool {
    crate::wire::codec::is_wire_mode()
}

impl Serialize for FilterValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            if let FilterValue::FnCall { call } = self {
                call.validate_arguments()
                    .map_err(serde::ser::Error::custom)?;
            }
            if matches!(
                self,
                FilterValue::FieldRef { .. }
                    | FilterValue::LiteralKey { .. }
                    | FilterValue::Navigation { .. }
                    | FilterValue::LiteralDocument { .. }
                    | FilterValue::Reactive { .. }
            ) {
                return Err(serde::ser::Error::custom(
                    "numeric filter value requires numeric wire encoding",
                ));
            }
            return named::serialize(self, serializer);
        }
        if let FilterValue::FnCall { call } = self {
            call.validate_arguments()
                .map_err(serde::ser::Error::custom)?;
        }
        wire::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for FilterValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            let value = decoder::deserialize_named(deserializer)?;
            if let FilterValue::FnCall { call } = &value {
                call.validate_arguments()
                    .map_err(serde::de::Error::custom)?;
            }
            return Ok(value);
        }
        let value = decoder::deserialize_wire(deserializer)?;
        if let FilterValue::FnCall { call } = &value {
            call.validate_arguments()
                .map_err(serde::de::Error::custom)?;
        }
        Ok(value)
    }
}

mod named {
    use serde::Serialize;

    use super::{Cond, FilterExpr, FilterValue, FnCall};

    #[derive(Serialize)]
    #[serde(untagged)]
    enum NamedFilterValue<'a> {
        Null,
        Bool(&'a bool),
        Int(&'a i64),
        Float(&'a f64),
        Binary(&'a serde_bytes::Bytes),
        String(&'a String),
        Array(&'a Vec<FilterValue>),
        FnCall {
            #[serde(rename = "$fn")]
            call: &'a FnCall,
        },
        Expr {
            #[serde(rename = "$expr")]
            expr: &'a FilterExpr,
        },
        Cond {
            #[serde(rename = "$cond")]
            cond: &'a Cond,
        },
    }

    pub(super) fn serialize<S: serde::Serializer>(
        value: &FilterValue,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let value = match value {
            FilterValue::Null => NamedFilterValue::Null,
            FilterValue::Bool(value) => NamedFilterValue::Bool(value),
            FilterValue::Int(value) => NamedFilterValue::Int(value),
            FilterValue::Float(value) => NamedFilterValue::Float(value),
            FilterValue::Binary(value) => NamedFilterValue::Binary(serde_bytes::Bytes::new(value)),
            FilterValue::String(value) => NamedFilterValue::String(value),
            FilterValue::Array(value) => NamedFilterValue::Array(value),
            FilterValue::FieldRef { .. } => unreachable!(),
            FilterValue::QueryRef { .. } => {
                return Err(serde::ser::Error::custom(
                    "query references require numeric batch slots",
                ));
            }
            FilterValue::FnCall { call } => NamedFilterValue::FnCall { call },
            FilterValue::Expr { expr } => NamedFilterValue::Expr { expr },
            FilterValue::Cond { cond } => NamedFilterValue::Cond { cond },
            FilterValue::Param { .. } => {
                return Err(serde::ser::Error::custom(
                    "parameter references require numeric binding slots",
                ));
            }
            FilterValue::LiteralKey { .. } | FilterValue::LiteralDocument { .. } => {
                return Err(serde::ser::Error::custom(
                    "numeric filter value requires numeric wire encoding",
                ));
            }
            FilterValue::Navigation { .. } => {
                return Err(serde::ser::Error::custom(
                    "navigation requires numeric wire encoding",
                ));
            }
            FilterValue::Reactive { .. } => {
                return Err(serde::ser::Error::custom(
                    "reactive event fields require numeric wire encoding",
                ));
            }
        };
        value.serialize(serializer)
    }
}

mod wire {
    use serde::ser::SerializeMap;
    use serde::{Serialize, Serializer};

    use super::super::filter_enum::Row10NavSteps;
    use super::FilterValue;
    use super::{validate_literal_document, validate_row10_navigation_step};
    use crate::read::BindingSlot;

    #[derive(Serialize)]
    struct SingleField<'a, T> {
        value: &'a T,
    }

    #[derive(Serialize)]
    struct BindingPayload {
        slot: BindingSlot,
    }

    fn serialize_payload<S: Serializer, T: Serialize + ?Sized>(
        serializer: S,
        id: u64,
        payload: &T,
    ) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&id, payload)?;
        map.end()
    }

    pub(super) fn serialize<S: Serializer>(
        value: &FilterValue,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            FilterValue::Null => serializer.serialize_u64(0),
            FilterValue::Bool(value) => serialize_payload(serializer, 1, value),
            FilterValue::Int(value) => serialize_payload(serializer, 2, value),
            FilterValue::Float(value) => serialize_payload(serializer, 3, value),
            FilterValue::Binary(value) => {
                serialize_payload(serializer, 4, &serde_bytes::Bytes::new(value))
            }
            FilterValue::String(value) => serialize_payload(serializer, 5, value),
            FilterValue::Array(value) => serialize_payload(serializer, 6, value),
            FilterValue::FieldRef { path } => {
                serialize_payload(serializer, 7, &SingleField { value: path })
            }
            FilterValue::QueryRef { reference } => serialize_payload(serializer, 8, reference),
            FilterValue::FnCall { call } => {
                serialize_payload(serializer, 9, &SingleField { value: call })
            }
            FilterValue::Expr { expr } => {
                serialize_payload(serializer, 10, &SingleField { value: expr })
            }
            FilterValue::Cond { cond } => {
                serialize_payload(serializer, 11, &SingleField { value: cond })
            }
            FilterValue::Param { slot } => {
                serialize_payload(serializer, 12, &BindingPayload { slot: *slot })
            }
            FilterValue::LiteralKey { key } => {
                serialize_payload(serializer, 13, &SingleField { value: key })
            }
            FilterValue::Navigation { steps } => {
                for step in steps {
                    validate_row10_navigation_step(step).map_err(serde::ser::Error::custom)?;
                }
                serialize_payload(
                    serializer,
                    14,
                    &SingleField {
                        value: &Row10NavSteps(steps),
                    },
                )
            }
            FilterValue::LiteralDocument { value } => {
                validate_literal_document(value).map_err(serde::ser::Error::custom)?;
                serialize_payload(serializer, 15, &SingleField { value })
            }
            FilterValue::Reactive { field } => serialize_payload(
                serializer,
                16,
                &SingleField {
                    value: &field.index(),
                },
            ),
        }
    }
}

/// A literal document never contains executable or reflective values.
pub(super) fn validate_literal_document(value: &DVal) -> Result<(), &'static str> {
    match value {
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => {
            Err("literal document cannot contain executable or reflective values")
        }
        DVal::Array(values) => {
            for value in values {
                validate_literal_document(value)?;
            }
            Ok(())
        }
        DVal::Map(values) => {
            for value in values.values() {
                validate_literal_document(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl FilterValue {
    /// Convert a query value, rejecting values that cannot be decoded as a filter.
    pub fn try_from_query_value(value: QueryValue) -> Result<Self, FilterValueConversionError> {
        Self::try_from_query_value_ref(&value)
    }

    /// Decode a borrowed query value using the filter wire decoder.
    pub fn try_from_query_value_ref(
        value: &QueryValue,
    ) -> Result<Self, FilterValueConversionError> {
        if let Some(literal) = query_value_to_filter_value(value) {
            return Ok(literal);
        }
        // Marker maps (`$fn`/`$ref`/...) are always named-shape data, even when
        // this runs inside a wire-mode encode/decode (write-slot operand
        // conversion): the wire decoder would reject the named markers AND
        // the nested marker payloads (FnCall/FilterExpr/Cond) would decode
        // through their wire (numeric) forms. Force the named mode for the
        // whole conversion; the caller's own serialization is unaffected.
        crate::wire::codec::with_named_mode(|| {
            decoder::deserialize_named(buffered_value::BufferedValue(value))
        })
        .map_err(|error| FilterValueConversionError::Decode(error.to_string()))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, FilterValue::Null)
    }

    pub fn field_ref(path: FieldTarget) -> Self {
        FilterValue::FieldRef { path }
    }

    /// Create a query reference (references another query's result in a batch)
    pub fn query_ref(op: OpSlot) -> Self {
        FilterValue::QueryRef {
            reference: RefStep {
                op,
                steps: Vec::new(),
            },
        }
    }

    pub fn query_ref_with_path(op: OpSlot, steps: Vec<NavStep>) -> Self {
        FilterValue::QueryRef {
            reference: RefStep { op, steps },
        }
    }
}

impl From<i8> for FilterValue {
    fn from(v: i8) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<i16> for FilterValue {
    fn from(v: i16) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<i32> for FilterValue {
    fn from(v: i32) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<i64> for FilterValue {
    fn from(v: i64) -> Self {
        FilterValue::Int(v)
    }
}

impl From<u8> for FilterValue {
    fn from(v: u8) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<u16> for FilterValue {
    fn from(v: u16) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<u32> for FilterValue {
    fn from(v: u32) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<f32> for FilterValue {
    fn from(v: f32) -> Self {
        FilterValue::Float(f64::from(v))
    }
}

impl From<f64> for FilterValue {
    fn from(v: f64) -> Self {
        FilterValue::Float(v)
    }
}

impl From<bool> for FilterValue {
    fn from(v: bool) -> Self {
        FilterValue::Bool(v)
    }
}

impl From<String> for FilterValue {
    fn from(v: String) -> Self {
        FilterValue::String(v)
    }
}

impl From<&str> for FilterValue {
    fn from(v: &str) -> Self {
        FilterValue::String(v.to_string())
    }
}

impl<T: Into<FilterValue>> From<Vec<T>> for FilterValue {
    fn from(v: Vec<T>) -> Self {
        FilterValue::Array(v.into_iter().map(|x| x.into()).collect())
    }
}

/// Failure to decode a query value as a filter value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterValueConversionError {
    /// The encoded query value is not a supported filter value.
    Decode(String),
}

impl std::fmt::Display for FilterValueConversionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(message) => write!(f, "filter value decoding failed: {message}"),
        }
    }
}

impl std::error::Error for FilterValueConversionError {}

impl From<QueryValue> for FilterValue {
    /// Legacy lossy compatibility adapter: invalid values panic in debug builds
    /// and become `Null` in release builds. Prefer `try_from_query_value`.
    fn from(qv: QueryValue) -> Self {
        // Tier 1: direct literal conversion (no allocation for common case).
        if let Some(fv) = query_value_to_filter_value(&qv) {
            return fv;
        }
        // Tier 2: msgpack round-trip for Map (expression defaults) and exotic
        // types (Dec/Big/Set) that have no direct FilterValue equivalent.
        if let Some(fv) = rmp_serde::to_vec_named(&qv)
            .ok()
            .and_then(|bytes| rmp_serde::from_slice(&bytes).ok())
        {
            return fv;
        }
        // Tier 3: genuine decode failure — developer error at build time.
        // debug_assert! makes this visible in test runs without panicking in prod.
        debug_assert!(
            false,
            "FilterValue::from(QueryValue): both direct and msgpack conversion failed \
             for {:?} — defaulting to Null",
            qv
        );
        FilterValue::Null
    }
}

/// Convert a literal [`QueryValue`] to its [`FilterValue`] equivalent.
///
/// Handles the scalar literals and `List` (recursively). Variants with no
/// `FilterValue` counterpart (`Map`, `Set`, `Dec`, `Big`) return `None`
/// — callers that need expression-default support should fall back to the
/// msgpack round-trip for those cases.
///
/// This is the mirror of [`filter_value_to_query_value`]: for every literal
/// variant the round-trip is lossless.
///
/// Note: `QueryValue::F64` maps to `FilterValue::Float` (the f64 wrapper).
pub fn query_value_to_filter_value(qv: &QueryValue) -> Option<FilterValue> {
    match qv {
        QueryValue::Null => Some(FilterValue::Null),
        QueryValue::Bool(b) => Some(FilterValue::Bool(*b)),
        QueryValue::Int(i) => Some(FilterValue::Int(*i)),
        QueryValue::F64(f) => Some(FilterValue::Float(*f)),
        QueryValue::Str(s) => Some(FilterValue::String(s.clone())),
        QueryValue::Bin(b) => Some(FilterValue::Binary(b.clone())),
        QueryValue::List(items) => {
            let fv_items: Option<Vec<FilterValue>> =
                items.iter().map(query_value_to_filter_value).collect();
            fv_items.map(FilterValue::Array)
        }
        // Map, Set, Dec, Big — no direct FilterValue equivalent.
        // Callers should use the msgpack round-trip for Map (expression defaults).
        _ => None,
    }
}

/// Convert a literal [`FilterValue`] to its [`QueryValue`] equivalent.
///
/// Handles the scalar literals and `Array` (recursively). Expression
/// variants (`FieldRef`, `QueryRef`, `FnCall`, `Expr`, `Cond`, `Param`)
/// return `None` — callers should use the msgpack round-trip for those.
///
/// This is a copy of the `pub(crate)` function in `shamir-engine`'s
/// `schema_validator` module, lifted here so that `shamir-db` (which
/// depends on `shamir-query-types` but not on engine internals) can use it
/// directly on the write path without a cross-crate private-visibility reach.
pub fn filter_value_to_query_value(fv: &FilterValue) -> Option<QueryValue> {
    match fv {
        FilterValue::Null => Some(QueryValue::Null),
        FilterValue::Bool(b) => Some(QueryValue::Bool(*b)),
        FilterValue::Int(i) => Some(QueryValue::Int(*i)),
        FilterValue::Float(f) => Some(QueryValue::F64(*f)),
        FilterValue::String(s) => Some(QueryValue::Str(s.clone())),
        FilterValue::Binary(b) => Some(QueryValue::Bin(b.clone())),
        FilterValue::Array(items) => {
            let qv_items: Option<Vec<QueryValue>> =
                items.iter().map(filter_value_to_query_value).collect();
            qv_items.map(QueryValue::List)
        }
        // Expression variants — not literals.
        _ => None,
    }
}

mod buffered_value {

    use serde::de::value::{Error, MapAccessDeserializer, MapDeserializer, SeqDeserializer};
    use serde::de::{Deserializer, IntoDeserializer, Visitor};
    use shamir_types::types::value::QueryValue;

    pub(super) struct BufferedValue<'a>(pub(super) &'a QueryValue);

    impl<'de> IntoDeserializer<'de, Error> for BufferedValue<'de> {
        type Deserializer = Self;
        fn into_deserializer(self) -> Self {
            self
        }
    }

    impl<'de> Deserializer<'de> for BufferedValue<'de> {
        type Error = Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0 {
                QueryValue::Null => visitor.visit_unit(),
                QueryValue::Bool(v) => visitor.visit_bool(*v),
                QueryValue::Int(v) => visitor.visit_i64(*v),
                QueryValue::F64(v) => visitor.visit_f64(*v),
                QueryValue::Dec(v) => visitor.visit_string(v.to_string()),
                QueryValue::Big(v) => visitor.visit_string(v.to_string()),
                QueryValue::Str(v) => visitor.visit_borrowed_str(v),
                QueryValue::Bin(v) => visitor.visit_borrowed_bytes(v),
                QueryValue::List(v) => {
                    let mut seq = SeqDeserializer::<_, Error>::new(v.iter().map(BufferedValue));
                    let result = visitor.visit_seq(&mut seq)?;
                    seq.end()?;
                    Ok(result)
                }
                QueryValue::Set(v) => {
                    let mut seq = SeqDeserializer::<_, Error>::new(v.iter().map(BufferedValue));
                    let result = visitor.visit_seq(&mut seq)?;
                    seq.end()?;
                    Ok(result)
                }
                QueryValue::Map(v) => {
                    let mut map = MapDeserializer::<_, Error>::new(
                        v.iter().map(|(k, v)| (k.as_str(), BufferedValue(v))),
                    );
                    let result = visitor.visit_map(&mut map)?;
                    map.end()?;
                    Ok(result)
                }
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0 {
                QueryValue::Null => visitor.visit_none(),
                _ => visitor.visit_some(self),
            }
        }
        fn deserialize_newtype_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            visitor: V,
        ) -> Result<V::Value, Error> {
            visitor.visit_newtype_struct(self)
        }
        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _: &'static str,
            _: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Error> {
            match self.0 {
                QueryValue::Str(value) => visitor.visit_enum(value.as_str().into_deserializer()),
                QueryValue::Int(value) => visitor.visit_enum(
                    u32::try_from(*value)
                        .map_err(serde::de::Error::custom)?
                        .into_deserializer(),
                ),
                QueryValue::Map(value) if value.len() == 1 => visitor.visit_enum(
                    MapAccessDeserializer::new(MapDeserializer::<_, Error>::new(
                        value.iter().map(|(k, v)| (k.as_str(), BufferedValue(v))),
                    )),
                ),
                _ => Err(serde::de::Error::custom(
                    "expected enum identifier or single-entry map",
                )),
            }
        }
        fn is_human_readable(&self) -> bool {
            false
        }
        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier ignored_any
        }
    }
}
