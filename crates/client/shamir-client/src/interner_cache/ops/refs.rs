//! `batch_has_refs`: whether a batch carries cross-query references.

use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::write::{DeleteOp, UpdateOp};

/// Finding 1.4: returns `true` if the batch carries any cross-query reference
/// that requires the server's INTERMEDIATE results to stay name-keyed — namely
/// a `$query` / `$param` [`FilterValue`] anywhere in a Read/Update/Delete
/// filter, or a sub-batch op (whose `bind` map and inner queries can carry
/// refs). Such batches used to skip the (now removed) id-encoding request; the
/// (`QueryRecord::IdBytes`) intermediates are opaque to path resolution.
///
/// Mirrors the TS client's `batchHasRefs`.
pub(crate) fn batch_has_refs(batch: &BatchRequest) -> bool {
    batch.queries.values().any(query_entry_has_refs)
}

/// `true` if a single [`QueryEntry`] carries a `$query`/`$param` ref —
/// either in its op (RV-CLIENT-5212ED16) or in its `when` guard, which is
/// evaluated against an empty synthetic record and can legally hold a
/// `$query` ref to an earlier alias's result. A ref-bearing guard resolves
/// missing data if that result was encoded as opaque IdBytes.
fn query_entry_has_refs(entry: &QueryEntry) -> bool {
    entry.when.as_ref().is_some_and(filter_has_refs) || op_has_refs(&entry.op)
}

/// `true` if a single [`BatchOp`] carries a `$query`/`$param` ref or a
/// sub-batch. Recurses into nested sub-batches.
fn op_has_refs(op: &BatchOp) -> bool {
    match op {
        BatchOp::Read(q) => q.r#where.as_ref().is_some_and(filter_has_refs),
        BatchOp::Update(UpdateOp { where_clause, .. }) => {
            where_clause.as_ref().is_some_and(filter_has_refs)
        }
        BatchOp::Delete(DeleteOp { where_clause, .. }) => filter_has_refs(where_clause),
        // A sub-batch always depends on server-side name-keyed intermediates
        // (its `bind` map + inner queries reference the outer scope), so treat
        // any sub-batch as ref-bearing unconditionally.
        BatchOp::Batch(_) => true,
        // A ForEach loop is data-dependent like a sub-batch: its `over`
        // expression can be a `$query` ref to an earlier alias (RV-CLIENT-
        // 5212ED16) and its body executes K times against name-keyed values.
        BatchOp::ForEach(fe) => {
            fv_has_refs(&fe.over) || fe.batch.queries.values().any(query_entry_has_refs)
        }
        _ => false,
    }
}

/// `true` if a filter tree contains a `$query`/`$param` [`FilterValue`].
fn filter_has_refs(f: &Filter) -> bool {
    match f {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => fv_has_refs(value),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => values.iter().any(fv_has_refs),
        Filter::Between { from, to, .. } => fv_has_refs(from) || fv_has_refs(to),
        Filter::And { filters } | Filter::Or { filters } => filters.iter().any(filter_has_refs),
        Filter::Not { filter } => filter_has_refs(filter),
        Filter::Computed {
            expr_args, value, ..
        } => {
            fv_has_refs(value)
                || expr_args
                    .as_ref()
                    .is_some_and(|args| args.iter().any(fv_has_refs))
        }
        // Value-vs-value comparison (RV-CLIENT-236DAD0A): both operands are
        // independently resolved via `$query`/`$param`/`$fn`/literal — the
        // ONLY comparison shape meaningful inside a `when` guard. Either
        // operand can carry a ref to an earlier alias's result.
        Filter::ValueCompare { left, right, .. } => fv_has_refs(left) || fv_has_refs(right),
        // Pattern / null / existence / index-accel operators carry no
        // FilterValue positions that can hold a $query / $param ref.
        _ => false,
    }
}

/// `true` if a [`FilterValue`] is (or recursively contains) a `$query` /
/// `$param` reference.
///
/// Recurses into `$fn`/`$expr`/`$cond` argument positions (found in @fl
/// review of task #497): `execute_with_touch` is a public API accepting an
/// arbitrary caller-built `BatchRequest` — `FilterValue::query_ref()` +
/// `FnCall::complex()`/`FilterExpr::new()`/`Cond::new()` are all public
/// builder constructors, so a caller can legally construct a
/// `$fn`/`$expr`/`$cond`-wrapped `$query`/`$param` ref. A flat (non-
/// recursing) check would silently reintroduce the finding-1.4 bug for that
/// shape. Mirrors the TS client's `hasQueryRef`, which recurses into every
/// nested object.
fn fv_has_refs(fv: &FilterValue) -> bool {
    match fv {
        FilterValue::QueryRef { .. } | FilterValue::Param { .. } => true,
        FilterValue::Array(items) => items.iter().any(fv_has_refs),
        FilterValue::FnCall { call } => call.args().iter().any(fv_has_refs),
        FilterValue::Expr { expr } => expr.args.iter().any(fv_has_refs),
        FilterValue::Cond { cond } => {
            filter_has_refs(&cond.condition)
                || fv_has_refs(&cond.then)
                || fv_has_refs(&cond.or_else)
        }
        _ => false,
    }
}
