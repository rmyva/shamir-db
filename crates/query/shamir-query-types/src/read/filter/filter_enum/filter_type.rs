//! The `Filter` tree (WHERE/HAVING/UPDATE/DELETE), its depth cap, and its
//! numeric-only wire serde.

use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use super::numeric_serde::next_numeric_value;
use super::value_compare_op::ValueCompareOp;
use crate::read::filter::FilterValue;
use crate::read::FieldTarget;
use crate::wire::codec::entry::{context_member, context_member_error};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};

/// Maximum nesting depth for filter trees. Deeply-nested `$cond`/`not`/`and`/`or`
/// beyond this cap will be rejected to prevent stack overflow post-handshake.
pub const MAX_FILTER_DEPTH: usize = 64;

/// A complete filter expression (WHERE/HAVING)
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    // Comparison operators
    Eq {
        field: FieldTarget,
        value: FilterValue,
    },
    Ne {
        field: FieldTarget,
        value: FilterValue,
    },
    Gt {
        field: FieldTarget,
        value: FilterValue,
    },
    Gte {
        field: FieldTarget,
        value: FilterValue,
    },
    Lt {
        field: FieldTarget,
        value: FilterValue,
    },
    Lte {
        field: FieldTarget,
        value: FilterValue,
    },

    // Pattern matching
    Like {
        field: FieldTarget,
        pattern: String,
    },
    ILike {
        field: FieldTarget,
        pattern: String,
    },
    Regex {
        field: FieldTarget,
        pattern: String,
    },

    // Null checks
    IsNull {
        field: FieldTarget,
    },
    IsNotNull {
        field: FieldTarget,
    },

    // Array/containment operators
    In {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    NotIn {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    Contains {
        field: FieldTarget,
        value: FilterValue,
    },
    ContainsAny {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    ContainsAll {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },

    // Range
    Between {
        field: FieldTarget,
        from: FilterValue,
        to: FilterValue,
    },

    // Existence
    Exists {
        field: FieldTarget,
    },
    NotExists {
        field: FieldTarget,
    },

    // Logical operators
    And {
        filters: Vec<Filter>,
    },
    Or {
        filters: Vec<Filter>,
    },
    Not {
        filter: Box<Filter>,
    },

    // Shortcut: field equals value
    FieldEq {
        field: FieldTarget,
        value: FilterValue,
    },

    /// Value-vs-value comparison — no record/field involved. Both `left`
    /// and `right` are independently resolved (via `$query`/`$fn`/`$param`/
    /// literal, exactly like `FilterValue::Expr`) at MATCH time, then
    /// compared. This is the ONLY comparison shape meaningful inside a
    /// `when` guard (see `QueryEntry.when`), which has no per-row record
    /// to resolve a `FieldTarget` against — unlike `Eq`/`Ne`/`Gt`/`Gte`/`Lt`/
    /// `Lte`/`FieldEq` above, which stay strictly record-field-based and
    /// are used for real per-row WHERE-clause filtering.
    ValueCompare {
        left: FilterValue,
        /// Named `cmp` (not `op`) because the enclosing `Filter` enum uses
        /// `#[serde(tag = "op")]` for its own variant discriminant — a
        /// field literally named `op` would collide with that internal tag.
        cmp: ValueCompareOp,
        right: FilterValue,
    },

    // ── Index-accelerated operators (Phase 0 — FTS / Functional / Vector) ──
    /// Full-text search on a text field.
    /// mode: "and" (all tokens must match) or "or" (any token matches).
    Fts {
        field: FieldTarget,
        query: String,
        mode: String,
        /// Optional ranked-result cap for FTS lookups.
        limit: Option<u32>,
    },

    /// Vector similarity search (top-k nearest neighbors).
    ///
    /// V1.1 additive fields (both optional, omitted on the wire when `None`):
    /// * `ef_search` — per-query HNSW exploration width. `None` = adapter
    ///   build-time default. Clamped server-side to `MAX_EF_SEARCH`.
    /// * `oversample` — P3 / V3.1 (leaf 3.1): candidate-widening multiplier
    ///   for filtered ANN. Consumed at the ENGINE level: the engine requests
    ///   `k′ = k × oversample` candidates, applies the residual predicate,
    ///   and retries with a doubled `k′` (up to `MAX_TOPK`) when fewer than
    ///   `k` survive. Default (when `None`) is 2×. Clamped to ≥1×.
    VectorSimilarity {
        field: FieldTarget,
        query: Vec<f32>,
        k: u32,
        ef_search: Option<u32>,
        oversample: Option<f32>,
    },

    /// Comparison on a computed expression (for functional indexes).
    /// expr_op: "lower" | "upper" | "trim" | "length" | "substring" | "mod"
    /// cmp: "eq" | "lt" | "gt" | "lte" | "gte"
    Computed {
        expr_op: String,
        field: FieldTarget,
        expr_args: Option<Vec<FilterValue>>,
        cmp: String,
        value: FilterValue,
    },
}

fn default_fts_mode() -> String {
    "and".to_string()
}

// ── Numeric-only wire serde (parity with the former WireCodec generate) ────

macro_rules! filter_payloads {
    ($($ref_name:ident / $payload_name:ident {
        $( $(#[$fattr:meta])* $field:ident : $fty:ty ),* $(,)?
    }),* $(,)?) => {
        $(
            struct $ref_name<'a> {
                $( $(#[$fattr])* $field: &'a $fty, )*
            }
            impl Serialize for $ref_name<'_> {
                fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    let len = [$(stringify!($field)),*].len();
                    let mut map = serializer.serialize_map(Some(len))?;
                    let mut index = 0u64;
                    $(
                        map.serialize_entry(&index, self.$field)?;
                        index += 1;
                    )*
                    if usize::try_from(index).ok() != Some(len) {
                        return Err(serde::ser::Error::custom(
                            "filter payload map length mismatch",
                        ));
                    }
                    map.end()
                }
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct $payload_name {
                $( $(#[$fattr])* $field: $fty, )*
            }
        )*
    };
}

filter_payloads!(
    __WireCodecFilterEqRef / __WireCodecFilterEqPayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterNeRef / __WireCodecFilterNePayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterGtRef / __WireCodecFilterGtPayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterGteRef / __WireCodecFilterGtePayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterLtRef / __WireCodecFilterLtPayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterLteRef / __WireCodecFilterLtePayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterLikeRef / __WireCodecFilterLikePayload {
        field: FieldTarget,
        pattern: String,
    },
    __WireCodecFilterILikeRef / __WireCodecFilterILikePayload {
        field: FieldTarget,
        pattern: String,
    },
    __WireCodecFilterRegexRef / __WireCodecFilterRegexPayload {
        field: FieldTarget,
        pattern: String,
    },
    __WireCodecFilterIsNullRef / __WireCodecFilterIsNullPayload {
        field: FieldTarget,
    },
    __WireCodecFilterIsNotNullRef / __WireCodecFilterIsNotNullPayload {
        field: FieldTarget,
    },
    __WireCodecFilterInRef / __WireCodecFilterInPayload {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    __WireCodecFilterNotInRef / __WireCodecFilterNotInPayload {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    __WireCodecFilterContainsRef / __WireCodecFilterContainsPayload {
        field: FieldTarget,
        value: FilterValue,
    },
    __WireCodecFilterContainsAnyRef / __WireCodecFilterContainsAnyPayload {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    __WireCodecFilterContainsAllRef / __WireCodecFilterContainsAllPayload {
        field: FieldTarget,
        values: Vec<FilterValue>,
    },
    __WireCodecFilterBetweenRef / __WireCodecFilterBetweenPayload {
        field: FieldTarget,
        from: FilterValue,
        to: FilterValue,
    },
    __WireCodecFilterExistsRef / __WireCodecFilterExistsPayload {
        field: FieldTarget,
    },
    __WireCodecFilterNotExistsRef / __WireCodecFilterNotExistsPayload {
        field: FieldTarget,
    },
    __WireCodecFilterAndRef / __WireCodecFilterAndPayload {
        filters: Vec<Filter>,
    },
    __WireCodecFilterOrRef / __WireCodecFilterOrPayload {
        filters: Vec<Filter>,
    },
    __WireCodecFilterNotRef / __WireCodecFilterNotPayload {
        filter: Box<Filter>,
    },
    __WireCodecFilterFieldEqRef / __WireCodecFilterFieldEqPayload {
        field: FieldTarget,
        value: FilterValue,
    },
);

struct __WireCodecFilterValueCompareRef<'a> {
    left: &'a FilterValue,
    cmp: &'a ValueCompareOp,
    right: &'a FilterValue,
}

impl Serialize for __WireCodecFilterValueCompareRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(&0u64, self.left)?;
        map.serialize_entry(&1u64, &ValueCompareOpWire(self.cmp))?;
        map.serialize_entry(&2u64, self.right)?;
        map.end()
    }
}

struct ValueCompareOpWire<'a>(&'a ValueCompareOp);

impl Serialize for ValueCompareOpWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let index: u32 = match self.0 {
            ValueCompareOp::Eq => 0,
            ValueCompareOp::Ne => 1,
            ValueCompareOp::Gt => 2,
            ValueCompareOp::Gte => 3,
            ValueCompareOp::Lt => 4,
            ValueCompareOp::Lte => 5,
        };
        serializer.serialize_u32(index)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct __WireCodecFilterValueComparePayload {
    left: FilterValue,
    cmp: ValueCompareOp,
    right: FilterValue,
}

// Deserialize-only attrs (`default`) stay on the owned payloads; the Ref
// mirrors hand-write the declaration-order numeric map instead.
struct __WireCodecFilterFtsRef<'a> {
    field: &'a FieldTarget,
    query: &'a String,
    mode: &'a String,
    limit: &'a Option<u32>,
}
impl Serialize for __WireCodecFilterFtsRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 3 + usize::from(self.limit.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, self.field)?;
        map.serialize_entry(&1u64, self.query)?;
        map.serialize_entry(&2u64, self.mode)?;
        if let Some(v) = self.limit {
            map.serialize_entry(&3u64, v)?;
        }
        map.end()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct __WireCodecFilterFtsPayload {
    field: FieldTarget,
    query: String,
    #[serde(default = "default_fts_mode")]
    mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
}

struct __WireCodecFilterVectorSimilarityRef<'a> {
    field: &'a FieldTarget,
    query: &'a Vec<f32>,
    k: &'a u32,
    ef_search: &'a Option<u32>,
    oversample: &'a Option<f32>,
}
impl Serialize for __WireCodecFilterVectorSimilarityRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len =
            3 + usize::from(self.ef_search.is_some()) + usize::from(self.oversample.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, self.field)?;
        map.serialize_entry(&1u64, self.query)?;
        map.serialize_entry(&2u64, self.k)?;
        if let Some(v) = self.ef_search {
            map.serialize_entry(&3u64, v)?;
        }
        if let Some(v) = self.oversample {
            map.serialize_entry(&4u64, v)?;
        }
        map.end()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct __WireCodecFilterVectorSimilarityPayload {
    field: FieldTarget,
    query: Vec<f32>,
    k: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ef_search: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oversample: Option<f32>,
}

struct __WireCodecFilterComputedRef<'a> {
    expr_op: &'a String,
    field: &'a FieldTarget,
    expr_args: &'a Option<Vec<FilterValue>>,
    cmp: &'a String,
    value: &'a FilterValue,
}
impl Serialize for __WireCodecFilterComputedRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 4 + usize::from(self.expr_args.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, self.expr_op)?;
        map.serialize_entry(&1u64, self.field)?;
        if let Some(v) = self.expr_args {
            map.serialize_entry(&2u64, v)?;
        }
        map.serialize_entry(&3u64, self.cmp)?;
        map.serialize_entry(&4u64, self.value)?;
        map.end()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct __WireCodecFilterComputedPayload {
    expr_op: String,
    field: FieldTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expr_args: Option<Vec<FilterValue>>,
    cmp: String,
    value: FilterValue,
}

const FILTER_VARIANTS: [&str; 27] = [
    "Eq",
    "Ne",
    "Gt",
    "Gte",
    "Lt",
    "Lte",
    "Like",
    "ILike",
    "Regex",
    "IsNull",
    "IsNotNull",
    "In",
    "NotIn",
    "Contains",
    "ContainsAny",
    "ContainsAll",
    "Between",
    "Exists",
    "NotExists",
    "And",
    "Or",
    "Not",
    "FieldEq",
    "ValueCompare",
    "Fts",
    "VectorSimilarity",
    "Computed",
];

fn write_variant<S: Serializer>(
    serializer: S,
    id: u64,
    payload: &impl Serialize,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&id, payload)?;
    map.end()
}

impl Serialize for Filter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Eq { field, value } => {
                write_variant(serializer, 0, &__WireCodecFilterEqRef { field, value })
            }
            Self::Ne { field, value } => {
                write_variant(serializer, 1, &__WireCodecFilterNeRef { field, value })
            }
            Self::Gt { field, value } => {
                write_variant(serializer, 2, &__WireCodecFilterGtRef { field, value })
            }
            Self::Gte { field, value } => {
                write_variant(serializer, 3, &__WireCodecFilterGteRef { field, value })
            }
            Self::Lt { field, value } => {
                write_variant(serializer, 4, &__WireCodecFilterLtRef { field, value })
            }
            Self::Lte { field, value } => {
                write_variant(serializer, 5, &__WireCodecFilterLteRef { field, value })
            }
            Self::Like { field, pattern } => {
                write_variant(serializer, 6, &__WireCodecFilterLikeRef { field, pattern })
            }
            Self::ILike { field, pattern } => {
                write_variant(serializer, 7, &__WireCodecFilterILikeRef { field, pattern })
            }
            Self::Regex { field, pattern } => {
                write_variant(serializer, 8, &__WireCodecFilterRegexRef { field, pattern })
            }
            Self::IsNull { field } => {
                write_variant(serializer, 9, &__WireCodecFilterIsNullRef { field })
            }
            Self::IsNotNull { field } => {
                write_variant(serializer, 10, &__WireCodecFilterIsNotNullRef { field })
            }
            Self::In { field, values } => {
                write_variant(serializer, 11, &__WireCodecFilterInRef { field, values })
            }
            Self::NotIn { field, values } => {
                write_variant(serializer, 12, &__WireCodecFilterNotInRef { field, values })
            }
            Self::Contains { field, value } => write_variant(
                serializer,
                13,
                &__WireCodecFilterContainsRef { field, value },
            ),
            Self::ContainsAny { field, values } => write_variant(
                serializer,
                14,
                &__WireCodecFilterContainsAnyRef { field, values },
            ),
            Self::ContainsAll { field, values } => write_variant(
                serializer,
                15,
                &__WireCodecFilterContainsAllRef { field, values },
            ),
            Self::Between { field, from, to } => write_variant(
                serializer,
                16,
                &__WireCodecFilterBetweenRef { field, from, to },
            ),
            Self::Exists { field } => {
                write_variant(serializer, 17, &__WireCodecFilterExistsRef { field })
            }
            Self::NotExists { field } => {
                write_variant(serializer, 18, &__WireCodecFilterNotExistsRef { field })
            }
            Self::And { filters } => {
                write_variant(serializer, 19, &__WireCodecFilterAndRef { filters })
            }
            Self::Or { filters } => {
                write_variant(serializer, 20, &__WireCodecFilterOrRef { filters })
            }
            Self::Not { filter } => {
                write_variant(serializer, 21, &__WireCodecFilterNotRef { filter })
            }
            Self::FieldEq { field, value } => write_variant(
                serializer,
                22,
                &__WireCodecFilterFieldEqRef { field, value },
            ),
            Self::ValueCompare { left, cmp, right } => write_variant(
                serializer,
                23,
                &__WireCodecFilterValueCompareRef { left, cmp, right },
            ),
            Self::Fts {
                field,
                query,
                mode,
                limit,
            } => write_variant(
                serializer,
                24,
                &__WireCodecFilterFtsRef {
                    field,
                    query,
                    mode,
                    limit,
                },
            ),
            Self::VectorSimilarity {
                field,
                query,
                k,
                ef_search,
                oversample,
            } => write_variant(
                serializer,
                25,
                &__WireCodecFilterVectorSimilarityRef {
                    field,
                    query,
                    k,
                    ef_search,
                    oversample,
                },
            ),
            Self::Computed {
                expr_op,
                field,
                expr_args,
                cmp,
                value,
            } => write_variant(
                serializer,
                26,
                &__WireCodecFilterComputedRef {
                    expr_op,
                    field,
                    expr_args,
                    cmp,
                    value,
                },
            ),
        }
    }
}

