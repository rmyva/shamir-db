//! Request-directed expected-slot grant checking on the raw reply body.
//!
//! Installed BEFORE general DB projection at both raw `res` decode
//! return paths: the request description (which top-level aliases are
//! subscribe / unsubscribe ops and their sources count / original
//! unsigned id) is captured when the request is sent, then the REPLY
//! body is classified by its own bytes ([`sniff_root`] — never the last
//! reply's codec) and only a numeric reply carrying a batch root has its
//! designated value slots enforced strictly through
//! [`GrantSlot::read`]. Named replies keep the legacy behavior
//! byte-identical. Whole-request DB errors have no batch root, so they
//! fall through untouched and stay DB errors.
//!
//! Refusals (a lookalike grant in ordinary data, a direct numeric-slot
//! substitute, a wrong tag, a count mismatch, both `sub` and `error`,
//! duplicate granted sub ids, a records-carried grant substitute,
//! negative or imprecise ids) never retry the write and never register a
//! handle: they surface as a typed protocol error for the whole request.

use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscription_wire::{CheckedGrant, ExpectedGrant, GrantSlot};
use shamir_query_types::wire::preflight::root_sniff::{sniff_root, BodyCodec};
use shamir_query_types::wire::DbRequest;

use crate::error::ClientError;

use super::slot_scan::{
    classify_root, map_member, skip_value, MemberKey, RootClass, SlotScanError,
};

/// The numeric DB-root variant ids of the batch reply families
/// (`Batch = 3`, `TxBatch = 16` in the DB response space).
const BATCH_ROOT_ID: u64 = 3;
const TX_BATCH_ROOT_ID: u64 = 16;
/// Numeric field id of `BatchResponse::results`.
const BATCH_RESULTS_ID: u64 = 1;
/// Numeric field id of `QueryResult::value`.
const QUERY_VALUE_ID: u64 = 4;
/// Numeric field id of `QueryResult::records`.
const QUERY_RECORDS_ID: u64 = 1;

/// The request-derived expectation for one designated top-level alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpectedSlot {
    /// The numeric op slot whose value slot carries the grant union.
    pub slot: OpSlot,
    /// The expectation captured from the executed op.
    pub expected: ExpectedGrant,
}

/// One CHECKED grant paired with its designated alias. The exact unsigned
/// ids travel HERE (never through the lossy named `QueryResult.value`
/// projection, which keeps the historical `as i64` cast).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedSlot {
    /// The numeric op slot whose value slot carried the grant.
    pub slot: OpSlot,
    /// The decoded-and-checked grant (exact `u64` ids).
    pub grant: CheckedGrant,
}

/// Capture the expected grant slots of `req` from the executed batch ops
/// (top-level returned entries only; no handle below the top-level slot).
pub(crate) fn expected_slots(req: &DbRequest) -> Vec<ExpectedSlot> {
    let batch = match req {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => batch,
        _ => return Vec::new(),
    };
    let mut slots = Vec::new();
    for (slot, entry) in batch.queries.iter() {
        if !entry.return_result {
            continue;
        }
        let expected = match &entry.op {
            BatchOp::Subscribe(op) => ExpectedGrant::Subscribe {
                sources_count: op.subscribe.len() as u64,
            },
            BatchOp::Unsubscribe(op) => ExpectedGrant::Unsubscribe {
                sub_id: op.unsubscribe,
            },
            _ => continue,
        };
        slots.push(ExpectedSlot {
            slot: *slot,
            expected,
        });
    }
    slots
}

