//! The `Filter` tree (WHERE/HAVING/UPDATE/DELETE) and its depth cap.

use super::value_compare_op::ValueCompareOp;
use crate::read::filter::FilterValue;
use crate::read::FieldTarget;
use crate::wire::codec::WireCodec;

/// Maximum nesting depth for filter trees. Deeply-nested `$cond`/`not`/`and`/`or`
/// beyond this cap will be rejected to prevent stack overflow post-handshake.
pub const MAX_FILTER_DEPTH: usize = 64;

/// A complete filter expression (WHERE/HAVING)
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate", named_with = "super::filter_serialize")]
#[serde(deny_unknown_fields)]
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
        #[serde(default = "default_fts_mode")]
        mode: String,
        /// Optional ranked-result cap for FTS lookups.
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ef_search: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oversample: Option<f32>,
    },

    /// Comparison on a computed expression (for functional indexes).
    /// expr_op: "lower" | "upper" | "trim" | "length" | "substring" | "mod"
    /// cmp: "eq" | "lt" | "gt" | "lte" | "gte"
    Computed {
        expr_op: String,
        field: FieldTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expr_args: Option<Vec<FilterValue>>,
        cmp: String,
        value: FilterValue,
    },
}

fn default_fts_mode() -> String {
    "and".to_string()
}
