//! #2724 — compiled numeric membership fast miss.
//!
//! When an all-literal membership set contains NO `Dec`/`Big` member, a
//! missed Int/F64 probe cannot be rescued by the exact-numeric linear
//! fallback, so the fallback scan must be skipped entirely (`has_dec_big`
//! precomputed at compile time). Sets that DO contain `Dec`/`Big` keep the
//! exact cross-variant fallback, and a `NaN` member never matches — the
//! behaviour is identical to the pre-#2724 code, only the wasted scans on
//! disjoint-integer misses are gone.
//!
//! The `exact_numeric_scans()` oracle (thread-local, `cfg(test)`-gated)
//! counts actual fallback-scan calls, so the tests below fail on the old
//! code, which scanned the set on every numeric miss.

use crate::query::filter::eval::compile_filter;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::filter_node::{exact_numeric_scans, reset_exact_numeric_scans};
use crate::query::filter::tests::eval_tests::shared::helpers::{empty_refs, fid, id_path};
use crate::query::filter::{Filter, FilterValue};
use crate::query::read::{QueryRecord, QueryResult};
use shamir_query_types::read::{FieldTarget, NavStep, OpSlot};
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::types::common::{new_map, new_set, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

/// Disjoint-integer `$in` over an all-Int literal set: a numeric miss must
/// NOT run the exact-numeric fallback scan (old code scanned all M members).
#[test]
fn inset_all_int_disjoint_miss_skips_exact_scan() {
    let interner = Interner::new();
    let mut map = new_map();
    let k = interner.touch_ind("n").unwrap().into_key();
    map.insert(k, InnerValue::Int(10_000));
    let record = InnerValue::Map(map);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["n"])),
        values: (0i64..32).map(FilterValue::Int).collect(),
    };
    let node = compile_filter(&filter, &interner);
    reset_exact_numeric_scans();
    assert!(
        !node.matches(&record, &ctx),
        "Int(10_000) must NOT match $in [0..32]"
    );
    assert_eq!(
        exact_numeric_scans(),
        0,
        "an all-Int set with no Dec/Big member must skip the exact-numeric fallback scan"
    );
}

/// Same shape as above but the set DOES contain a `Dec` member: the exact
/// fallback must still run on a miss (and still find nothing here), and a
/// cross-variant hit through `Dec` must still match — behaviour preserved.
#[test]
fn inset_with_dec_member_keeps_exact_fallback() {
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let mut values = new_set();
    values.insert(QueryValue::Int(1));
    values.insert(QueryValue::Dec(rust_decimal::Decimal::from(500)));
    let mut map = new_map();
    let k = interner.touch_ind("n").unwrap().into_key();
    map.insert(k.clone(), InnerValue::Int(999));
    let record = InnerValue::Map(map);

    let node = crate::query::filter::filter_node::FilterNode::InSet {
        field_path: [k.clone()].into_iter().collect(),
        values,
        negate: false,
        has_dec_big: true,
    };
    reset_exact_numeric_scans();
    assert!(
        !node.matches(&record, &ctx),
        "Int(999) must NOT match [1, Dec(500)]"
    );
    assert!(
        exact_numeric_scans() >= 1,
        "a set with a Dec member must still run the exact-numeric fallback on a miss"
    );

    // Cross-variant hit: Int(500) probe rescued by the Dec(500) member.
    let mut hit_map = new_map();
    hit_map.insert(k, InnerValue::Int(500));
    let hit_record = InnerValue::Map(hit_map);
    assert!(
        node.matches(&hit_record, &ctx),
        "Int(500) must match Dec(500) via the exact fallback"
    );
}

/// Mixed exact + NaN: a `NaN` member never matches anything (the ONE rule),
/// while exact Int/F64/Dec members keep matching through the fast probes.
#[test]
fn inset_mixed_nan_member_never_matches() {
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);
    let k = interner.touch_ind("n").unwrap().into_key();

    let mut values = new_set();
    values.insert(QueryValue::Int(1));
    values.insert(QueryValue::F64(f64::NAN));
    values.insert(QueryValue::Dec(rust_decimal::Decimal::from(2)));
    let make = |v: InnerValue| {
        let mut map = new_map();
        map.insert(k.clone(), v);
        InnerValue::Map(map)
    };

    let node = crate::query::filter::filter_node::FilterNode::InSet {
        field_path: [k.clone()].into_iter().collect(),
        values,
        negate: false,
        has_dec_big: true,
    };

    assert!(node.matches(&make(InnerValue::Int(1)), &ctx));
    assert!(node.matches(&make(InnerValue::Dec(rust_decimal::Decimal::from(2))), &ctx));
    assert!(
        !node.matches(&make(InnerValue::F64(f64::NAN)), &ctx),
        "NaN field matches nothing, even when NaN is a set member"
    );
}

#[test]
fn in_and_not_in_disjoint_integer_columns_skip_exact_scans() {
    for negate in [false, true] {
        let interner = Interner::new();
        let refs: TMap<OpSlot, QueryResult> = {
            let mut refs = new_map();
            refs.insert(
                OpSlot(0),
                QueryResult::records_only(vec![
                    QueryRecord::Direct(mpack!({
                        "id": 1,
                    })),
                    QueryRecord::Direct(mpack!({
                        "id": 2,
                    })),
                ]),
            );
            refs
        };
        let ctx = FilterContext::new(&interner, &refs);
        let value = FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "id"))],
        );
        let filter = if negate {
            Filter::NotIn {
                field: FieldTarget::Source(id_path(&interner, &["n"])),
                values: vec![value],
            }
        } else {
            Filter::In {
                field: FieldTarget::Source(id_path(&interner, &["n"])),
                values: vec![value],
            }
        };
        let node = compile_filter(&filter, &interner);
        for probe in [10_000, 20_000, 30_000] {
            let mut record_map = new_map();
            record_map.insert(
                interner.touch_ind("n").unwrap().into_key(),
                InnerValue::Int(probe),
            );
            let record = InnerValue::Map(record_map);
            reset_exact_numeric_scans();
            assert_eq!(node.matches(&record, &ctx), negate);
            assert_eq!(exact_numeric_scans(), 0);
        }
    }
}

/// `contains_any` with disjoint integer lists over an all-Int set: no
/// element matches, and the exact-numeric fallback must never run
/// (old code was L×M `numeric_eq_values` calls per record).
#[test]
fn contains_any_all_int_disjoint_miss_skips_exact_scan() {
    let interner = Interner::new();
    let mut map = new_map();
    let k = interner.touch_ind("tags").unwrap().into_key();
    map.insert(
        k,
        InnerValue::List(vec![
            InnerValue::Int(100),
            InnerValue::Int(200),
            InnerValue::Int(300),
        ]),
    );
    let record = InnerValue::Map(map);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAny {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: (0i64..16).map(FilterValue::Int).collect(),
    };
    let node = compile_filter(&filter, &interner);
    reset_exact_numeric_scans();
    assert!(
        !node.matches(&record, &ctx),
        "disjoint integer lists must NOT match $contains_any [0..16]"
    );
    assert_eq!(
        exact_numeric_scans(),
        0,
        "an all-Int set with no Dec/Big member must skip the exact-numeric fallback scan"
    );
}
