//! The success reply of `execute`: the numeric `DbResponse::Batch`.
//!
//! The client leaves `call`, sub-batch and `for_each` result values raw, and
//! a raw value cannot be encoded again: the request says what each one holds.

use std::collections::BTreeMap;

use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::DbResponse;

/// What the `value` of one operation's result holds.
pub(crate) enum ValuePlan {
    Call,
    SubBatch(Vec<(OpSlot, ValuePlan)>),
    Loop(Vec<(OpSlot, ValuePlan)>),
    Grant,
}

/// The operations of `batch` whose results carry a `value`, by slot.
pub(crate) fn value_plans(batch: &BatchRequest) -> Vec<(OpSlot, ValuePlan)> {
    batch
        .queries
        .iter()
        .filter_map(|(slot, entry)| {
            let plan = match &entry.op {
                BatchOp::Call(_) => ValuePlan::Call,
                BatchOp::Batch(sub) => ValuePlan::SubBatch(value_plans(&sub.batch)),
                BatchOp::ForEach(each) => ValuePlan::Loop(value_plans(&each.batch)),
                BatchOp::Subscribe(_) | BatchOp::Unsubscribe(_) => ValuePlan::Grant,
                _ => return None,
            };
            Some((*slot, plan))
        })
        .collect()
}

/// Resolve the raw values of `response` and encode it as `DbResponse::Batch`.
pub(crate) fn encode_batch_reply(
    mut response: BatchResponse,
    plans: &[(OpSlot, ValuePlan)],
) -> Result<Vec<u8>, String> {
    resolve_batch_values(&mut response, plans)?;
    wire_encode(&DbResponse::Batch { response }).map_err(|error| error.to_string())
}

/// Resolve the raw values of `response` in place.
pub(crate) fn resolve_batch_values(
    response: &mut BatchResponse,
    plans: &[(OpSlot, ValuePlan)],
) -> Result<(), String> {
    for (slot, plan) in plans {
        if let Some(result) = response.results.get_mut(slot) {
            resolve(result, plan)?;
        }
    }
    Ok(())
}

fn resolve(result: &mut QueryResult, plan: &ValuePlan) -> Result<(), String> {
    let kind = match plan {
        ValuePlan::Call => QueryResultValueKind::Call,
        ValuePlan::SubBatch(_) => QueryResultValueKind::SubBatch,
        ValuePlan::Loop(_) => QueryResultValueKind::Loop,
        ValuePlan::Grant => QueryResultValueKind::Grant,
    };
    result.resolve_value(kind)?;
    match (plan, &mut result.value) {
        (ValuePlan::SubBatch(inner), Some(QueryResultValue::SubBatch(children))) => {
            resolve_children(children, inner)
        }
        (ValuePlan::Loop(inner), Some(QueryResultValue::Loop(iterations))) => iterations
            .iter_mut()
            .try_for_each(|children| resolve_children(children, inner)),
        _ => Ok(()),
    }
}

fn resolve_children(
    children: &mut BTreeMap<OpSlot, QueryResult>,
    plans: &[(OpSlot, ValuePlan)],
) -> Result<(), String> {
    for (slot, plan) in plans {
        if let Some(child) = children.get_mut(slot) {
            resolve(child, plan)?;
        }
    }
    Ok(())
}
