//! Leaf constructors for [`Filter`].
//!
//! Each function produces a single [`Filter`] variant from a field path and
//! a value. Field paths are **textual** (ergonomic API) and are lowered to
//! `IdPath`s through the [`FieldResolver`] scope — an unknown spelling is a
//! typed [`DictError`], never an implicit allocation. Helpers `fp` / `fv` /
//! `fvs` convert builder arguments into their wire representations and are
//! reused by [`super::combinators`] via `pub(super)`.

use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::FieldTarget;

use crate::dict::{self, DictError, FieldResolver};
use crate::val::IntoFieldPath;

// ── private helpers ───────────────────────────────────────────────────

/// Lower a textual field path to an `IdPath` through `scope`, wrapped as a
/// `FieldTarget::Source` (the current `Filter` leaf field type).
pub(super) fn fp(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
) -> Result<FieldTarget, DictError> {
    dict::id_path(scope, field).map(FieldTarget::Source)
}

pub(super) fn fv(value: impl Into<FilterValue>) -> FilterValue {
    value.into()
}

pub(super) fn fvs(values: impl IntoIterator<Item = impl Into<FilterValue>>) -> Vec<FilterValue> {
    values.into_iter().map(Into::into).collect()
}

// ── comparison leaves ────────────────────────────────────────────────

