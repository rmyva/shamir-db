//! `NaN` and the infinities are refused in writes, filters and call parameters: the server
//! stores no such value, and not every client can print or send one back.

use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::write::DVal;

pub(crate) fn dval_is_finite(value: &DVal) -> bool {
    match value {
        DVal::Float(float) => float.is_finite(),
        DVal::Array(items) => items.iter().all(dval_is_finite),
        DVal::Map(entries) => entries.values().all(dval_is_finite),
        DVal::Executable(operand) => value_is_finite(operand),
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::ReflectiveKey { .. } => true,
    }
}

fn value_is_finite(value: &FilterValue) -> bool {
    match value {
        FilterValue::Float(float) => float.is_finite(),
        FilterValue::Array(items) => items.iter().all(value_is_finite),
        FilterValue::FnCall { call } => call.args().iter().all(value_is_finite),
        FilterValue::Expr { expr } => expr.args.iter().all(value_is_finite),
        FilterValue::Cond { cond } => {
            filter_is_finite(&cond.condition)
                && value_is_finite(&cond.then)
                && value_is_finite(&cond.or_else)
        }
        FilterValue::LiteralDocument { value } => dval_is_finite(value),
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::Reactive { .. } => true,
    }
}

pub(crate) fn filter_is_finite(filter: &Filter) -> bool {
    match filter {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => value_is_finite(value),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => values.iter().all(value_is_finite),
        Filter::Between { from, to, .. } => value_is_finite(from) && value_is_finite(to),
        Filter::And { filters } | Filter::Or { filters } => filters.iter().all(filter_is_finite),
        Filter::Not { filter } => filter_is_finite(filter),
        Filter::ValueCompare { left, right, .. } => value_is_finite(left) && value_is_finite(right),
        Filter::Computed {
            expr_args, value, ..
        } => expr_args.iter().flatten().all(value_is_finite) && value_is_finite(value),
        Filter::VectorSimilarity {
            query, oversample, ..
        } => {
            query.iter().all(|component| component.is_finite())
                && oversample.iter().all(|factor| factor.is_finite())
        }
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. } => true,
    }
}

fn request_is_finite(request: &BatchRequest) -> bool {
    request
        .queries
        .values()
        .all(|entry| entry.when.iter().all(filter_is_finite) && op_is_finite(&entry.op))
}

/// Insert rows are encoded already: `Insert::build` checks them.
pub(crate) fn op_is_finite(op: &BatchOp) -> bool {
    match op {
        BatchOp::Read(query) => {
            query.r#where.iter().all(filter_is_finite)
                && query
                    .group_by
                    .as_ref()
                    .and_then(|group| group.having.as_ref())
                    .into_iter()
                    .all(filter_is_finite)
        }
        BatchOp::Update(update) => {
            update.where_clause.iter().all(filter_is_finite) && dval_is_finite(&update.set)
        }
        BatchOp::Set(set) => dval_is_finite(&set.key) && dval_is_finite(&set.value),
        BatchOp::Delete(delete) => filter_is_finite(&delete.where_clause),
        BatchOp::Call(call) => call.params.iter().all(value_is_finite),
        BatchOp::Subscribe(subscribe) => {
            subscribe
                .subscribe
                .iter()
                .all(|source| source.filter.iter().all(filter_is_finite))
                && match &subscribe.deliver {
                    DeliverMode::Batch(sub) => {
                        sub.bind.values().all(value_is_finite) && request_is_finite(&sub.batch)
                    }
                    DeliverMode::Call(call) => call.params.iter().all(value_is_finite),
                    _ => true,
                }
        }
        BatchOp::Batch(sub) => {
            sub.bind.values().all(value_is_finite) && request_is_finite(&sub.batch)
        }
        BatchOp::ForEach(for_each) => {
            value_is_finite(&for_each.over) && request_is_finite(&for_each.batch)
        }
        _ => true,
    }
}
