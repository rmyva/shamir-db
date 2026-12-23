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
use crate::write::finite::dval_is_finite;
use shamir_query_types::filter::{check_filter_depth_at, FilterValue, MAX_FILTER_DEPTH};
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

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
    fields: TMap<String, DocValue>,
}

/// One field of a [`Doc`] before lowering.
#[derive(Debug, Clone)]
enum DocValue {
    /// Already a wire value.
    Ready(DVal),
    /// A literal tree whose object keys are still spellings.
    Literal(QueryValue),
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
        if !filter_value_is_shallow_enough(&fv) {
            return Err(BuilderError::FieldValueCodec(format!(
                "field {key:?}: value nesting exceeds MAX_FILTER_DEPTH ({MAX_FILTER_DEPTH})"
            )));
        }
        self.fields
            .insert(key, DocValue::Ready(filter_value_to_dval(fv)));
        Ok(self)
    }

    /// Set a field to a [`DVal`] directly (pre-lowered nested maps etc.).
    pub fn set_dval(mut self, key: impl Into<String>, value: DVal) -> Self {
        self.fields.insert(key.into(), DocValue::Ready(value));
        self
    }

    /// Set a field to a literal tree: a nested object, a list, a list of
    /// objects. Object keys at any depth are field names, lowered through the
    /// scope by [`Doc::build`]; nothing in it is read as an expression.
    pub fn set_literal(mut self, key: impl Into<String>, value: impl Into<QueryValue>) -> Self {
        self.fields
            .insert(key.into(), DocValue::Literal(value.into()));
        self
    }

    /// Lower textual keys through `scope` and return the wire record.
    pub fn build(self, scope: &dyn FieldResolver) -> Result<DVal, BuilderError> {
        let mut out = new_map();
        for (key, value) in self.fields {
            let id = scope.field(&key).map_err(BuilderError::Dictionary)?;
            let id = FieldId::new(id.get()).ok_or(DictError::InvalidFieldId(id.get()))?;
            let value = match value {
                DocValue::Ready(value) => value,
                DocValue::Literal(value) => literal_to_dval(&value, scope, 1)?,
            };
            if !dval_is_finite(&value) {
                return Err(BuilderError::NonFiniteFloat);
            }
            out.insert(id, value);
        }
        Ok(DVal::Map(out))
    }
}

/// The wire form of a literal tree: object keys at any depth are field names,
/// lowered through `scope`.
pub fn literal_dval(value: &QueryValue, scope: &dyn FieldResolver) -> Result<DVal, BuilderError> {
    let dval = literal_to_dval(value, scope, 1)?;
    if !dval_is_finite(&dval) {
        return Err(BuilderError::NonFiniteFloat);
    }
    Ok(dval)
}

/// Lower a literal tree, spelling object keys through `scope`.
fn literal_to_dval(
    value: &QueryValue,
    scope: &dyn FieldResolver,
    depth: usize,
) -> Result<DVal, BuilderError> {
    if depth > MAX_FILTER_DEPTH {
        return Err(BuilderError::FieldValueCodec(format!(
            "literal nesting exceeds MAX_FILTER_DEPTH ({MAX_FILTER_DEPTH})"
        )));
    }
    let unsupported =
        |kind: &str| BuilderError::FieldValueCodec(format!("a literal {kind} has no wire form"));
    Ok(match value {
        QueryValue::Null => DVal::Null,
        QueryValue::Bool(v) => DVal::Bool(*v),
        QueryValue::Int(v) => DVal::Int(*v),
        QueryValue::F64(v) => DVal::Float(*v),
        QueryValue::Str(v) => DVal::String(v.clone()),
        QueryValue::Bin(v) => DVal::Binary(v.clone()),
        QueryValue::Dec(v) => DVal::String(v.to_string()),
        QueryValue::Big(v) => match (i64::try_from(v.clone()), u64::try_from(v.clone())) {
            (Ok(v), _) => DVal::Int(v),
            (_, Ok(v)) => DVal::Uint(v),
            _ => return Err(unsupported("integer beyond 64 bits")),
        },
        QueryValue::List(items) => DVal::Array(
            items
                .iter()
                .map(|item| literal_to_dval(item, scope, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        QueryValue::Map(entries) => {
            let mut out = new_map();
            for (key, item) in entries {
                let id = scope.field(key).map_err(BuilderError::Dictionary)?;
                out.insert(id, literal_to_dval(item, scope, depth + 1)?);
            }
            DVal::Map(out)
        }
        QueryValue::Set(_) => return Err(unsupported("set")),
    })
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
