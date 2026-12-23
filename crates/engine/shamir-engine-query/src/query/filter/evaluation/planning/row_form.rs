//! Filters no row can answer. The compiler has no node for them, so a caller
//! names the reason here and refuses, before a row is read.

use crate::query::filter::{Filter, FilterValue};
use shamir_query_types::read::FieldTarget;

const VECTOR: &str = "vector similarity has no per-row form: it answers only a read through a \
                      vector index, as the whole WHERE or one conjunct of its top-level AND";
const IDENTITY: &str = "a filter cannot address the record id";
const OUTPUT: &str = "a filter cannot address a selected output outside HAVING";
const HAVING_OUTPUT: &str = "HAVING supports comparisons, null tests, in and not_in on an output";
const ROWLESS_TEST: &str =
    "no row is read here: a $cond may compare values only (value_eq and the \
                            like over literals, $query and $param), not test a field";
const ROWLESS_REF: &str = "no row is read here: this $ref or $nav has nothing to read";
const COMPUTED: &str = "a computed comparison takes cmp eq, ne, gt, gte, lt or lte and no \
                        expr_args";

/// Refuses a filter that a record cannot be tested against: WHERE of a read
/// or write, `when`, a subscription filter.
pub fn check_row_filter(filter: &Filter) -> Result<(), String> {
    walk_filter(filter, false)
}

/// [`check_row_filter`] for HAVING, which addresses the selected outputs.
pub fn check_having_filter(filter: &Filter) -> Result<(), String> {
    walk_filter(filter, true)
}

/// The same refusal for the `$cond` conditions inside a value.
pub fn check_value_row_forms(value: &FilterValue) -> Result<(), String> {
    walk_value(value, true)
}

/// Refuses, in a value resolved where no stored row is read (a written
/// value, a `bind`, a loop list, a call parameter), what would read one and
/// answer in silence: a field test inside `$cond`, a `$ref` it compares, a
/// `$nav`. `field_refs` admits a `$ref` outside conditions: a write resolves it
/// against the written document or fails.
pub fn check_rowless_value(value: &FilterValue, field_refs: bool) -> Result<(), String> {
    let each = |values: &[FilterValue]| {
        values
            .iter()
            .try_for_each(|v| check_rowless_value(v, field_refs))
    };
    match value {
        FilterValue::FieldRef { .. } if !field_refs => Err(ROWLESS_REF.to_string()),
        FilterValue::Navigation { .. } => Err(ROWLESS_REF.to_string()),
        FilterValue::Array(items) => each(items),
        FilterValue::FnCall { call } => each(call.args()),
        FilterValue::Expr { expr } => each(&expr.args),
        FilterValue::Cond { cond } => {
            check_rowless_condition(&cond.condition)?;
            check_rowless_value(&cond.then, field_refs)?;
            check_rowless_value(&cond.or_else, field_refs)
        }
        _ => Ok(()),
    }
}

/// Only comparisons of values can hold or fail without a row.
fn check_rowless_condition(filter: &Filter) -> Result<(), String> {
    match filter {
        Filter::And { filters } | Filter::Or { filters } => {
            filters.iter().try_for_each(check_rowless_condition)
        }
        Filter::Not { filter } => check_rowless_condition(filter),
        Filter::ValueCompare { left, right, .. } => {
            check_rowless_value(left, false)?;
            check_rowless_value(right, false)
        }
        _ => Err(ROWLESS_TEST.to_string()),
    }
}

fn walk_filter(filter: &Filter, outputs: bool) -> Result<(), String> {
    match filter {
        Filter::And { filters } | Filter::Or { filters } => {
            filters.iter().try_for_each(|f| walk_filter(f, outputs))
        }
        Filter::Not { filter } => walk_filter(filter, outputs),
        Filter::VectorSimilarity { .. } => Err(VECTOR.to_string()),
        Filter::Eq { field, value }
        | Filter::Ne { field, value }
        | Filter::Gt { field, value }
        | Filter::Gte { field, value }
        | Filter::Lt { field, value }
        | Filter::Lte { field, value }
        | Filter::FieldEq { field, value } => {
            check_target(field, outputs, true)?;
            walk_value(value, outputs)
        }
        Filter::In { field, values } | Filter::NotIn { field, values } => {
            check_target(field, outputs, true)?;
            values.iter().try_for_each(|v| walk_value(v, outputs))
        }
        Filter::IsNull { field } | Filter::IsNotNull { field } => {
            check_target(field, outputs, true)
        }
        Filter::Contains { field, value } => {
            check_target(field, outputs, false)?;
            walk_value(value, outputs)
        }
        Filter::ContainsAny { field, values } | Filter::ContainsAll { field, values } => {
            check_target(field, outputs, false)?;
            values.iter().try_for_each(|v| walk_value(v, outputs))
        }
        Filter::Between { field, from, to } => {
            check_target(field, outputs, false)?;
            walk_value(from, outputs)?;
            walk_value(to, outputs)
        }
        Filter::Like { field, .. }
        | Filter::ILike { field, .. }
        | Filter::Regex { field, .. }
        | Filter::Exists { field }
        | Filter::NotExists { field }
        | Filter::Fts { field, .. } => check_target(field, outputs, false),
        Filter::ValueCompare { left, right, .. } => {
            walk_value(left, outputs)?;
            walk_value(right, outputs)
        }
        Filter::Computed {
            field,
            cmp,
            value,
            expr_args,
            ..
        } => {
            check_target(field, outputs, false)?;
            if !matches!(cmp.as_str(), "eq" | "ne" | "gt" | "gte" | "lt" | "lte")
                || expr_args.as_ref().is_some_and(|args| !args.is_empty())
            {
                return Err(COMPUTED.to_string());
            }
            walk_value(value, outputs)
        }
    }
}

/// `on_output`: the operator has a node that reads an output slot.
fn check_target(field: &FieldTarget, outputs: bool, on_output: bool) -> Result<(), String> {
    match field {
        FieldTarget::Source(_) => Ok(()),
        FieldTarget::Output(_) if !outputs => Err(OUTPUT.to_string()),
        FieldTarget::Output(_) if !on_output => Err(HAVING_OUTPUT.to_string()),
        FieldTarget::Output(_) => Ok(()),
        FieldTarget::RecordIdentity => Err(IDENTITY.to_string()),
    }
}

fn walk_value(value: &FilterValue, outputs: bool) -> Result<(), String> {
    match value {
        FilterValue::Array(items) => items.iter().try_for_each(|v| walk_value(v, outputs)),
        FilterValue::FnCall { call } => call.args().iter().try_for_each(|v| walk_value(v, outputs)),
        FilterValue::Expr { expr } => expr.args.iter().try_for_each(|v| walk_value(v, outputs)),
        FilterValue::Cond { cond } => {
            walk_filter(&cond.condition, outputs)?;
            walk_value(&cond.then, outputs)?;
            walk_value(&cond.or_else, outputs)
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
        | FilterValue::LiteralDocument { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Reactive { .. }
        | FilterValue::Navigation { .. } => Ok(()),
    }
}
