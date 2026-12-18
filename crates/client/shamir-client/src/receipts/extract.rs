//! Per-slot receipt extraction from an implicit (non-transactional)
//! batch response, including NESTED results of sub-batch / for-each
//! containers.

use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse, QueryEntry};
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue};
use shamir_query_types::read::OpSlot;

use super::alias_receipt::AliasReceipt;
use crate::visibility::CommitResult;
use crate::ClientError;

/// Extract every write slot's receipt from `response`, validating each
/// exactly like the transactional path (`TransactionInfo::validate`,
/// committed-with-visibility; malformed metadata → `ClientError::Protocol`,
/// aborted/indeterminate outcomes → `ClientError::TransactionOutcome`).
///
/// A suppressed write slot (`return_result: false`) is kept by the
/// server as a row-less shell that still carries its receipt — so this
/// reads `QueryResult.receipt` directly and never infers anything from
/// rows. Only slots present in the REQUEST are considered at the top
/// level.
///
/// NESTED results are walked REQUEST-DRIVEN: descent happens ONLY under
/// a request entry whose op is a sub-batch (`BatchOp::Batch`) or a
/// for-each (`BatchOp::ForEach`), and the inner request entries decide
/// recursion and the inner op slots — the server stores sub-batch
/// results inside the container's `value` map (`OpSlot -> QueryResult`)
/// and for-each results inside its `value` list (one slot map per
/// iteration). Nested receipts surface with a path-style label
/// (`outer.inner`, `loop[3].w`) keyed by numeric op slots and
/// `repo: None` — a nested slot's repository cannot be derived
/// unambiguously — so reconciliation refuses them rather than guess. The
/// `value` of ANY other op (reads, calls, writes) is application data
/// and is never inspected; if a result does not match the request shape
/// it is skipped, never guessed.
pub fn extract_receipts(
    request: &BatchRequest,
    response: &BatchResponse,
) -> Result<Vec<AliasReceipt>, ClientError> {
    let mut receipts = Vec::new();
    for (slot, entry) in request.queries.iter() {
        let Some(result) = response.results.get(slot) else {
            continue;
        };
        let repo = entry.op.table_ref().map(|tr| tr.repo.clone());
        if let Some(transaction) = &result.receipt {
            let commit = CommitResult::from_transaction(transaction.clone())?;
            let crate::visibility::CommitResult::Committed {
                transaction,
                visibility,
            } = commit;
            receipts.push(AliasReceipt {
                alias: slot_label(*slot),
                transaction,
                visibility,
                repo,
            });
        }
        walk_entry(
            &slot_label(*slot),
            &entry.op,
            result.value.as_ref(),
            &mut receipts,
        )?;
    }
    Ok(receipts)
}

/// Presentation label of an op slot in receipt paths (aliases never travel).
fn slot_label(slot: OpSlot) -> String {
    format!("op{}", slot.0)
}

/// Descend into `op`'s result only when the REQUEST op is a container;
/// recurse over the inner request entries. Anything else is application
/// data and is ignored.
fn walk_entry(
    prefix: &str,
    op: &BatchOp,
    value: Option<&QueryResultValue>,
    out: &mut Vec<AliasReceipt>,
) -> Result<(), ClientError> {
    match op {
        BatchOp::Batch(sub) => {
            let Some(QueryResultValue::SubBatch(entries)) = value else {
                return Ok(()); // result does not match the request shape: skip
            };
            walk_result_map(prefix, &sub.batch.queries, entries, out)
        }
        BatchOp::ForEach(fe) => {
            let Some(QueryResultValue::Loop(iterations)) = value else {
                return Ok(()); // result does not match the request shape: skip
            };
            for (i, iteration) in iterations.iter().enumerate() {
                walk_result_map(&format!("{prefix}[{i}]"), &fe.batch.queries, iteration, out)?;
            }
            Ok(())
        }
        _ => Ok(()), // application value: never inspected
    }
}

/// Walk one nested result map against the inner REQUEST entries: the
/// request decides which slots exist and which are containers. A nested
/// result that is not a `QueryResult`, or a slot the request does not
/// declare, is skipped.
fn walk_result_map(
    prefix: &str,
    queries: &shamir_collections::TMap<OpSlot, QueryEntry>,
    entries: &std::collections::BTreeMap<OpSlot, QueryResult>,
    out: &mut Vec<AliasReceipt>,
) -> Result<(), ClientError> {
    for (slot, entry) in queries.iter() {
        let Some(result) = entries.get(slot) else {
            continue;
        };
        let label = format!("{prefix}.op{}", slot.0);
        if let Some(transaction) = &result.receipt {
            let commit = CommitResult::from_transaction(transaction.clone())?;
            let crate::visibility::CommitResult::Committed {
                transaction,
                visibility,
            } = commit;
            out.push(AliasReceipt {
                alias: label.clone(),
                transaction,
                visibility,
                repo: None,
            });
        }
        walk_entry(&label, &entry.op, result.value.as_ref(), out)?;
    }
    Ok(())
}
