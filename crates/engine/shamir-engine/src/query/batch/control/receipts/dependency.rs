use std::cell::RefCell;
use std::future::Future;

use crate::query::batch::{BatchError, BatchOp, QueryEntry};
use crate::query::read::QueryResult;
use shamir_query_types::batch::{TransactionInfo, VisibilityState};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::write::DVal;

const PENDING_MARKER: &str = "visibility_dependency_pending";

tokio::task_local! {
    static PENDING: RefCell<Vec<(String, u64, u64)>>;
}

/// Request-owned, lazily allocated only on Pending. Shared by nested bodies
/// and loop iterations; no RefCell borrow survives a suspension point.
pub(in crate::query::batch) async fn scope<T>(future: impl Future<Output = T>) -> T {
    if PENDING.try_with(|_| ()).is_ok() {
        future.await
    } else {
        PENDING.scope(RefCell::new(Vec::new()), future).await
    }
}

pub(in crate::query::batch) fn record(repo: &str, receipt: &TransactionInfo) {
    if let Some((version, floor)) = position(receipt) {
        let _ = PENDING.try_with(|pending| {
            let mut pending = pending.borrow_mut();
            if let Some(saved) = pending.iter_mut().find(|saved| saved.0 == repo) {
                saved.1 = saved.1.max(version);
                saved.2 = saved.2.min(floor);
            } else {
                pending.push((repo.to_owned(), version, floor));
            }
        });
    }
}

pub(in crate::query::batch) fn required(entry: &QueryEntry) -> Option<(u64, u64)> {
    if !matches!(&entry.op, BatchOp::Read(_)) {
        return None;
    }
    let repo = &entry.op.table_ref()?.repo;
    PENDING
        .try_with(|pending| {
            pending
                .borrow()
                .iter()
                .find(|saved| &saved.0 == repo)
                .map(|saved| (saved.1, saved.2))
        })
        .ok()
        .flatten()
}

pub(in crate::query::batch) fn failure(result: &QueryResult) -> Option<(u64, u64)> {
    match result.value.as_ref()? {
        // Structured containers recurse into child operation results.
        QueryResultValue::SubBatch(children) => children.values().find_map(failure),
        QueryResultValue::Loop(iterations) => iterations
            .iter()
            .find_map(|iteration| iteration.values().find_map(failure)),
        // Wire-decoded results arrive as raw MessagePack until the request
        // resolves them; only a skipped result carries the pending marker,
        // and recognition applies to the result envelope itself — never to
        // marker-shaped data buried in a non-skipped payload. Nested child
        // results are scanned only by contextualizing each `QueryResult`
        // (SubBatch/Loop arms above), so each supplies its own `skipped`.
        QueryResultValue::Unresolved(value) if result.skipped => unresolved_failure(value),
        QueryResultValue::Unresolved(_) => None,
        // The internal pending marker is carried as a skipped Call DVal;
        // user-shaped non-skipped Call payloads are never receipts.
        QueryResultValue::Call(value) if result.skipped => marker_failure(value),
        QueryResultValue::Call(_) | QueryResultValue::Grant(_) => None,
        // Opaque raw payload: carries no navigable nested result, so no
        // failure marker can be read from it.
        QueryResultValue::UnresolvedRaw(_) => None,
    }
}

/// Exact carrier shape: [String(tag), Binary(16 = commit_version LE +
/// visible_through LE)]. Full u64 ranges survive via the fixed-width bytes.
fn marker_failure(value: &DVal) -> Option<(u64, u64)> {
    let DVal::Array(fields) = value else {
        return None;
    };
    if fields.len() != 2 {
        return None;
    }
    let DVal::String(tag) = &fields[0] else {
        return None;
    };
    if tag.as_str() != PENDING_MARKER {
        return None;
    }
    let DVal::Binary(bytes) = &fields[1] else {
        return None;
    };
    if bytes.len() != 16 {
        return None;
    }
    Some((
        u64::from_le_bytes(bytes[..8].try_into().ok()?),
        u64::from_le_bytes(bytes[8..].try_into().ok()?),
    ))
}

fn unresolved_failure(value: &rmpv::Value) -> Option<(u64, u64)> {
    match value {
        rmpv::Value::Array(values) => {
            // Wire-decoded skipped marker: the in-process carrier serializes
            // as a bare [String(tag), Binary(16)] array, so a pending marker
            // that survives a wire roundtrip arrives in exactly this shape.
            // Strict single-array contract: recognized only here, never
            // buried inside recursively traversed arrays.
            if let [tag, bytes] = values.as_slice() {
                if tag.as_str() == Some(PENDING_MARKER) {
                    if let rmpv::Value::Binary(bytes) = bytes {
                        if bytes.len() == 16 {
                            return Some((
                                u64::from_le_bytes(bytes[..8].try_into().ok()?),
                                u64::from_le_bytes(bytes[8..].try_into().ok()?),
                            ));
                        }
                    }
                }
            }
            None
        }
        // Named-map shapes are never a marker source: the pending marker
        // survives the wire only as the exact bare
        // [String(tag), Binary(16)] array above, recognized solely on a
        // `skipped` result envelope (`failure`'s guard). Map-shaped payload
        // data is not traversed because a child envelope's `skipped` flag
        // cannot be verified through a raw value here.
        _ => None,
    }
}

