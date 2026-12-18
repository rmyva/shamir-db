//! [`Doc`] — record-value builder.
//!
//! FK1: a record is a `DVal` map keyed by published [`FieldId`]s (wire keys
//! are `K(F)` BINs). The builder keeps the ergonomic textual API; textual
//! keys are resolved through a [`FieldResolver`] at `build` time. Field
//! values are literals or computed expressions (`DVal::Executable`, EXT +1,
//! executable write-slot context) — an EXT marks a template, never storage
//! bytes.

use crate::dict::{DictError, FieldResolver};
use crate::write::builder_error::BuilderError;
use shamir_query_types::filter::{check_filter_depth_at, Filter, FilterValue, MAX_FILTER_DEPTH};
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_types::types::common::{new_map, TMap};

/// A record-value builder that produces a [`DVal::Map`] keyed by field IDs.
///
/// Field values are either literals or computed expressions — both go
/// through [`Doc::set`], which accepts any `impl Into<FilterValue>`.
/// Literals (`i32`, `&str`, `bool`, etc.) and expressions (`col(...)`,
/// `func(...)`, ...) all implement `Into<FilterValue>`.
///
/// Textual keys stay unresolved until [`Doc::build`] lowers them through the
/// dictionary scope; an unknown spelling is a typed refusal — no implicit
/// allocation.
#[derive(Debug, Clone, Default)]
pub struct Doc {
    fields: TMap<String, DVal>,
}

/// Create an empty [`Doc`].
pub fn doc() -> Doc {
    Doc::new()
}

/// Convert a literal or executable [`FilterValue`] into a write-slot
/// [`DVal`]. Scalars map directly; arrays recurse; executable nodes
/// (`FnCall`/`Expr`/`Cond`/refs/params/literal keys/navigation/literal
/// documents) become `DVal::Executable` — the types crate validates the
/// admitted tag/context on serialization.
pub fn filter_value_to_dval(value: FilterValue) -> DVal {
    match value {
        FilterValue::Null => DVal::Null,
        FilterValue::Bool(v) => DVal::Bool(v),
        FilterValue::Int(v) => DVal::Int(v),
        FilterValue::Float(v) => DVal::Float(v),
        FilterValue::Binary(v) => DVal::Binary(v),
        FilterValue::String(v) => DVal::String(v),
        FilterValue::Array(items) => {
            DVal::Array(items.into_iter().map(filter_value_to_dval).collect())
        }
        other => DVal::Executable(other),
    }
}

impl Doc {
    /// Create an empty document.
    pub fn new() -> Self {
        Self { fields: new_map() }
    }

    /// Set a field to a literal value or a computed expression.
    ///
    /// Accepts anything that converts `Into<FilterValue>`:
    /// - Literals: `i8`..`i64`, `u8`..`u32`, `f32`, `f64`, `bool`,
    ///   `&str`, `String`.
    /// - Expressions: `col(&scope, ...)`, `func(...)`, `qref(...)`,
    ///   `qref_all(...)`, `param(slot)`.
    ///
    /// # Errors
    ///
    /// Returns [`BuilderError::FieldValueCodec`] when a value nested deeper
    /// than `MAX_FILTER_DEPTH` is supplied — bounded early-cutoff traversal,
    /// no panic.
    pub fn set(
        mut self,
        key: impl Into<String>,
        value: impl Into<FilterValue>,
    ) -> Result<Self, BuilderError> {
        let key = key.into();
        let fv: FilterValue = value.into();
        if contains_reactive(&fv) {
            return Err(BuilderError::FieldValueCodec(
                "a document literal cannot contain a reactive value (field-ID wire row 4: Reactive is a guard/event builtin, never a stored value)".to_owned(),
            ));
        }
        if !filter_value_is_shallow_enough(&fv) {
            return Err(BuilderError::FieldValueCodec(format!(
                "field {key:?}: value nesting exceeds MAX_FILTER_DEPTH ({MAX_FILTER_DEPTH})"
            )));
        }
        self.fields.insert(key, filter_value_to_dval(fv));
        Ok(self)
    }

    /// Set a field to a [`DVal`] directly (pre-lowered nested maps etc.).
    pub fn set_dval(mut self, key: impl Into<String>, value: DVal) -> Self {
        self.fields.insert(key.into(), value);
        self
    }