/// `field == value`
pub fn eq(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Eq {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

/// `field != value`
pub fn ne(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Ne {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

/// `field > value`
pub fn gt(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Gt {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

/// `field >= value`
pub fn gte(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Gte {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

/// `field < value`
pub fn lt(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Lt {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

/// `field <= value`
pub fn lte(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Lte {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

// ── value-vs-value comparison (#651) ─────────────────────────────────
//
// Unlike `eq`/`ne`/`gt`/`gte`/`lt`/`lte` above (which compare a RECORD
// FIELD against a value), these compare TWO independently-resolved
// `FilterValue`s with no record involved — the only comparison shape
// meaningful inside a `when` guard (`QueryEntry.when`), which has no
// per-row record to resolve a field path against. Typical usage compares
// two `$query` refs, e.g. `value_gte(val::qref_all(0), val::qref_all(1))`
// for "run this op iff op 0's balance >= op 1's amount".

/// `left == right` (value-vs-value, no field/record involved).
pub fn value_eq(left: impl Into<FilterValue>, right: impl Into<FilterValue>) -> Filter {
    Filter::ValueCompare {
        left: fv(left),
        cmp: ValueCompareOp::Eq,
        right: fv(right),
    }
}

/// `left != right` (value-vs-value, no field/record involved).
pub fn value_ne(left: impl Into<FilterValue>, right: impl Into<FilterValue>) -> Filter {
    Filter::ValueCompare {
        left: fv(left),
        cmp: ValueCompareOp::Ne,
        right: fv(right),
    }
}

/// `left > right` (value-vs-value, no field/record involved).
pub fn value_gt(left: impl Into<FilterValue>, right: impl Into<FilterValue>) -> Filter {
    Filter::ValueCompare {
        left: fv(left),
        cmp: ValueCompareOp::Gt,
        right: fv(right),
    }
}

/// `left >= right` (value-vs-value, no field/record involved).
pub fn value_gte(left: impl Into<FilterValue>, right: impl Into<FilterValue>) -> Filter {
    Filter::ValueCompare {
        left: fv(left),
        cmp: ValueCompareOp::Gte,
        right: fv(right),
    }
}

/// `left < right` (value-vs-value, no field/record involved).
pub fn value_lt(left: impl Into<FilterValue>, right: impl Into<FilterValue>) -> Filter {
    Filter::ValueCompare {
        left: fv(left),
        cmp: ValueCompareOp::Lt,
        right: fv(right),
    }
}

/// `left <= right` (value-vs-value, no field/record involved).
pub fn value_lte(left: impl Into<FilterValue>, right: impl Into<FilterValue>) -> Filter {
    Filter::ValueCompare {
        left: fv(left),
        cmp: ValueCompareOp::Lte,
        right: fv(right),
    }
}

// ── field equality shortcut ──────────────────────────────────────────

/// Shortcut equality (the `"field"` op variant on the wire).
pub fn field_eq(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::FieldEq {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

// ── set membership ───────────────────────────────────────────────────

/// `field IN (values...)`
pub fn in_(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    values: impl IntoIterator<Item = impl Into<FilterValue>>,
) -> Result<Filter, DictError> {
    Ok(Filter::In {
        field: fp(scope, field)?,
        values: fvs(values),
    })
}

/// `field NOT IN (values...)`
pub fn not_in(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    values: impl IntoIterator<Item = impl Into<FilterValue>>,
) -> Result<Filter, DictError> {
    Ok(Filter::NotIn {
        field: fp(scope, field)?,
        values: fvs(values),
    })
}

// ── pattern matching ─────────────────────────────────────────────────

/// `field LIKE pattern`
pub fn like(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    pattern: impl Into<String>,
) -> Result<Filter, DictError> {
    Ok(Filter::Like {
        field: fp(scope, field)?,
        pattern: pattern.into(),
    })
}

/// Case-insensitive `LIKE`.
pub fn ilike(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    pattern: impl Into<String>,
) -> Result<Filter, DictError> {
    Ok(Filter::ILike {
        field: fp(scope, field)?,
        pattern: pattern.into(),
    })
}

/// `field ~ pattern` (regex match).
pub fn regex(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    pattern: impl Into<String>,
) -> Result<Filter, DictError> {
    Ok(Filter::Regex {
        field: fp(scope, field)?,
        pattern: pattern.into(),
    })
}

// ── null / existence checks ──────────────────────────────────────────

/// `field IS NULL`
pub fn is_null(scope: &dyn FieldResolver, field: impl IntoFieldPath) -> Result<Filter, DictError> {
    Ok(Filter::IsNull {
        field: fp(scope, field)?,
    })
}

/// `field IS NOT NULL`
pub fn is_not_null(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
) -> Result<Filter, DictError> {
    Ok(Filter::IsNotNull {
        field: fp(scope, field)?,
    })
}

/// Field exists in the record.
pub fn exists(scope: &dyn FieldResolver, field: impl IntoFieldPath) -> Result<Filter, DictError> {
    Ok(Filter::Exists {
        field: fp(scope, field)?,
    })
}

/// Field does not exist in the record.
pub fn not_exists(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
) -> Result<Filter, DictError> {
    Ok(Filter::NotExists {
        field: fp(scope, field)?,
    })
}

// ── containment ──────────────────────────────────────────────────────

/// Array field contains `value`.
pub fn contains(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Contains {
        field: fp(scope, field)?,
        value: fv(value),
    })
}

/// Array field contains any of `values`.
pub fn contains_any(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    values: impl IntoIterator<Item = impl Into<FilterValue>>,
) -> Result<Filter, DictError> {
    Ok(Filter::ContainsAny {
        field: fp(scope, field)?,
        values: fvs(values),
    })
}

/// Array field contains all of `values`.
pub fn contains_all(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    values: impl IntoIterator<Item = impl Into<FilterValue>>,
) -> Result<Filter, DictError> {
    Ok(Filter::ContainsAll {
        field: fp(scope, field)?,
        values: fvs(values),
    })
}

// ── range ────────────────────────────────────────────────────────────

/// `from <= field <= to`
pub fn between(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    from: impl Into<FilterValue>,
    to: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Between {
        field: fp(scope, field)?,
        from: fv(from),
        to: fv(to),
    })
}

// ── full-text search ─────────────────────────────────────────────────

/// Full-text search filter.
pub fn fts(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    query: impl Into<String>,
    mode: impl Into<String>,
) -> Result<Filter, DictError> {
    Ok(Filter::Fts {
        field: fp(scope, field)?,
        query: query.into(),
        mode: mode.into(),
        limit: None,
    })
}

// ── vector similarity ────────────────────────────────────────────────

/// Top-k nearest-neighbor vector similarity search.
pub fn vector_similarity(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    query: Vec<f32>,
    k: u32,
) -> Result<Filter, DictError> {
    Ok(Filter::VectorSimilarity {
        field: fp(scope, field)?,
        query,
        k,
        ef_search: None,
        oversample: None,
    })
}

/// Top-k nearest-neighbor vector similarity search with per-query `ef_search`
/// (HNSW exploration width). See [`Filter::VectorSimilarity::ef_search`].
pub fn vector_similarity_ef(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    query: Vec<f32>,
    k: u32,
    ef_search: u32,
) -> Result<Filter, DictError> {
    Ok(Filter::VectorSimilarity {
        field: fp(scope, field)?,
        query,
        k,
        ef_search: Some(ef_search),
        oversample: None,
    })
}

/// Top-k vector similarity with both `ef_search` and `oversample`.
/// `oversample` is consumed at the ENGINE level (P3 / V3.1): the engine
/// requests `k′ = k × oversample` candidates and applies post-filtering.
#[allow(clippy::too_many_arguments)]
pub fn vector_similarity_opts(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    query: Vec<f32>,
    k: u32,
    ef_search: Option<u32>,
    oversample: Option<f32>,
) -> Result<Filter, DictError> {
    Ok(Filter::VectorSimilarity {
        field: fp(scope, field)?,
        query,
        k,
        ef_search,
        oversample,
    })
}

// ── computed (functional index) ──────────────────────────────────────

/// Comparison on a computed expression (for functional indexes).
///
/// `expr_op`: `"lower"`, `"upper"`, `"trim"`, `"length"`, `"substring"`, `"mod"`, ...
/// `cmp`: `"eq"`, `"lt"`, `"gt"`, `"lte"`, `"gte"`
///
/// `expr_args` is optional and defaults to `None`.
pub fn computed(
    scope: &dyn FieldResolver,
    expr_op: impl Into<String>,
    field: impl IntoFieldPath,
    cmp: impl Into<String>,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Computed {
        expr_op: expr_op.into(),
        field: fp(scope, field)?,
        expr_args: None,
        cmp: cmp.into(),
        value: fv(value),
    })
}

/// Like [`computed`] but with explicit `expr_args`.
pub fn computed_with_args(
    scope: &dyn FieldResolver,
    expr_op: impl Into<String>,
    field: impl IntoFieldPath,
    expr_args: impl IntoIterator<Item = impl Into<FilterValue>>,
    cmp: impl Into<String>,
    value: impl Into<FilterValue>,
) -> Result<Filter, DictError> {
    Ok(Filter::Computed {
        expr_op: expr_op.into(),
        field: fp(scope, field)?,
        expr_args: Some(fvs(expr_args)),
        cmp: cmp.into(),
        value: fv(value),
    })
}