pub(in crate::query::batch) fn failure_result(
    position: (u64, u64),
) -> Result<QueryResult, BatchError> {
    // Approximate in-lane carrier: `VisibilityDependencyPending` has no
    // dedicated `QueryResultValue` variant, so the nearest typed variant
    // (`Call`) hosts a structured `DVal::Array` marker. Bytes preserve full
    // u64 versions without overflow; `skipped` distinguishes the marker
    // from user CALL payloads.
    let value = QueryResultValue::Call(DVal::Array(vec![
        DVal::String(PENDING_MARKER.to_owned()),
        DVal::Binary(
            position
                .0
                .to_le_bytes()
                .into_iter()
                .chain(position.1.to_le_bytes())
                .collect(),
        ),
    ]));
    Ok(QueryResult {
        skipped: true,
        ..QueryResult::with_value(value)
    })
}

pub(in crate::query::batch) fn has_receipt(result: &QueryResult) -> bool {
    result.receipt.is_some()
        || failure(result).is_some()
        || result.value.as_ref().is_some_and(has_nested_receipt)
}

fn has_nested_receipt(value: &QueryResultValue) -> bool {
    match value {
        QueryResultValue::SubBatch(children) => children.values().any(|child| {
            child.receipt.is_some() || child.value.as_ref().is_some_and(has_nested_receipt)
        }),
        QueryResultValue::Loop(iterations) => iterations.iter().any(|iteration| {
            iteration.values().any(|child| {
                child.receipt.is_some() || child.value.as_ref().is_some_and(has_nested_receipt)
            })
        }),
        QueryResultValue::Unresolved(value) => match value {
            rmpv::Value::Array(values) => values.iter().any(has_nested_unresolved),
            rmpv::Value::Map(aliases) => aliases.iter().map(|(_, value)| value).any(|value| {
                let rmpv::Value::Map(fields) = value else {
                    return false;
                };
                fields
                    .iter()
                    .any(|(key, _)| key.as_str() == Some("receipt"))
                    || named(fields, "value").is_some_and(has_nested_unresolved)
            }),
            _ => false,
        },
        QueryResultValue::Call(_) | QueryResultValue::Grant(_) => false,
        // Opaque raw payload: no navigable nested result, no receipt.
        QueryResultValue::UnresolvedRaw(_) => false,
    }
}

fn has_nested_unresolved(value: &rmpv::Value) -> bool {
    match value {
        rmpv::Value::Array(values) => values.iter().any(has_nested_unresolved),
        rmpv::Value::Map(aliases) => aliases.iter().map(|(_, value)| value).any(|value| {
            let rmpv::Value::Map(fields) = value else {
                return false;
            };
            fields
                .iter()
                .any(|(key, _)| key.as_str() == Some("receipt"))
                || named(fields, "value").is_some_and(has_nested_unresolved)
        }),
        _ => false,
    }
}

/// Nested receipts live in the existing container value, not a synthetic
/// top-level transaction. Inspect only result envelopes, never arbitrary rows.
pub(in crate::query::batch) fn pending(result: &QueryResult) -> Option<(u64, u64)> {
    result
        .receipt
        .as_ref()
        .and_then(position)
        .or_else(|| result.value.as_ref().and_then(nested))
}

fn position(receipt: &TransactionInfo) -> Option<(u64, u64)> {
    match receipt.visibility? {
        VisibilityState::Pending {
            visible_through, ..
        } => Some((receipt.commit_version?, visible_through)),
        VisibilityState::Visible => None,
    }
}

fn nested(value: &QueryResultValue) -> Option<(u64, u64)> {
    match value {
        QueryResultValue::SubBatch(children) => children.values().find_map(|child| {
            child
                .receipt
                .as_ref()
                .and_then(position)
                .or_else(|| child.value.as_ref().and_then(nested))
        }),
        QueryResultValue::Loop(iterations) => iterations.iter().find_map(|iteration| {
            iteration.values().find_map(|child| {
                child
                    .receipt
                    .as_ref()
                    .and_then(position)
                    .or_else(|| child.value.as_ref().and_then(nested))
            })
        }),
        QueryResultValue::Unresolved(value) => nested_unresolved(value),
        QueryResultValue::Call(_) | QueryResultValue::Grant(_) => None,
        // Opaque raw payload: no navigable nested result, no pending marker.
        QueryResultValue::UnresolvedRaw(_) => None,
    }
}

fn nested_unresolved(value: &rmpv::Value) -> Option<(u64, u64)> {
    match value {
        rmpv::Value::Array(iterations) => iterations.iter().find_map(nested_unresolved),
        rmpv::Value::Map(aliases) => aliases.iter().map(|(_, value)| value).find_map(|envelope| {
            let rmpv::Value::Map(fields) = envelope else {
                return None;
            };
            if let Some(rmpv::Value::Map(receipt)) = named(fields, "receipt") {
                if let Some(rmpv::Value::Map(visibility)) = named(receipt, "visibility") {
                    if matches!(
                        named(visibility, "state").and_then(rmpv::Value::as_str),
                        Some("pending")
                    ) {
                        return Some((
                            named(receipt, "commit_version").and_then(unsigned)?,
                            named(visibility, "visible_through").and_then(unsigned)?,
                        ));
                    }
                }
            }
            named(fields, "value").and_then(nested_unresolved)
        }),
        _ => None,
    }
}

fn named<'a>(fields: &'a [(rmpv::Value, rmpv::Value)], name: &str) -> Option<&'a rmpv::Value> {
    fields
        .iter()
        .find(|(key, _)| key.as_str() == Some(name))
        .map(|(_, value)| value)
}

fn unsigned(value: &rmpv::Value) -> Option<u64> {
    value.as_u64()
}
