use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::batch::{BatchLimits, TransactionStatus};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::types::common::{new_map_wc, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::{BatchError, QueryEntry};
use crate::query::filter::FilterContext;
use crate::query::read::QueryResult;

pub(in crate::query::batch) fn is_typed_refusal(error: &BatchError) -> bool {
    match error {
        BatchError::WalOutcomeUnknown { .. } => true,
        BatchError::QueryError {
            alias,
            message,
            code,
        } => {
            alias.is_empty()
                && match code.as_deref() {
                    Some("unknown_table") => message == "table is unavailable",
                    Some("server_busy") => true,
                    _ => false,
                }
        }
        _ => false,
    }
}

/// Keep transactional body outcomes explicit across nested wrappers. The
/// server classifies these by typed shape (empty alias / variant) and renders
/// fixed server-owned text inside reserved headroom; rebuilding them with a
/// container alias destroys that classification and lets a tiny client
/// `max_result_size` mask them as `result_too_large`.
pub(in crate::query::batch) fn transactional_body_outcome_error(
    alias: &str,
    info: &shamir_query_types::batch::TransactionInfo,
    committed_iterations: Option<usize>,
) -> Option<BatchError> {
    let fault_text =
        |fault: &WireFault| format!("fault {} ({})", fault.code.label(), fault.code as u64);
    match info.status {
        TransactionStatus::Aborted => {
            let reason = info
                .reason
                .as_ref()
                .map(fault_text)
                .unwrap_or_else(|| "transactional body aborted".to_owned());
            let code = info
                .abort_code
                .and_then(WireFaultCode::from_number)
                .map(|c| c.label())
                .unwrap_or("transaction_aborted")
                .to_owned();
            match committed_iterations {
                Some(n) if n > 0 => Some(BatchError::query_coded(
                    alias,
                    "transaction_aborted",
                    format!(
                        "{reason} (abort code {code}; {n} earlier iteration(s) committed and are not rolled back)"
                    ),
                )),
                None => Some(BatchError::query_coded(
                    alias,
                    "transaction_aborted",
                    format!("{reason} (abort code {code})"),
                )),
                _ => Some(BatchError::query_coded(
                    alias,
                    code.as_str(),
                    reason.as_str(),
                )),
            }
        }
        TransactionStatus::Indeterminate => Some(match info.commit_version {
            Some(commit_version) => BatchError::WalOutcomeUnknown {
                alias: alias.to_string(),
                commit_version,
            },
            None => BatchError::query_coded(
                alias,
                "wal_requires_reopen",
                info.reason
                    .as_ref()
                    .or(info.error.as_ref())
                    .map(fault_text)
                    .unwrap_or_else(|| "transactional body commit outcome is unknown".to_owned()),
            ),
        }),
        TransactionStatus::Committed if info.error.is_some() => Some(BatchError::query_coded(
            alias,
            "wal_durability",
            info.error
                .as_ref()
                .map(fault_text)
                .unwrap_or_else(|| "synced flush failed after commit".to_owned()),
        )),
        TransactionStatus::Committed => None,
    }
}

/// Absolute, server-enforced ceiling on `ForEach` iteration count —
/// independent of whatever a client-supplied `BatchLimits.max_iterations`
/// claims. Closes a DoS gap: `max_iterations` is entirely client-supplied
/// wire data (#666), so a client could otherwise set it to `usize::MAX`
/// and defeat the gate for a `ForEach` with a dynamic (non-literal-array)
/// `over` source, whose iteration count the plan-time `virtual_units`
/// check (`BatchPlanner::plan`) cannot see ahead of time.
pub(crate) const ABSOLUTE_MAX_FOR_EACH_ITERATIONS: usize = 100_000;

/// The effective `max_iterations` gate value for a `ForEach` body's
/// `limits` — the client-supplied value, clamped down to the server's
/// absolute ceiling (`ABSOLUTE_MAX_FOR_EACH_ITERATIONS`). A `min`, never a
/// replacement: a client-supplied value BELOW the ceiling is respected
/// unchanged (#653 behavior preserved), only a value AT OR ABOVE the
/// ceiling is clamped down (#666).
pub(crate) fn effective_max_iterations(limits: &BatchLimits) -> usize {
    limits.max_iterations.min(ABSOLUTE_MAX_FOR_EACH_ITERATIONS)
}

/// Build resolved_refs map containing only DataFlow-provenance dependencies.
///
/// `after`-only edges (`EdgeKind::Explicit`) are ordering hints, NOT data
/// access grants — they must NOT leak the referenced alias's result into
/// the dependent op's `FilterContext`. Only edges with a real `$query`
/// reference (`EdgeKind::DataFlow` or `EdgeKind::Both`) resolve to data.
pub(in crate::query::batch) fn build_resolved_refs(
    all_results: &TMap<OpSlot, QueryResult>,
    provenance: Option<&TMap<OpSlot, shamir_query_types::batch::EdgeKind>>,
) -> TMap<OpSlot, QueryResult> {
    let cap = provenance.map_or(0, |p| p.len());
    let mut refs = new_map_wc(cap);
    if let Some(provenance) = provenance {
        for (dep_slot, kind) in provenance {
            if !kind.is_data_flow() {
                continue;
            }
            if let Some(result) = all_results.get(dep_slot) {
                refs.insert(*dep_slot, result.clone());
            }
        }
    }
    refs
}

/// Build the "did not run" [`QueryResult`] for a skipped alias (Epic03/B,
/// #645) — own `when` evaluated `false`, or cascaded from a skipped
/// `DataFlow`/`Both`-provenance dependency (ADR Decision 2/4). Empty
/// records/stats/pagination/value/explain, `skipped: true` — recognizably
/// empty-but-explicit, distinct from "0 rows matched" (`skipped: false`,
/// `stats: Some(..)`) and from "filtered by `return_only`" (alias absent
/// from `results` entirely, unrelated to this flag).
pub(in crate::query::batch) fn skipped_query_result() -> QueryResult {
    QueryResult::skipped()
}

/// True if `alias`'s dependencies (per `provenance`) contain at least one
/// `DataFlow`/`Both`-provenance edge onto an already-skipped result in
/// `all_results`.
///
/// `Explicit`-only (`after`) edges do NOT cascade — pure ordering, no data
/// access, per Epic01/A's already-shipped invariant (see
/// `build_resolved_refs`'s doc comment above). Only edges that actually
/// grant data access propagate a skip: if `B` never observes `A`'s result
/// (a plain `after` edge), `B` running or not running is independent of
/// whether `A` ran.
fn has_skipped_data_flow_dep(
    all_results: &TMap<OpSlot, QueryResult>,
    provenance: Option<&TMap<OpSlot, shamir_query_types::batch::EdgeKind>>,
) -> bool {
    let Some(provenance) = provenance else {
        return false;
    };
    provenance.iter().any(|(dep_slot, kind)| {
        kind.is_data_flow() && all_results.get(dep_slot).is_some_and(|r| r.skipped)
    })
}

/// Decide whether `entry` should be skipped for this stage, and return the
/// skip result if so.
///
/// Precedence (documented decision — the ADR does not state this
/// explicitly, so Phase B fixes it here): **cascade wins over the entry's
/// own `when`.** If a real data dependency was skipped, the current op's
/// inputs are already missing/undefined (a `$query` ref onto a skipped
/// alias would resolve to nothing) — evaluating the op's own `when` against
/// an incomplete `resolved_refs` would be evaluating a condition over data
/// that was never produced, not a meaningful "did the branch's guard hold"
/// check. So cascade is checked FIRST and short-circuits before compiling
/// or evaluating `entry.when` at all.
pub(in crate::query::batch) fn resolve_skip(
    entry: &QueryEntry,
    all_results: &TMap<OpSlot, QueryResult>,
    provenance: Option<&TMap<OpSlot, shamir_query_types::batch::EdgeKind>>,
    resolved_refs: &TMap<OpSlot, QueryResult>,
    params: &TMap<u64, QueryValue>,
    scalars: ScalarResolver,
) -> bool {
    // Cascade: a genuine (DataFlow/Both) dependency was itself skipped.
    // Takes precedence over the entry's own `when` — see this function's
    // doc comment above for the rationale (undocumented in the ADR;
    // decided here since a skipped dependency means this op's inputs are
    // already missing, so evaluating its own `when` would be evaluating a
    // condition over data that was never produced).
    if has_skipped_data_flow_dep(all_results, provenance) {
        return true;
    }

    let Some(filter) = &entry.when else {
        return false;
    };

    // Evaluate `when` against an empty synthetic record via a scratch
    // interner — `when` has no per-row context (ADR Decision 1): only
    // `$query`/`$fn`/`$param`/literals are meaningful inside a `when`
    // filter (no `FieldRef` support needed/meaningful), and
    // `InnerValue::Null`'s `RecordRef` impl is exactly the "no field data"
    // record already used for sub-batch `bind` resolution (see
    // `QueryRunner::run`'s `dummy_record` below). A fresh `Interner::new()`
    // is correct here (not the table's real interner) for the same reason
    // the bind-resolution path uses one: any field path in `when` folds to
    // `FilterNode::True`/`False` regardless of which interner is used,
    // since no field ever actually resolves against a real record.
    let scratch = shamir_types::core::interner::Interner::new();
    let ctx = FilterContext::new(&scratch, resolved_refs)
        .with_scalars(scalars)
        .with_params(params);
    let node = crate::query::filter::compile_filter(filter, &scratch);
    !node.matches(&InnerValue::Null, &ctx)
}

pub(in crate::query::batch) fn skip_or_abort(
    entry: &QueryEntry,
    alias: &str,
    skipped: bool,
) -> Result<bool, BatchError> {
    if skipped && entry.abort_on_skip {
        return Err(BatchError::query_coded(
            alias,
            "skip_aborted",
            "entry skipped under abort_on_skip",
        ));
    }
    Ok(skipped)
}

/// Typed fault for a plan-stage abort: each stable batch-error code keeps a
/// one-to-one numeric `WireFaultCode`; unregistered failures use the fixed
/// safe `Internal` code (FK1 §15).
pub(in crate::query::batch) fn plan_abort_fault(error: &BatchError) -> WireFault {
    let code = match error.code() {
        Some("skip_aborted") => WireFaultCode::SkipAborted,
        Some("fk_restrict") => WireFaultCode::FkViolation,
        Some("call_in_tx_not_supported") | Some("nested_tx_not_supported") => {
            WireFaultCode::CallInTxNotSupported
        }
        Some("unique_violation") => WireFaultCode::UniqueViolation,
        Some("unbound_param") => WireFaultCode::UnboundParam,
        Some("access_denied") => WireFaultCode::AccessDenied,
        Some("wal_durability") => WireFaultCode::WalDurability,
        Some("wal_requires_reopen") => WireFaultCode::WalRequiresReopen,
        Some("wal_outcome_unknown") => WireFaultCode::WalOutcomeUnknown,
        Some("version_conflict") => WireFaultCode::VersionConflict,
        Some("tx_conflict") => WireFaultCode::TxConflict,
        // Stable request-shape refusals with no dedicated numeric code.
        Some("unknown_table") | Some("malformed_marker") | Some("validation") => {
            WireFaultCode::Validation
        }
        // Unregistered private failure: the fixed safe code.
        _ => WireFaultCode::Internal,
    };
    WireFault::code(code)
}
