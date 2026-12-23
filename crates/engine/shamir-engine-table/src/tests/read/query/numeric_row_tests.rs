//! Numeric row conversion under transaction-overlay field ids.
//!
//! A field interned INSIDE the current transaction gets a private overlay id
//! (`>= OVERLAY_ID_BASE`) that the repo interner does not know. The numeric
//! row conversion must resolve such spellings through the overlay forward
//! dictionary (`FilterContext::resolve_interner_id`), not fail closed —
//! otherwise a SELECT `*` / document projection over a tx-inserted record
//! with a brand-new field errors out instead of emitting the row.

use crate::read::numeric_row::{query_value_to_dval, query_value_to_dval_ctx};
use crate::read::planning::read_planner::{encode_dval_for_sort, encode_query_value_for_sort};
use shamir_collections::THasher;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
use shamir_types::core::sort_codec;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

/// Overlay-interned spelling resolves to its overlay id in a map (fails
/// closed with a Validation error before the fix, because the repo interner
/// has no entry for the spelling).
#[test]
fn overlay_spelling_resolves_in_numeric_row_map() {
    let interner = Interner::new();
    let overlay: scc::HashMap<String, u64, THasher> = scc::HashMap::with_hasher(THasher::default());
    let id = shamir_tx::OVERLAY_ID_BASE;
    overlay
        .insert_sync("score".to_owned(), id)
        .expect("overlay insert");
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs).with_read_overlay(&overlay);

    let mut m = new_map();
    m.insert("score".to_owned(), QueryValue::Int(7));
    let qv = QueryValue::Map(m);

    let dval = query_value_to_dval_ctx(&qv, &ctx).expect("overlay field must resolve");
    match dval {
        DVal::Map(out) => {
            let key = FieldId::new(id).expect("nonzero overlay field id");
            assert_eq!(out.get(&key), Some(&DVal::Int(7)));
        }
        other => panic!("expected an id-keyed map, got {other:?}"),
    }
}

/// Without an overlay the same spelling still fails closed (no dynamic
/// interning on the read path) — the fix must not loosen that.
#[test]
fn unregistered_spelling_still_fails_closed() {
    let interner = Interner::new();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let mut m = new_map();
    m.insert("unknown".to_owned(), QueryValue::Int(1));
    let qv = QueryValue::Map(m);

    assert!(query_value_to_dval_ctx(&qv, &ctx).is_err());
    assert!(query_value_to_dval(&qv, &interner).is_err());
}

/// The stored form of an unsigned value above `i64::MAX` is
/// `QueryValue::Big` (decoded from the canonical `DVal::Uint` wire integer);
/// read-back must restore the canonical `DVal::Uint` instead of rejecting
/// it as unrepresentable. Values within the signed range stay `DVal::Int`
/// (the `DVal::Uint` invariant is `value > i64::MAX`).
#[test]
fn unsigned_big_reads_back_as_dval_uint() {
    let interner = Interner::new();
    let _ = interner.touch_ind("score").expect("intern score");

    let above_max = i64::MAX as u64 + 1;
    assert_eq!(
        query_value_to_dval(&QueryValue::from(above_max), &interner).expect("uint read-back"),
        DVal::Uint(above_max)
    );
    assert_eq!(
        query_value_to_dval(&QueryValue::from(u64::MAX), &interner).expect("uint read-back"),
        DVal::Uint(u64::MAX)
    );
    assert_eq!(
        query_value_to_dval(&QueryValue::from(i64::MAX as u64), &interner).expect("signed int"),
        DVal::Int(i64::MAX)
    );
    assert_eq!(
        query_value_to_dval(&QueryValue::from(-7i64), &interner).expect("negative signed int"),
        DVal::Int(-7)
    );

    let mut m = new_map();
    m.insert("score".to_owned(), QueryValue::from(u64::MAX));
    let dval = query_value_to_dval(&QueryValue::Map(m), &interner).expect("map read-back");
    let field = FieldId::new(interner.get_ind("score").expect("score interned").id())
        .expect("nonzero field id");
    match dval {
        DVal::Map(out) => assert_eq!(out.get(&field), Some(&DVal::Uint(u64::MAX))),
        other => panic!("expected an id-keyed map, got {other:?}"),
    }
}

/// `DVal::Uint` keyset seek values encode with the unsigned sort codec
/// (big-endian `u64`), so they sort after every signed `DVal::Int` and
/// among themselves in numeric order across the `i64::MAX` boundary.
#[test]
fn encode_dval_for_sort_orders_uint_after_int() {
    let first_uint = i64::MAX as u64 + 1;
    let negative = encode_dval_for_sort(&DVal::Int(-1)).expect("int encodes");
    let max_int = encode_dval_for_sort(&DVal::Int(i64::MAX)).expect("int encodes");
    let above = encode_dval_for_sort(&DVal::Uint(first_uint)).expect("uint encodes");
    let top = encode_dval_for_sort(&DVal::Uint(u64::MAX)).expect("uint encodes");

    assert!(negative < max_int, "signed neighbours keep numeric order");
    assert!(
        max_int < above,
        "first unsigned value above i64::MAX sorts after i64::MAX"
    );
    assert!(above < top, "unsigned values compare as u64");

    let mut expected = Vec::new();
    sort_codec::encode_u64(&mut expected, first_uint);
    assert_eq!(above, expected, "canonical unsigned sort encoding");
}

/// QueryValue::Big above i64::MAX encodes with the same unsigned sort codec
/// as DVal::Uint, so it sorts after every signed Int.
#[test]
fn encode_query_value_for_sort_big_matches_uint_codec() {
    let big = encode_query_value_for_sort(&QueryValue::from(u64::MAX)).expect("big encodes");
    let uint = encode_dval_for_sort(&DVal::Uint(u64::MAX)).expect("uint encodes");
    assert_eq!(big, uint, "unsigned Big must match the u64 sort encoding");

    let max_int = encode_query_value_for_sort(&QueryValue::Int(i64::MAX)).expect("int encodes");
    assert!(
        max_int < big,
        "signed i64::MAX must sort before unsigned Big"
    );
}
