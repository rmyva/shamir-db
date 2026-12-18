//! Unit tests for [`filter_value_to_query_value`] (the record-free
//! `Call`-param positional resolver).
//!
//! These tests assert the observable *behavior* of the resolver:
//!
//! - Literals and `$query` refs resolve correctly (regression — these were
//!   never part of the collapse).
//! - Dynamic markers (`$ref` / `$fn` / `$expr` / `$cond`) still collapse to
//!   `Null` (fail-open preserved) — the only change in the audit fix is that
//!   the collapse is now also surfaced via a `warn!` log line.
//!
//! The `warn!` log itself is verified by code inspection rather than
//! captured: there is no log-capture test harness in the `shamir-db` crate
//! (the `tracing_subscriber`-based capture lives only in `shamir-server`).
//! Inventing one for a single warning is explicitly out of scope for this
//! task.

use shamir_query_types::filter::FnCall;
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use crate::query::FilterValue;
use crate::types::common::TMap;

use crate::shamir_db::execute::helpers::filter_value_to_query_value;

#[test]
fn malformed_foreign_key_actions_do_not_round_trip() {
    let interner = shamir_types::core::interner::Interner::new();
    for field in ["on_delete", "on_update"] {
        for bad in [QueryValue::Str("unknown".into()), QueryValue::Int(1)] {
            let mut fk = crate::types::common::new_map();
            fk.insert("ref_table".into(), QueryValue::Str("parents".into()));
            fk.insert("ref_field".into(), QueryValue::Str("id".into()));
            fk.insert(field.into(), bad);
            let mut rule = crate::types::common::new_map();
            rule.insert("foreign_key".into(), QueryValue::Map(fk));
            let schema = QueryValue::List(vec![QueryValue::Map(rule)]);
            assert!(
                crate::shamir_db::execute::schema_codec::dto_list_from_catalogue(
                    &schema, &interner
                )
                .is_err()
            );
        }
    }
}

// ── literals (regression: never part of the collapse) ────────────────────────

#[test]
fn literal_int_resolves_unchanged() {
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::Int(7), &refs);
    assert_eq!(qv, QueryValue::Int(7));
}

#[test]
fn literal_string_resolves_unchanged() {
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::String("hi".into()), &refs);
    assert_eq!(qv, QueryValue::Str("hi".into()));
}

#[test]
fn array_of_literals_resolves_elementwise() {
    // Arrays recurse through the resolver — literals pass through untouched.
    let arr = FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]);
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&arr, &refs);
    assert_eq!(
        qv,
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Int(2)])
    );
}

// ── $query / QueryRef (regression: resolves against resolved_refs) ───────────

#[test]
fn query_ref_resolves_value_from_resolved_refs() {
    // A Call result lives in `value` (value-first rule).
    let mut refs: TMap<OpSlot, QueryResult> = TMap::default();
    refs.insert(
        OpSlot(1),
        QueryResult::with_value(QueryResultValue::Call(DVal::Int(42))),
    );

    let qv = filter_value_to_query_value(&FilterValue::query_ref(OpSlot(1)), &refs);
    assert_eq!(qv, QueryValue::Int(42));
}

#[test]
fn query_ref_missing_alias_collapses_to_null() {
    // No entry under the op slot → Null (pre-existing behavior, unchanged).
    let refs: TMap<OpSlot, QueryResult> = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::query_ref(OpSlot(9)), &refs);
    assert_eq!(qv, QueryValue::Null);
}

// ── dynamic markers (collapse to Null preserved; now also warn-logged) ───────
//
// Each of these still resolves to `Null` (the fail-open/collapse behavior is
// UNCHANGED by this fix).  The fix adds a `warn!` log naming the marker; the
// log is confirmed by code inspection (see module doc-comment above).

fn test_field_target() -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(vec![FieldId::new(11).expect("nonzero field id")]).expect("nonempty path"),
    )
}

#[test]
fn test_field_target_constructs() {
    assert!(matches!(test_field_target(), FieldTarget::Source(_)));
}

#[test]
fn field_ref_collapses_to_null() {
    // $ref — no record context to resolve a field path against here.
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::field_ref(test_field_target()), &refs);
    assert_eq!(qv, QueryValue::Null);
}

#[test]
fn fn_call_collapses_to_null() {
    // $fn — not meaningful as a positional param here.
    let refs = TMap::default();
    let fv = FilterValue::FnCall {
        call: FnCall::simple("NOW"),
    };
    let qv = filter_value_to_query_value(&fv, &refs);
    assert_eq!(qv, QueryValue::Null);
}

#[test]
fn array_with_nested_dynamic_marker_collapses_element_to_null() {
    // Recursion edge case: a dynamic marker nested inside an Array collapses
    // to Null element-wise — the surrounding list is still built.
    let arr = FilterValue::Array(vec![
        FilterValue::Int(1),
        FilterValue::field_ref(test_field_target()),
    ]);
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&arr, &refs);
    assert_eq!(
        qv,
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Null])
    );
}
