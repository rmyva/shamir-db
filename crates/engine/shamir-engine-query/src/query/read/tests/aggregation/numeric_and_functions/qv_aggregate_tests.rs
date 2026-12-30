//! Aggregate-pipeline QueryValue assertions (former
//! `qv_postprocess_tests.rs`, Stage E).

use std::sync::atomic::{AtomicU64, Ordering};

use rust_decimal::Decimal;
use shamir_funclib::scalar_resolver::ScalarResolver;

use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::read_budget::ReadByteMeter;

use crate::query::read::order::{apply_order_by_qv, apply_order_by_topk};
use crate::query::read::tests::query_results::select_order_page::helpers::{
    empty_slot_keys, field_path, to_bytes_records,
};
use crate::query::read::tests::query_results::select_order_page::helpers::{
    order_asc, order_desc, sel_agg, sel_count_all, sel_field,
};
use crate::query::read::tests::query_results::select_order_page::qv_order_tests::qv_map;
use crate::query::read::tests::query_results::select_order_page::qv_select_tests::{
    intern, make_test_records,
};
use crate::query::read::{
    aggregation::accumulator::AggAccum, apply_aggregate_all, apply_group_by, AggFunc,
    AggregateField, GroupBy, OrderBy, OrderByItem, OrderDirection, Select,
};
use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::{FieldTarget, OutputSlot};
use shamir_storage::error::DbError;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

// ── Stage E: aggregate pipeline QueryValue assertions ───────────────────────

#[test]
fn aggregate_group_by_all_funcs() {
    // GROUP BY city + SUM/AVG/MIN/MAX/COUNT on age, score.
    let interner = Interner::default();
    let records = make_test_records(&interner);
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![
            sel_field(intern(&interner, "city"), 101),
            sel_count_all(103),
            sel_agg(AggFunc::Sum, intern(&interner, "age"), 106),
            sel_agg(AggFunc::Avg, intern(&interner, "age"), 107),
            sel_agg(AggFunc::Min, intern(&interner, "age"), 108),
            sel_agg(AggFunc::Max, intern(&interner, "age"), 109),
            sel_agg(AggFunc::Sum, intern(&interner, "score"), 110),
            sel_agg(AggFunc::Avg, intern(&interner, "score"), 111),
        ],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .unwrap();

    // Groups sorted alphabetically: LA, NYC.
    assert_eq!(result.len(), 2);
    assert_eq!(result[0]["city"], QueryValue::Str("LA".into()));
    assert_eq!(result[0]["count"], QueryValue::Int(2));
    assert_eq!(result[0]["sum_age"], QueryValue::Int(50));
    assert_eq!(result[0]["avg_age"], QueryValue::F64(25.0));
    assert_eq!(result[0]["min_age"], QueryValue::Int(25));
    assert_eq!(result[0]["max_age"], QueryValue::Int(25));
    assert_eq!(result[1]["city"], QueryValue::Str("NYC".into()));
    assert_eq!(result[1]["count"], QueryValue::Int(2));
    assert_eq!(result[1]["sum_age"], QueryValue::Int(65));
    assert_eq!(result[1]["avg_age"], QueryValue::F64(32.5));
    assert_eq!(result[1]["min_age"], QueryValue::Int(30));
    assert_eq!(result[1]["max_age"], QueryValue::Int(35));
}

#[test]
fn aggregate_sum_float_serialisation() {
    // Sum of floats must produce F64 that serialises identically via msgpack.
    // Total score = 1.5+2.5+3.5+0.5 = 8.0.
    let interner = Interner::default();
    let records = make_test_records(&interner);

    let select = Select {
        items: vec![sel_agg(AggFunc::Sum, intern(&interner, "score"), 112)],
        distinct: false,
    };

    let result = apply_aggregate_all(
        &to_bytes_records(&records),
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result.len(), 1);

    let qv_bytes = rmp_serde::to_vec_named(&result[0]).unwrap();

    let total = 1.5 + 2.5 + 3.5 + 0.5; // = 8.0
                                       // Derived label of a field SUM: func + "_" + field spelling.
    let expected_map = QueryValue::Map({
        let mut m = new_map_wc(1);
        m.insert("sum_score".to_string(), QueryValue::F64(total));
        m
    });
    let expected_bytes = rmp_serde::to_vec_named(&expected_map).unwrap();

    assert_eq!(
        qv_bytes, expected_bytes,
        "Sum(float) F64 msgpack serialisation must match expected"
    );
}

