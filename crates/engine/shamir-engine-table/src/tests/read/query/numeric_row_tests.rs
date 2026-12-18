//! Numeric row conversion under transaction-overlay field ids.
//!
//! A field interned INSIDE the current transaction gets a private overlay id
//! (`>= OVERLAY_ID_BASE`) that the repo interner does not know. The numeric
//! row conversion must resolve such spellings through the overlay forward
//! dictionary (`FilterContext::resolve_interner_id`), not fail closed —
//! otherwise a SELECT `*` / document projection over a tx-inserted record
//! with a brand-new field errors out instead of emitting the row.

use crate::read::numeric_row::{query_value_to_dval, query_value_to_dval_ctx};
use shamir_collections::THasher;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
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
