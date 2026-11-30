//! Select types for query projections.

use serde::{Deserialize, Serialize};

use crate::filter::{FieldPath, FilterValue};
use crate::read::{AggFunc, AggregateField, SelectExpr};
use crate::wire::codec::WireCodec;

/// Called only for a present field; `serde(default)` handles absence as None.
/// Deserialize FilterValue directly so JSON null / MessagePack nil become
/// Some(Null), without Option's present-null-to-None normalization.
fn deserialize_aggregate_input<'de, D>(deserializer: D) -> Result<Option<FilterValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    FilterValue::deserialize(deserializer).map(Some)
}

/// What to select/return from a query
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Select {
    /// Select items (fields, aggregations, expressions)
    pub items: Vec<SelectItem>,
    /// Return distinct results
    #[serde(default)]
    pub distinct: bool,
}

impl Select {
    /// Select all fields (SELECT *)
    pub fn all() -> Self {
        Select {
            items: vec![SelectItem::All],
            distinct: false,
        }
    }

    /// Select specific fields
    pub fn fields(fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Select {
            items: fields
                .into_iter()
                .map(|f| SelectItem::Field {
                    path: vec![f.into()],
                    alias: None,
                })
                .collect(),
            distinct: false,
        }
    }

    /// Add distinct modifier
    pub fn distinct(mut self) -> Self {
        self.distinct = true;
        self
    }
}

/// Single select item
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(
    remote = "Self",
    tag = "type",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[wire_codec(crate = "crate")]
pub enum SelectItem {
    /// Select all fields (*)
    All,

    /// Select a field with optional alias
    Field {
        path: FieldPath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },

    /// Aggregation function
    Aggregate {
        func: AggFunc,
        field: AggregateField,
        /// Per-row input; when present, replaces `field` as the value source.
        /// Uses the projection evaluator's FilterValue model to support refs and params.
        /// Missing input uses the legacy field/All source and is omitted on serialization.
        /// Present null is a literal NULL expression, not a missing input.
        #[serde(
            default,
            deserialize_with = "deserialize_aggregate_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },

    /// Count all records
    CountAll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },

    /// Library aggregate dispatched by name through the funclib aggregate
    /// registry (`median`, `mode`, `stddev`, `variance`, `percentile`,
    /// `count_distinct`, `string_agg`, `array_agg`, …).
    ///
    /// Distinct from [`SelectItem::Aggregate`], whose `func` is the closed
    /// fast-path set (`Count/Sum/Avg/Min/Max`). This variant carries a plain
    /// (non-folder-qualified) aggregate name resolved at execution time.
    AggregateFn {
        /// Aggregate name (plain, e.g. `"median"`).
        name: String,
        field: AggregateField,
        /// Per-row input; when present, replaces `field` as the value source.
        /// Uses the projection evaluator's FilterValue model to support refs and params.
        /// Missing input uses the legacy field/All source and is omitted on serialization.
        /// Present null is a literal NULL expression, not a missing input.
        #[serde(
            default,
            deserialize_with = "deserialize_aggregate_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<FilterValue>,
        /// Static parameters for parameterised aggregates (e.g. `percentile`'s
        /// `p`, `string_agg`'s `sep`). Must be literal `FilterValue`s —
        /// dynamic `$ref`/`$fn`/etc. are rejected at execution time. Mirrors
        /// [`SelectItem::Function`]'s `args` field shape.
        #[serde(default)]
        args: Vec<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },

    /// Scalar (row-level) function call in the projection, dispatched by name
    /// through the funclib scalar registry (`strings/upper`, `math/abs`, …).
    /// `args` reuse the filter value model — `$ref` field references, literals,
    /// and nested `$fn` calls — and are resolved per record against that row.
    Function {
        /// Folder-qualified scalar function name (e.g. `"strings/upper"`).
        name: String,
        #[serde(default)]
        args: Vec<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },

    /// Expression (computed fields) — a simple arithmetic expression tree
    /// (`SelectExpr`: `Add`/`Sub`/`Mul`/`Div` over field refs and literals)
    /// evaluated in the projection. #1024 (follow-up to F-26 / #819):
    /// evaluated by translating `SelectExpr` into the equivalent
    /// `FilterValue::Expr` shape (`SelectExpr::to_filter_value`) and routing
    /// it through the SAME `resolve_filter_query` pipeline
    /// `SelectItem::Function`'s `args` already use — see
    /// `crates/engine/shamir-engine/src/query/read/select_projection.rs`'s
    /// `SelectProjection::new` and `crates/engine/shamir-engine/src/query/read/
    /// aggregate.rs`'s `build_aggregate_object`.
    #[serde(rename = "expr")]
    Expression {
        expr: SelectExpr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
}