#[test]
fn aggregate_having_filters_correctly() {
    // GROUP BY city + HAVING sum_age > 55 should keep only NYC (sum=65).
    let interner = Interner::default();
    let records = make_test_records(&interner);
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        output_slots: vec![OutputSlot(0)],
        having: Some(Filter::ValueCompare {
            left: FilterValue::FieldRef {
                path: FieldTarget::Output(OutputSlot(1)),
            },
            cmp: ValueCompareOp::Gt,
            right: FilterValue::Int(55),
        }),
    };
    let select = Select {
        items: vec![
            sel_field(intern(&interner, "city"), 0),
            sel_agg(AggFunc::Sum, intern(&interner, "age"), 1),
        ],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .unwrap();

    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["city"], QueryValue::Str("NYC".into()));
    assert_eq!(result[0]["sum_age"], QueryValue::Int(65));
}

#[test]
fn topk_matches_full_sort_for_identity_without_ids_then_x() {
    let interner = Interner::default();
    let identity_then_x = OrderBy::new([
        OrderByItem {
            field: FieldTarget::RecordIdentity,
            direction: OrderDirection::Asc,
            nulls: None,
        },
        OrderByItem::asc(FieldTarget::Source(field_path(&interner, &["x"]))),
    ]);
    let values = [2, 1]
        .into_iter()
        .map(|x| {
            let mut row = new_map_wc(1);
            row.insert("x".to_string(), QueryValue::Int(x));
            QueryValue::Map(row)
        })
        .collect::<Vec<_>>();

    let mut expected = values.clone();
    apply_order_by_qv(
        &mut expected,
        &identity_then_x,
        &interner,
        &empty_slot_keys(),
    );
    let actual = apply_order_by_topk(
        values,
        &identity_then_x,
        &interner,
        &empty_slot_keys(),
        0,
        2,
    );
    assert_eq!(
        rmp_serde::to_vec_named(&expected).unwrap(),
        rmp_serde::to_vec_named(&actual).unwrap()
    );
}

#[test]
fn topk_empty_order_matches_full_sort() {
    let interner = Interner::default();
    let order = OrderBy::new([]);
    let original = vec![QueryValue::Int(2), QueryValue::Int(1), QueryValue::Int(3)];
    let mut expected = original.clone();
    apply_order_by_qv(&mut expected, &order, &interner, &empty_slot_keys());
    let expected = expected.into_iter().skip(1).take(1).collect::<Vec<_>>();
    let actual = apply_order_by_topk(original, &order, &interner, &empty_slot_keys(), 1, 1);
    assert_eq!(expected, actual);
}