struct Id(u64);

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = Id;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum identifier")
            }
            fn visit_u8<E: Error>(self, id: u8) -> Result<Id, E> {
                Ok(Id(u64::from(id)))
            }
            fn visit_u16<E: Error>(self, id: u16) -> Result<Id, E> {
                Ok(Id(u64::from(id)))
            }
            fn visit_u32<E: Error>(self, id: u32) -> Result<Id, E> {
                Ok(Id(u64::from(id)))
            }
            fn visit_u64<E: Error>(self, id: u64) -> Result<Id, E> {
                Ok(Id(id))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        d.deserialize_identifier(IdVisitor)
    }
}

impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Filter;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }
            fn visit_u8<E: Error>(self, id: u8) -> Result<Filter, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u16<E: Error>(self, id: u16) -> Result<Filter, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u32<E: Error>(self, id: u32) -> Result<Filter, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u64<E: Error>(self, id: u64) -> Result<Filter, E> {
                match usize::try_from(id)
                    .ok()
                    .and_then(|index| FILTER_VARIANTS.get(index).copied())
                {
                    Some(name) => Err(context_member_error(
                        "Filter",
                        id,
                        Some(name),
                        EXTERNAL_ENUM_INVALID_SHAPE,
                    )),
                    None => Err(context_member_error(
                        "Filter",
                        id,
                        None,
                        EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Filter, A::Error> {
                let id = map
                    .next_key::<Id>()?
                    .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
                    .0;
                macro_rules! payload_arm {
                    ($payload:ident, $variant:ident, $index:literal, { $( $field:ident ),* }) => {
                        next_numeric_value::<$payload, _>(&mut map)
                            .map(|payload| Filter::$variant {
                                $( $field: payload.$field, )*
                            })
                            .map_err(|error| context_member(
                                "Filter",
                                $index,
                                Some(stringify!($variant)),
                                error,
                            ))
                    };
                }
                let value = match id {
                    0 => payload_arm!(__WireCodecFilterEqPayload, Eq, 0, { field, value }),
                    1 => payload_arm!(__WireCodecFilterNePayload, Ne, 1, { field, value }),
                    2 => payload_arm!(__WireCodecFilterGtPayload, Gt, 2, { field, value }),
                    3 => payload_arm!(__WireCodecFilterGtePayload, Gte, 3, { field, value }),
                    4 => payload_arm!(__WireCodecFilterLtPayload, Lt, 4, { field, value }),
                    5 => payload_arm!(__WireCodecFilterLtePayload, Lte, 5, { field, value }),
                    6 => payload_arm!(__WireCodecFilterLikePayload, Like, 6, { field, pattern }),
                    7 => payload_arm!(__WireCodecFilterILikePayload, ILike, 7, { field, pattern }),
                    8 => payload_arm!(__WireCodecFilterRegexPayload, Regex, 8, { field, pattern }),
                    9 => payload_arm!(__WireCodecFilterIsNullPayload, IsNull, 9, { field }),
                    10 => payload_arm!(__WireCodecFilterIsNotNullPayload, IsNotNull, 10, { field }),
                    11 => payload_arm!(__WireCodecFilterInPayload, In, 11, { field, values }),
                    12 => payload_arm!(__WireCodecFilterNotInPayload, NotIn, 12, { field, values }),
                    13 => {
                        payload_arm!(__WireCodecFilterContainsPayload, Contains, 13, { field, value })
                    }
                    14 => {
                        payload_arm!(__WireCodecFilterContainsAnyPayload, ContainsAny, 14, { field, values })
                    }
                    15 => {
                        payload_arm!(__WireCodecFilterContainsAllPayload, ContainsAll, 15, { field, values })
                    }
                    16 => {
                        payload_arm!(__WireCodecFilterBetweenPayload, Between, 16, { field, from, to })
                    }
                    17 => payload_arm!(__WireCodecFilterExistsPayload, Exists, 17, { field }),
                    18 => payload_arm!(__WireCodecFilterNotExistsPayload, NotExists, 18, { field }),
                    19 => payload_arm!(__WireCodecFilterAndPayload, And, 19, { filters }),
                    20 => payload_arm!(__WireCodecFilterOrPayload, Or, 20, { filters }),
                    21 => payload_arm!(__WireCodecFilterNotPayload, Not, 21, { filter }),
                    22 => {
                        payload_arm!(__WireCodecFilterFieldEqPayload, FieldEq, 22, { field, value })
                    }
                    23 => {
                        payload_arm!(__WireCodecFilterValueComparePayload, ValueCompare, 23, { left, cmp, right })
                    }
                    24 => {
                        payload_arm!(__WireCodecFilterFtsPayload, Fts, 24, { field, query, mode, limit })
                    }
                    25 => {
                        payload_arm!(__WireCodecFilterVectorSimilarityPayload, VectorSimilarity, 25, { field, query, k, ef_search, oversample })
                    }
                    26 => {
                        payload_arm!(__WireCodecFilterComputedPayload, Computed, 26, { expr_op, field, expr_args, cmp, value })
                    }
                    _ => {
                        return Err(context_member_error(
                            "Filter",
                            id,
                            None,
                            EXTERNAL_ENUM_INVALID_IDENTIFIER,
                        ))
                    }
                }?;
                if map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(context_member_error(
                        "Filter",
                        id,
                        None,
                        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(value)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Filter, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f32<E: Error>(self, _: f32) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_char<E: Error>(self, _: char) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_unit<E: Error>(self) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_none<E: Error>(self) -> Result<Filter, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }
        deserializer.deserialize_any(V)
    }
}
