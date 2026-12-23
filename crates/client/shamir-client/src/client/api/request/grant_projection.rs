//! Checked-grant projection into the decoded reply: every CHECKED
//! subscription grant slot is projected into the typed
//! `QueryResult.value` slot at its designated op slot only, so the
//! `BatchResponse` the caller receives carries the typed grant union
//! (`SubscriptionResultValue`; marker, `sources_count`, `sub`; a cap
//! refusal carries `error` and no `sub`; unsubscribe echoes the original
//! id). Ordinary slots stay on the generic decode untouched; a lookalike
//! value at a non-designated slot stays data.

use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::subscription_wire::{CheckedGrant, SubscriptionResultValue};
use shamir_query_types::wire::DbResponse;

use crate::client::subscription::CheckedSlot;

/// Project every checked grant into `results[slot].value` of the decoded
/// batch reply (`Batch` / `TxBatch`; other roots carry no designated
/// slots). Reuses the shared typed grant union — no second projection is
/// defined here.
pub(crate) fn project_checked_grants(response: &mut DbResponse, slots: &[CheckedSlot]) {
    if slots.is_empty() {
        return;
    }
    let results = match response {
        DbResponse::Batch { response } | DbResponse::TxBatch { response } => &mut response.results,
        _ => return,
    };
    for slot in slots {
        if let Some(result) = results.get_mut(&slot.slot) {
            let value = match &slot.grant {
                CheckedGrant::Subscribe(grant) => SubscriptionResultValue::Subscribe(grant.clone()),
                CheckedGrant::Unsubscribe(grant) => {
                    SubscriptionResultValue::Unsubscribe(grant.clone())
                }
            };
            result.value = Some(QueryResultValue::Grant(value));
        }
    }
}