    /// Lower textual keys through `scope` and return the wire record.
    pub fn build(self, scope: &dyn FieldResolver) -> Result<DVal, BuilderError> {
        let mut out = new_map();
        for (key, value) in self.fields {
            let id = scope.field(&key).map_err(BuilderError::Dictionary)?;
            let id = FieldId::new(id.get()).ok_or(DictError::InvalidFieldId(id.get()))?;
            out.insert(id, value);
        }
        Ok(DVal::Map(out))
    }
}

/// True when a reactive built-in appears anywhere inside the value tree
/// (field-ID wire row 4: Reactive is a guard/event builtin, never a
/// stored document value).
fn contains_reactive(fv: &FilterValue) -> bool {
    let mut stack = vec![fv];
    while let Some(current) = stack.pop() {
        match current {
            FilterValue::Array(items) => stack.extend(items.iter()),
            FilterValue::FnCall {
                call: shamir_query_types::filter::FnCall::Complex { args, .. },
            } => stack.extend(args.iter()),
            FilterValue::Expr { expr } => stack.extend(expr.args.iter()),
            FilterValue::Cond { cond } => {
                if filter_contains_reactive(&cond.condition) {
                    return true;
                }
                stack.push(&cond.then);
                stack.push(&cond.or_else);
            }
            FilterValue::LiteralDocument { value } if dval_contains_reactive(value) => {
                return true;
            }
            FilterValue::Reactive { .. } => return true,
            _ => {}
        }
    }
    false
}

/// True when a reactive built-in appears anywhere inside the filter tree
/// (mirrors the value-carrying coverage of `collect_filter_refs` in
/// batch_refs.rs: every `Filter` variant holding `FilterValue` members is
/// walked; leaf predicates without values return false).
fn filter_contains_reactive(f: &Filter) -> bool {
    match f {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => contains_reactive(value),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => values.iter().any(contains_reactive),
        Filter::Between { from, to, .. } => contains_reactive(from) || contains_reactive(to),
        Filter::ValueCompare { left, right, .. } => {
            contains_reactive(left) || contains_reactive(right)
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            expr_args
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(contains_reactive)
                || contains_reactive(value)
        }
        Filter::And { filters } | Filter::Or { filters } => {
            filters.iter().any(filter_contains_reactive)
        }
        Filter::Not { filter } => filter_contains_reactive(filter),
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => false,
    }
}

/// True when a reactive built-in appears anywhere inside the literal
/// document tree (executable slots descend, leaves do not).
fn dval_contains_reactive(d: &DVal) -> bool {
    match d {
        DVal::Executable(fv) => contains_reactive(fv),
        DVal::Array(items) => items.iter().any(dval_contains_reactive),
        DVal::Map(values) => values.values().any(dval_contains_reactive),
        _ => false,
    }
}

/// Bounded check that a [`FilterValue`] tree nests no deeper than
/// `MAX_FILTER_DEPTH`, with early cutoff (iterative worklist, no recursion).
/// Descends into expression markers too, matching the recursive execution
/// semantics of the executable write-slot context.
fn filter_value_is_shallow_enough(fv: &FilterValue) -> bool {
    let mut stack: Vec<(&FilterValue, usize)> = vec![(fv, 1)];
    while let Some((current, depth)) = stack.pop() {
        if depth > MAX_FILTER_DEPTH {
            return false;
        }
        match current {
            FilterValue::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            FilterValue::FnCall { call } => {
                for arg in call.args() {
                    stack.push((arg, depth + 1));
                }
            }
            FilterValue::Expr { expr } => {
                for arg in &expr.args {
                    stack.push((arg, depth + 1));
                }
            }
            FilterValue::Cond { cond } => {
                // Reuse the shared iterative Filter-depth checker for the
                // embedded condition tree, seeded with the accumulated depth
                // so the condition counts toward the total limit.
                if check_filter_depth_at(cond.condition.as_ref(), depth + 1).is_err() {
                    return false;
                }
                stack.push((&cond.then, depth + 1));
                stack.push((&cond.or_else, depth + 1));
            }
            FilterValue::Null
            | FilterValue::Bool(_)
            | FilterValue::Int(_)
            | FilterValue::Float(_)
            | FilterValue::String(_)
            | FilterValue::Binary(_)
            | FilterValue::FieldRef { .. }
            | FilterValue::QueryRef { .. }
            | FilterValue::Param { .. }
            | FilterValue::LiteralKey { .. }
            | FilterValue::Navigation { .. }
            | FilterValue::Reactive { .. }
            | FilterValue::LiteralDocument { .. } => {}
        }
    }
    true
}