#[test]
fn grouped_avg_byte_meter_delta_is_per_group_and_refuses_limit() {
    struct Meter {
        bytes: AtomicU64,
        limit: u64,
    }

    impl ReadByteMeter for Meter {
        fn charge(&self, bytes: u64) -> Result<(), DbError> {
            let actual = self.bytes.load(Ordering::Relaxed).saturating_add(bytes);
            if actual > self.limit {
                return Err(DbError::Validation(format!(
                    "result_too_large: ResultBytes actual={actual} max={}",
                    self.limit
                )));
            }
            self.bytes.store(actual, Ordering::Relaxed);
            Ok(())
        }

        fn charge_record(&self, _record: &crate::query::read::QueryRecord) -> Result<(), DbError> {
            Ok(())
        }

        fn credit_survivors(&self, _records: &[crate::query::read::QueryRecord]) {}
    }

    let interner = Interner::default();
    let refs = new_map();
    let make_records = |groups: &[(i64, i64)]| {
        groups
            .iter()
            .map(|(group, value)| {
                let mut row = new_map();
                row.insert(
                    InternerKey::new(intern(&interner, "group")),
                    InnerValue::Int(*group),
                );
                row.insert(
                    InternerKey::new(intern(&interner, "value")),
                    InnerValue::Int(*value),
                );
                (RecordId::new(), InnerValue::Map(row).to_bytes().unwrap())
            })
            .collect::<Vec<_>>()
    };
    let group = GroupBy {
        fields: vec![field_path(&interner, &["group"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![sel_agg(AggFunc::Avg, intern(&interner, "value"), 1)],
        distinct: false,
    };
    let charge = |groups: &[(i64, i64)]| {
        let meter = Meter {
            bytes: AtomicU64::new(0),
            limit: u64::MAX,
        };
        let ctx = FilterContext::new(&interner, &refs).with_row_byte_meter(Some(&meter));
        apply_group_by(&make_records(groups), &group, &select, &interner, &ctx).unwrap();
        meter.bytes.load(Ordering::Relaxed)
    };

    let one_group = charge(&[(1, 2)]);
    let count_select = Select {
        items: vec![sel_agg(AggFunc::Count, intern(&interner, "value"), 1)],
        distinct: false,
    };
    let count_charge = |groups: &[(i64, i64)]| {
        let meter = Meter {
            bytes: AtomicU64::new(0),
            limit: u64::MAX,
        };
        let ctx = FilterContext::new(&interner, &refs).with_row_byte_meter(Some(&meter));
        apply_group_by(
            &make_records(groups),
            &group,
            &count_select,
            &interner,
            &ctx,
        )
        .unwrap();
        meter.bytes.load(Ordering::Relaxed)
    };
    assert_eq!(one_group - count_charge(&[(1, 2)]), 224);
    assert_eq!(one_group, charge(&[(1, 2), (1, 4), (1, 6)]));
    let two_groups = charge(&[(1, 2), (2, 4)]);
    assert_eq!(two_groups - count_charge(&[(1, 2), (2, 4)]), 448);

    let limited = Meter {
        bytes: AtomicU64::new(0),
        limit: count_charge(&[(1, 2)]) + 223,
    };
    let ctx = FilterContext::new(&interner, &refs).with_row_byte_meter(Some(&limited));
    let error =
        apply_group_by(&make_records(&[(1, 2)]), &group, &select, &interner, &ctx).unwrap_err();
    assert!(matches!(error, DbError::Validation(message) if message.contains("result_too_large")));
}

#[test]
fn aggregate_avg_float_serialisation() {
    // Avg produces F64 — must serialise identically via msgpack.
    // avg(score) = (1.5+2.5+3.5+0.5)/4 = 2.0
    let interner = Interner::default();
    let records = make_test_records(&interner);

    let select = Select {
        items: vec![sel_agg(AggFunc::Avg, intern(&interner, "score"), 114)],
        distinct: false,
    };

    let result = apply_aggregate_all(
        &to_bytes_records(&records),
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result.len(), 1);

    let qv_bytes = rmp_serde::to_vec_named(&result[0]).unwrap();

    let avg = (1.5 + 2.5 + 3.5 + 0.5) / 4.0; // = 2.0
    let expected_map = QueryValue::Map({
        let mut m = new_map_wc(1);
        m.insert("avg_score".to_string(), QueryValue::F64(avg));
        m
    });
    let expected_bytes = rmp_serde::to_vec_named(&expected_map).unwrap();

    assert_eq!(
        qv_bytes, expected_bytes,
        "Avg F64 msgpack serialisation must match expected"
    );
}

#[test]
fn aggregate_count_as_int() {
    // Count produces Int(i64) — must serialise identically via msgpack.
    let interner = Interner::default();
    let records = make_test_records(&interner);

    let select = Select {
        items: vec![sel_count_all(104)],
        distinct: false,
    };

    let result = apply_aggregate_all(
        &to_bytes_records(&records),
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    let qv_bytes = rmp_serde::to_vec_named(&result[0]).unwrap();

    let expected_map = QueryValue::Map({
        let mut m = new_map_wc(1);
        m.insert("count".to_string(), QueryValue::Int(4));
        m
    });
    let expected_bytes = rmp_serde::to_vec_named(&expected_map).unwrap();

    assert_eq!(
        qv_bytes, expected_bytes,
        "Count msgpack serialisation must match expected"
    );
}

#[test]
fn aggregate_all_no_group() {
    // apply_aggregate_all: SUM + AVG + MIN + MAX + COUNT without GROUP BY.
    let interner = Interner::default();
    let records = make_test_records(&interner);

    let select = Select {
        items: vec![
            sel_count_all(105),
            sel_agg(AggFunc::Sum, intern(&interner, "age"), 115),
            sel_agg(AggFunc::Avg, intern(&interner, "age"), 116),
            sel_agg(AggFunc::Min, intern(&interner, "age"), 117),
            sel_agg(AggFunc::Max, intern(&interner, "age"), 118),
        ],
        distinct: false,
    };

    let result = apply_aggregate_all(
        &to_bytes_records(&records),
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();

    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["count"], QueryValue::Int(4));
    assert_eq!(result[0]["sum_age"], QueryValue::Int(115));
    // avg_age = 115/4 = 28.75
    assert_eq!(result[0]["avg_age"], QueryValue::F64(28.75));
    assert_eq!(result[0]["min_age"], QueryValue::Int(25));
    assert_eq!(result[0]["max_age"], QueryValue::Int(35));
}

// ── Top-K correctness fuzz ─────────────────────────────────────────────────

/// Verify that `apply_order_by_topk` produces byte-identical results to
/// `apply_order_by_qv` + skip/take for random data, both ASC and DESC.
#[test]
fn apply_order_by_topk_byte_identical() {
    let k = 10usize;
    let n = 1000usize;

    // Build 1000 random-ish records: {v: i64, name: String}
    let mut records: Vec<QueryValue> = Vec::with_capacity(n);
    for i in 0..n {
        let mut m = new_map_wc(2);
        // Deterministic pseudo-random value
        let v = ((i as i64).wrapping_mul(0x5DEECE66D) ^ (i as i64 * 37)) % 500;
        let name = format!("rec_{:04x}", i);
        m.insert("v".to_string(), QueryValue::Int(v));
        m.insert("name".to_string(), QueryValue::Str(name));
        records.push(QueryValue::Map(m));
    }

    // Test both ASC and DESC
    let interner = Interner::default();
    for direction in [OrderDirection::Asc, OrderDirection::Desc] {
        let order = OrderBy {
            items: vec![OrderByItem {
                field: shamir_query_types::read::FieldTarget::Source(field_path(&interner, &["v"])),
                direction,
                nulls: None,
            }],
        };

        // Reference: full sort + skip/take
        let mut full_sorted = records.clone();
        apply_order_by_qv(&mut full_sorted, &order, &interner, &empty_slot_keys());
        let expected: Vec<QueryValue> = full_sorted.into_iter().take(k).collect();

        // Top-K path
        let topk_result =
            apply_order_by_topk(records.clone(), &order, &interner, &empty_slot_keys(), 0, k);

        // Byte-identical comparison via msgpack serialisation
        let expected_bytes = rmp_serde::to_vec_named(&expected).unwrap();
        let topk_bytes = rmp_serde::to_vec_named(&topk_result).unwrap();

        assert_eq!(
            expected_bytes, topk_bytes,
            "topk result must be byte-identical to full-sort+truncate ({direction:?})"
        );
    }

    // Test with skip > 0
    let order = order_asc(&interner, "v");
    let skip = 5usize;
    let take = 10usize;

    let mut full_sorted = records.clone();
    apply_order_by_qv(&mut full_sorted, &order, &interner, &empty_slot_keys());
    let expected: Vec<QueryValue> = full_sorted.into_iter().skip(skip).take(take).collect();

    let topk_result = apply_order_by_topk(
        records.clone(),
        &order,
        &interner,
        &empty_slot_keys(),
        skip,
        take,
    );

    let expected_bytes = rmp_serde::to_vec_named(&expected).unwrap();
    let topk_bytes = rmp_serde::to_vec_named(&topk_result).unwrap();

    assert_eq!(
        expected_bytes, topk_bytes,
        "topk with skip must be byte-identical to full-sort+skip+take"
    );
}

// ============================================================================
// Dec aggregate + ORDER BY regression coverage (the "Dec blind spot" fix)
// ============================================================================

/// Build a record: `{ name: Str, price: Dec }` — a genuine in-memory Dec
/// field. `scalar_at` returns `None` for this (no `ScalarRef::Dec` variant),
/// so Sum/Avg/Min/Max must use the `materialize_at` fallback.
///
/// NOTE: Dec does not survive the msgpack round-trip (it serialises as a
/// string and deserialises as `Str`), so these records are fed to `AggAccum`
/// directly as in-memory `InnerValue` rather than through `to_bytes_records`.
fn make_dec_record(interner: &Interner, name: &str, price: Decimal) -> InnerValue {
    let mut map = new_map();
    map.insert(
        InternerKey::new(intern(interner, "name")),
        InnerValue::Str(name.into()),
    );
    map.insert(
        InternerKey::new(intern(interner, "price")),
        InnerValue::Dec(price),
    );
    InnerValue::Map(map)
}

fn make_dec_test_records(interner: &Interner) -> Vec<InnerValue> {
    // Non-monotonic insertion order: 9.5, 10.5, 2.0, 2.0.
    vec![
        make_dec_record(interner, "A", "9.5".parse().unwrap()),
        make_dec_record(interner, "B", "10.5".parse().unwrap()),
        make_dec_record(interner, "C", "2.0".parse().unwrap()),
        make_dec_record(interner, "D", "2.0".parse().unwrap()),
    ]
}

/// `sum(price)` over a Dec column: 9.5 + 10.5 + 2.0 + 2.0 = 24.0. Before the
/// fix, Sum silently skipped every Dec row (`scalar_at` → None, no fallback)
/// and returned `Int(0)`.
#[test]
fn aggregate_sum_over_dec_column() {
    let interner = Interner::default();
    let records = make_dec_test_records(&interner);
    let field = AggregateField::Field(field_path(&interner, &["price"]));
    let mut acc = AggAccum::new(AggFunc::Sum, &field);
    for rec in &records {
        acc.step(rec);
    }
    // Dec values flow into the f64 lane via the materialize fallback.
    assert_eq!(acc.finish(&interner), QueryValue::F64(24.0));
}

/// `avg(price)` over a Dec column: 24.0 / 4 = 6.0. Before the fix, Avg
/// returned `Null` (count stayed 0).
#[test]
fn aggregate_avg_over_dec_column() {
    let interner = Interner::default();
    let records = make_dec_test_records(&interner);
    let field = AggregateField::Field(field_path(&interner, &["price"]));
    let mut acc = AggAccum::new(AggFunc::Avg, &field);
    for rec in &records {
        acc.step(rec);
    }
    assert_eq!(acc.finish(&interner), QueryValue::F64(6.0));
}

/// `min(price)` over a Dec column: inserted in order [9.5, 10.5, 2.0, 2.0] —
/// the true min is 2.0 (not whichever row was scanned first). This proves the
/// existing Min container fallback now correctly compares Dec-vs-Dec once
/// `compare_values` has the new Dec arms.
#[test]
fn aggregate_min_over_dec_column() {
    let interner = Interner::default();
    let records = make_dec_test_records(&interner);
    let field = AggregateField::Field(field_path(&interner, &["price"]));
    let mut acc = AggAccum::new(AggFunc::Min, &field);
    for rec in &records {
        acc.step(rec);
    }
    assert_eq!(
        acc.finish(&interner),
        QueryValue::Dec("2.0".parse().unwrap())
    );
}

/// `max(price)` over a Dec column: true max is 10.5 (not the first row 9.5).
#[test]
fn aggregate_max_over_dec_column() {
    let interner = Interner::default();
    let records = make_dec_test_records(&interner);
    let field = AggregateField::Field(field_path(&interner, &["price"]));
    let mut acc = AggAccum::new(AggFunc::Max, &field);
    for rec in &records {
        acc.step(rec);
    }
    assert_eq!(
        acc.finish(&interner),
        QueryValue::Dec("10.5".parse().unwrap())
    );
}

/// ORDER BY over a Dec column: [9.5, 10.5, 2.0] must sort numerically as
/// [2.0, 9.5, 10.5], NOT lexicographically as ["10.5", "2.0", "9.5"].
#[test]
fn order_by_dec_numeric_not_lexicographic() {
    let mut qvs = vec![
        qv_map(&[("v", QueryValue::Dec("9.5".parse().unwrap()))]),
        qv_map(&[("v", QueryValue::Dec("10.5".parse().unwrap()))]),
        qv_map(&[("v", QueryValue::Dec("2.0".parse().unwrap()))]),
    ];

    let interner = Interner::default();
    apply_order_by_qv(
        &mut qvs,
        &order_asc(&interner, "v"),
        &interner,
        &empty_slot_keys(),
    );

    // Numeric ascending: 2.0, 9.5, 10.5.
    assert_eq!(qvs[0]["v"], QueryValue::Dec("2.0".parse().unwrap()));
    assert_eq!(qvs[1]["v"], QueryValue::Dec("9.5".parse().unwrap()));
    assert_eq!(qvs[2]["v"], QueryValue::Dec("10.5".parse().unwrap()));
}

/// ORDER BY DESC over Dec: [9.5, 10.5, 2.0] → [10.5, 9.5, 2.0].
#[test]
fn order_by_dec_desc() {
    let mut qvs = vec![
        qv_map(&[("v", QueryValue::Dec("9.5".parse().unwrap()))]),
        qv_map(&[("v", QueryValue::Dec("10.5".parse().unwrap()))]),
        qv_map(&[("v", QueryValue::Dec("2.0".parse().unwrap()))]),
    ];

    let interner = Interner::default();
    apply_order_by_qv(
        &mut qvs,
        &order_desc(&interner, "v"),
        &interner,
        &empty_slot_keys(),
    );

    assert_eq!(qvs[0]["v"], QueryValue::Dec("10.5".parse().unwrap()));
    assert_eq!(qvs[1]["v"], QueryValue::Dec("9.5".parse().unwrap()));
    assert_eq!(qvs[2]["v"], QueryValue::Dec("2.0".parse().unwrap()));
}

/// Cross-type ORDER BY: a mix of Dec, Int, and F64 values in the same sort
/// key position — they must compare numerically against each other, not fall
/// to the `_ => Equal` arbitrary-order arm.
#[test]
fn order_by_cross_type_dec_int_f64() {
    let mut qvs = vec![
        qv_map(&[("v", QueryValue::Dec("9.5".parse().unwrap()))]),
        qv_map(&[("v", QueryValue::Int(2))]),
        qv_map(&[("v", QueryValue::F64(10.5))]),
        qv_map(&[("v", QueryValue::Dec("5.0".parse().unwrap()))]),
    ];

    let interner = Interner::default();
    apply_order_by_qv(
        &mut qvs,
        &order_asc(&interner, "v"),
        &interner,
        &empty_slot_keys(),
    );

    // Numeric ascending: Int(2), Dec(5.0), Dec(9.5), F64(10.5).
    assert_eq!(qvs[0]["v"], QueryValue::Int(2));
    assert_eq!(qvs[1]["v"], QueryValue::Dec("5.0".parse().unwrap()));
    assert_eq!(qvs[2]["v"], QueryValue::Dec("9.5".parse().unwrap()));
    assert_eq!(qvs[3]["v"], QueryValue::F64(10.5));
}

/// FG-1/FG-6: `compare_values` (the engine-level comparison helper used by
/// `FilterNode::ValueCompare`, aggregate Min/Max, etc.) has explicit
/// `Big`↔`Int` arms that use the f64 fallback. This test confirms a
/// collection containing BOTH ordinary `Int` values and promoted `Big`
/// values compares correctly relative to each other via `compare_values`.
#[test]
fn order_by_mixed_int_and_big_compare_values_works() {
    use crate::query::filter::eval::compare_values;
    use num_bigint::BigInt;
    use std::cmp::Ordering;

    let int_small = QueryValue::Int(50);
    let int_large = QueryValue::Int(100);
    let big_overflow = QueryValue::Big(BigInt::from(i64::MAX as u64 + 1));
    let big_max = QueryValue::Big(BigInt::from(u64::MAX));

    // Int vs Int — exact.
    assert_eq!(compare_values(&int_small, &int_large), Some(Ordering::Less));

    // Int vs Big — f64 fallback. Int(50) << Big(i64::MAX+1 ≈ 9.2e18).
    assert_eq!(
        compare_values(&int_small, &big_overflow),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_values(&int_large, &big_overflow),
        Some(Ordering::Less)
    );

    // Big vs Big — f64 fallback. i64::MAX+1 ≈ 9.2e18 < u64::MAX ≈ 1.8e19.
    assert_eq!(
        compare_values(&big_overflow, &big_max),
        Some(Ordering::Less)
    );

    // Symmetry.
    assert_eq!(
        compare_values(&big_overflow, &int_small),
        Some(Ordering::Greater)
    );
    assert_eq!(
        compare_values(&big_max, &big_overflow),
        Some(Ordering::Greater)
    );
}

/// FG-6 fix: the ORDER BY path (`apply_order_by_qv`) now has an
/// `I64`/`F64`/`Dec`↔`Big` cross-type arm in `QvSortKey` (mirroring
/// `compare_values`'s existing arms), so mixed Int+Big rows sort NUMERICALLY
/// instead of falling to the `_ => Equal` arbitrary-order arm that preserved
/// insertion order. Exercises the real `apply_order_by_qv` entry point (not
/// just the comparator function directly).
#[test]
fn order_by_mixed_int_and_big_sorts_numerically() {
    use num_bigint::BigInt;

    // Insertion order is deliberately NOT sorted, so a no-op "_ => Equal"
    // comparator would leave it unchanged.
    let mut qvs = vec![
        qv_map(&[("v", QueryValue::Big(BigInt::from(u64::MAX)))]), // ~1.8e19
        qv_map(&[("v", QueryValue::Int(100))]),
        qv_map(&[(
            "v",
            QueryValue::Big(BigInt::from(i64::MAX as u64 + 1)), // ~9.2e18
        )]),
        qv_map(&[("v", QueryValue::Int(50))]),
    ];

    let interner = Interner::default();
    apply_order_by_qv(
        &mut qvs,
        &order_asc(&interner, "v"),
        &interner,
        &empty_slot_keys(),
    );

    // Numeric ascending: Int(50) < Int(100) < Big(i64::MAX+1) < Big(u64::MAX).
    assert_eq!(qvs[0]["v"], QueryValue::Int(50));
    assert_eq!(qvs[1]["v"], QueryValue::Int(100));
    assert_eq!(
        qvs[2]["v"],
        QueryValue::Big(BigInt::from(i64::MAX as u64 + 1))
    );
    assert_eq!(qvs[3]["v"], QueryValue::Big(BigInt::from(u64::MAX)));
}

/// FG-6: DESC direction + Big/Big exact comparison (not just cross-type
/// against Int) — two Big values that are close in magnitude but not equal
/// must still sort correctly (BigInt: Ord is exact, like the cross-type arms).
#[test]
fn order_by_big_vs_big_desc_exact() {
    use num_bigint::BigInt;

    let huge = BigInt::from(u64::MAX) * BigInt::from(1_000_000);
    let bigger = &huge + BigInt::from(1);

    let mut qvs = vec![
        qv_map(&[("v", QueryValue::Big(bigger.clone()))]),
        qv_map(&[("v", QueryValue::Big(huge.clone()))]),
    ];

    let interner = Interner::default();
    apply_order_by_qv(
        &mut qvs,
        &order_desc(&interner, "v"),
        &interner,
        &empty_slot_keys(),
    );

    assert_eq!(qvs[0]["v"], QueryValue::Big(bigger));
    assert_eq!(qvs[1]["v"], QueryValue::Big(huge));
}

/// The neighbours across the `i64` boundary stay distinct: an `f64` comparison
/// would call them equal and keep the input order.
#[test]
fn order_by_int_and_neighbouring_big_is_exact() {
    use num_bigint::BigInt;

    let big = QueryValue::Big(BigInt::from(i64::MAX as u64 + 1));
    let mut qvs = vec![
        qv_map(&[("v", big.clone())]),
        qv_map(&[("v", QueryValue::Int(i64::MAX))]),
    ];

    let interner = Interner::default();
    apply_order_by_qv(
        &mut qvs,
        &order_asc(&interner, "v"),
        &interner,
        &empty_slot_keys(),
    );

    assert_eq!(qvs[0]["v"], QueryValue::Int(i64::MAX));
    assert_eq!(qvs[1]["v"], big);
}