/// Check the raw reply body against `expected` before general DB
/// projection. Returns the checked grants (alias + typed grant) of every
/// slot that carried a typed grant; aliases whose result is absent
/// (skipped / filtered / suppressed) are tolerated with no grant, and a
/// reply without a batch root (a whole-request DB error) falls through
/// untouched.
pub(crate) fn check_reply_slots(
    body: &[u8],
    expected: &[ExpectedSlot],
) -> Result<Vec<CheckedSlot>, ClientError> {
    if expected.is_empty() {
        return Ok(Vec::new());
    }
    // An explicitly selected Named session keeps its legacy reader; Numeric
    // sessions fail closed on any non-numeric body.
    if sniff_root(body).unwrap_or(BodyCodec::Named) == BodyCodec::Named {
        return Ok(Vec::new());
    }
    let Some(results) = batch_results_span(body) else {
        // No batch root / no results map: a whole-request DB error (or
        // another non-batch family) — decode_db_response owns it.
        return Ok(Vec::new());
    };
    let mut grants = Vec::new();
    let mut granted_subs: Vec<u64> = Vec::new();
    for expected_slot in expected {
        let label = format!("op slot {}", expected_slot.slot.0);
        let Some(query_result) =
            map_member(results, MemberKey::Id(expected_slot.slot.0)).map_err(scan_refusal)?
        else {
            // Missing / skipped / filtered slot: no grant, no handle.
            continue;
        };
        let value =
            map_member(query_result, MemberKey::Id(QUERY_VALUE_ID)).map_err(scan_refusal)?;
        let Some(value) = value else {
            // No value slot: only a records-carried substitute is a
            // refusal; an empty result is a legitimate suppressed sibling.
            refuse_records_carried(&label, query_result)?;
            continue;
        };
        let checked = GrantSlot::new(&label, value, expected_slot.expected.clone())
            .read()
            .map_err(|error| {
                ClientError::Protocol(format!(
                    "subscription grant slot refused for {label}: {error}"
                ))
            })?;
        if let Some(sub) = checked.sub() {
            if granted_subs.contains(&sub) {
                return Err(ClientError::Protocol(format!(
                    "subscription grant slot refused for {label}: duplicate granted sub id {sub}"
                )));
            }
            granted_subs.push(sub);
        }
        grants.push(CheckedSlot {
            slot: expected_slot.slot,
            grant: checked,
        });
    }
    Ok(grants)
}

/// A `QueryResult` without a typed value slot must also have no records:
/// a nonempty records array at a subscription alias is a records-carried
/// grant substitute (`records:[{9: …}]`, a direct numeric-slot
/// substitute) and is refused.
fn refuse_records_carried(alias: &str, query_result: &[u8]) -> Result<(), ClientError> {
    let Some(records) =
        map_member(query_result, MemberKey::Id(QUERY_RECORDS_ID)).map_err(scan_refusal)?
    else {
        return Ok(());
    };
    if array_nonempty(records) {
        return Err(ClientError::Protocol(format!(
            "subscription grant slot refused for alias {alias:?}: records-carried grant substitute"
        )));
    }
    Ok(())
}

/// Whether the raw span is a MessagePack array with at least one element.
fn array_nonempty(span: &[u8]) -> bool {
    let count = match span.first() {
        Some(0x90..=0x9f) => u64::from(span[0] & 0x0f),
        Some(0xdc) => {
            if span.len() < 3 {
                return false;
            }
            u64::from(span[1]) << 8 | u64::from(span[2])
        }
        Some(0xdd) => {
            if span.len() < 5 {
                return false;
            }
            u64::from(span[1]) << 24
                | u64::from(span[2]) << 16
                | u64::from(span[3]) << 8
                | u64::from(span[4])
        }
        _ => return false,
    };
    count > 0
}

fn scan_refusal(_: SlotScanError) -> ClientError {
    ClientError::Protocol(
        "subscription grant slot refused: malformed numeric reply body".to_owned(),
    )
}

/// Navigate a numeric reply body to the raw `results` map span: root map
/// `{3|16: payload}` → the one-entry field wrapper `{0: BatchResponse}` →
/// `BatchResponse.results`. Also shared with the codec's producer-directed
/// row validation, which re-decodes each op's records strictly against the
/// producer role the request declares.
pub(crate) fn batch_results_span(body: &[u8]) -> Option<&[u8]> {
    if classify_root(body) != RootClass::NumericMap {
        return None;
    }
    for root_id in [BATCH_ROOT_ID, TX_BATCH_ROOT_ID] {
        let Some(payload) = map_member(body, MemberKey::Id(root_id)).ok().flatten() else {
            continue;
        };
        // The wire enum wraps a payload variant as `{variant_id: wrapper}`
        // where the one-field wrapper serializes as `{0: BatchResponse}`.
        // A payload that directly carries the results field (no wrapper)
        // is accepted as the BatchResponse itself.
        let batch_response = match map_member(payload, MemberKey::Id(0)) {
            Ok(Some(inner)) => inner,
            _ => payload,
        };
        if let Ok(Some(results)) = map_member(batch_response, MemberKey::Id(BATCH_RESULTS_ID)) {
            // The span must at least be a well-formed value.
            if skip_value(results, 1).is_ok() {
                return Some(results);
            }
            return None;
        }
    }
    None
}
