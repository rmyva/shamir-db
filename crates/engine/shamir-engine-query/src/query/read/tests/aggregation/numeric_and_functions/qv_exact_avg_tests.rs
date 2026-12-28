//! Avg exact-numerator / overflow regressions (§B26 / #2667).
//!
//! Contract under test: the mean of the exact inputs is computed exactly
//! and rounded ONCE, to nearest with ties to even — pure-integer,
//! pure-float, mixed and grouped inputs alike.
//!
//! Before the fix, `AVG` accumulated every value through a single `f64`:
//! two integers whose exact sum was 1 averaged to `0.0` (per-value `i as
//! f64` rounding), and two finite `F64(1e308)` values averaged to `Null`
//! (intermediate-sum overflow to inf). Both quotients are representable;
//! the exact per-row unit total now preserves them, and the quotient is
//! rounded once.

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::eval_context::FilterContext;
use crate::query::read::tests::query_results::select_order_page::helpers::{
    field_path, sel_agg, sel_field, to_bytes_records,
};
use crate::query::read::tests::query_results::select_order_page::qv_select_tests::intern;
use crate::query::read::{aggregation::accumulator::AggAccum, apply_aggregate_all, apply_group_by};
use crate::query::read::{AggFunc, AggregateField, GroupBy, Select};
use shamir_query_types::read::OutputSlot;
use shamir_types::types::record_id::RecordId;

/// Attach fresh record ids so a `Vec<InnerValue>` can go through the
/// pipeline helpers (`to_bytes_records`).
fn with_ids(records: Vec<InnerValue>) -> Vec<(RecordId, InnerValue)> {
    records
        .into_iter()
        .map(|iv| (RecordId::new(), iv))
        .collect()
}

/// Build a record: `{ v: Int }` — `scalar_at` returns `ScalarRef::Int`, so
/// the exact integer lanes are exercised.
fn make_int_record(interner: &Interner, v: i64) -> InnerValue {
    let mut map = new_map();
    map.insert(InternerKey::new(intern(interner, "v")), InnerValue::Int(v));
    InnerValue::Map(map)
}

/// Build a record: `{ v: F64 }`.
fn make_f64_record(interner: &Interner, v: f64) -> InnerValue {
    let mut map = new_map();
    map.insert(InternerKey::new(intern(interner, "v")), InnerValue::F64(v));
    InnerValue::Map(map)
}

fn avg_over(interner: &Interner, records: &[InnerValue]) -> QueryValue {
    let field = AggregateField::Field(field_path(interner, &["v"]));
    let mut acc = AggAccum::new(AggFunc::Avg, &field);
    for rec in records {
        acc.step(rec);
    }
    acc.finish(interner)
}

// ============================================================================
// Exact integer numerator (§B26 case 1): 0.0 → 0.5
// ============================================================================

/// Two integers whose exact sum is 1 — each value sits between adjacent
/// `f64`s, so per-value rounding collapsed the f64 sum to 0.0 and AVG
/// returned `F64(0.0)`. The exact i64 numerator gives `F64(0.5)`. Row
/// order must not matter.
#[test]
fn avg_exact_integers_split_around_two_pow53() {
    let interner = Interner::default();
    let hi = 9_007_199_254_740_993i64; // rounds to 2^53
    let lo = -9_007_199_254_740_992i64; // exactly -2^53
    let fwd = vec![
        make_int_record(&interner, hi),
        make_int_record(&interner, lo),
    ];
    let rev = vec![
        make_int_record(&interner, lo),
        make_int_record(&interner, hi),
    ];
    assert_eq!(avg_over(&interner, &fwd), QueryValue::F64(0.5));
    assert_eq!(avg_over(&interner, &rev), QueryValue::F64(0.5));
}

/// Neighbouring path that must not change: `SUM` over the same rows stays
/// exact (`Int(1)`), and small integers still average exactly.
#[test]
fn avg_small_integers_and_parallel_sum_unchanged() {
    let interner = Interner::default();
    let records = vec![
        make_int_record(&interner, 9_007_199_254_740_993),
        make_int_record(&interner, -9_007_199_254_740_992),
    ];
    let field = AggregateField::Field(field_path(&interner, &["v"]));
    let mut sum = AggAccum::new(AggFunc::Sum, &field);
    for rec in &records {
        sum.step(rec);
    }
    assert_eq!(sum.finish(&interner), QueryValue::Int(1));

    let ones = vec![make_int_record(&interner, 1), make_int_record(&interner, 2)];
    assert_eq!(avg_over(&interner, &ones), QueryValue::F64(1.5));
}

/// An integer numerator that overflows `i64` still divides exactly through
/// the `BigInt` lane instead of a lossy f64 total.
#[test]
fn avg_int_numerator_overflow_uses_exact_big_lane() {
    let interner = Interner::default();
    let half = i64::MAX / 2 + 1;
    let records = vec![
        make_int_record(&interner, half),
        make_int_record(&interner, half),
    ];
    // avg = (i64::MAX + 1) / 2 = 2^62, exactly representable in f64.
    assert_eq!(
        avg_over(&interner, &records),
        QueryValue::F64(4_611_686_018_427_387_904.0)
    );
}

// ============================================================================
// Float-lane overflow (§B26 case 2): Null → 1e308
// ============================================================================

/// Two identical finite `F64(1e308)` rows: the intermediate sum overflowed
/// to inf and AVG returned `Null` (indistinguishable from no rows). The
/// exact total keeps the representable quotient `F64(1e308)`. Both row
/// orders.
#[test]
fn avg_finite_floats_overflow_scaled_not_null() {
    let interner = Interner::default();
    let fwd = vec![
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, 1e308),
    ];
    let rev = vec![
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, 1e308),
    ];
    assert_eq!(avg_over(&interner, &fwd), QueryValue::F64(1e308));
    assert_eq!(avg_over(&interner, &rev), QueryValue::F64(1e308));
}

/// Opposite-sign huge floats cancel exactly in the unit total — the plain
/// quotient divide holds.
#[test]
fn avg_opposite_sign_huge_floats_unchanged() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, -1e308),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::F64(0.0));
}

/// A non-finite float input still finalizes to Null (documented
/// non-finite-result policy, unchanged).
#[test]
fn avg_infinite_input_still_null() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, f64::INFINITY),
        make_f64_record(&interner, 1.0),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::Null);
}

/// Floats FIRST, then integers that collapse in f64: the float lane is
/// already active, but `finish` combines the subtotals EXACTLY before the
/// single division. Exact subtotal = 1, float subtotal = 1.5 → total 2.5,
/// avg `2.5/3` (one rounding, not a per-part sum that rounds twice). Red on
/// the old code: the integers were rounded into the f64 sum (to `2^53` and
/// `-2^53` → net 0), giving `0.5`.
#[test]
fn avg_float_first_then_cancelling_integers_keeps_exact_subtotal() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, 1.5),
        make_int_record(&interner, 9_007_199_254_740_993),
        make_int_record(&interner, -9_007_199_254_740_992),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::F64(2.5 / 3.0));
}

/// A mixed pair whose exact total (1) is NOT representable as the
/// difference of the f64-rounded parts: the integer `9_007_199_254_740_993`
/// rounds to `9_007_199_254_740_992.0` in f64, so combining after per-part
/// division yields 0.0. Exact combination before the division yields
/// `F64(0.5)`. Both row orders.
#[test]
fn avg_mixed_pair_totals_exactly_before_dividing() {
    let interner = Interner::default();
    let fwd = vec![
        make_int_record(&interner, 9_007_199_254_740_993),
        make_f64_record(&interner, -9_007_199_254_740_992.0),
    ];
    let rev = vec![
        make_f64_record(&interner, -9_007_199_254_740_992.0),
        make_int_record(&interner, 9_007_199_254_740_993),
    ];
    assert_eq!(avg_over(&interner, &fwd), QueryValue::F64(0.5));
    assert_eq!(avg_over(&interner, &rev), QueryValue::F64(0.5));
}

/// Float cancellation BESIDE large integers: the float subtotal cancels to
/// exactly 0 while the integer subtotal stays exact (`…993 + (…-992) = 1`);
/// the combined numerator divides once. Four rows → `F64(0.25)`.
#[test]
fn avg_float_cancellation_beside_large_integers() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, 9_007_199_254_740_992.0),
        make_f64_record(&interner, -9_007_199_254_740_992.0),
        make_int_record(&interner, 9_007_199_254_740_993),
        make_int_record(&interner, -9_007_199_254_740_992),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::F64(0.25));
}

/// Four finite `F64(1e308)` rows: the true total (4e308) overflows f64,
/// yet the average (1e308) is representable and must come out finite.
#[test]
fn avg_four_overflowing_floats_scaled() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, 1e308),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::F64(1e308));
}

/// Edge: no contributing rows → `Null` (unchanged), exactly one row → the
/// row itself.
#[test]
fn avg_empty_null_and_single_row_identity() {
    let interner = Interner::default();
    assert_eq!(avg_over(&interner, &[]), QueryValue::Null);
    let one = vec![make_f64_record(&interner, 42.0)];
    assert_eq!(avg_over(&interner, &one), QueryValue::F64(42.0));
}

// ============================================================================
// Grouped pipeline (apply_group_by) and aggregate-all end to end
// ============================================================================

/// Grouped AVG over mixed Int/F64 values per group: integer inputs keep
/// their exact subtotal even with floats present, and an overflowing float
/// group must not become Null. Group `a` rows: two integers (exact sum 1)
/// plus `F64(1.5)` → total exactly 2.5, avg `2.5/3`; group `b` rows are two
/// finite 1e308 values (avg 1e308); group `c` is the mixed pair whose exact
/// total is 1 (avg 0.5) — rounding per part would give 0.0.
#[test]
fn grouped_avg_mixed_exact_and_overflow_groups() {
    let interner = Interner::default();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);
    let city_key = InternerKey::new(intern(&interner, "city"));
    let v_key = InternerKey::new(intern(&interner, "v"));
    let make = |city: &str, v: InnerValue| {
        let mut map = new_map();
        map.insert(city_key.clone(), InnerValue::Str(city.to_string()));
        map.insert(v_key.clone(), v);
        InnerValue::Map(map)
    };
    let records = vec![
        make("a", InnerValue::Int(9_007_199_254_740_993)),
        make("a", InnerValue::Int(-9_007_199_254_740_992)),
        make("a", InnerValue::F64(1.5)),
        make("b", InnerValue::F64(1e308)),
        make("b", InnerValue::F64(1e308)),
        make("c", InnerValue::Int(9_007_199_254_740_993)),
        make("c", InnerValue::F64(-9_007_199_254_740_992.0)),
    ];
    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![
            sel_field(intern(&interner, "city"), 101),
            sel_agg(AggFunc::Avg, intern(&interner, "v"), 107),
            sel_agg(AggFunc::Sum, intern(&interner, "v"), 106),
        ],
        distinct: false,
    };
    let result = apply_group_by(
        &to_bytes_records(&with_ids(records)),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(
        result[0]["avg_v"],
        QueryValue::F64(2.5 / 3.0),
        "group a avg must combine the subtotals exactly before dividing"
    );
    assert_eq!(
        result[1]["avg_v"],
        QueryValue::F64(1e308),
        "group b avg must survive intermediate overflow"
    );
    assert_eq!(
        result[2]["avg_v"],
        QueryValue::F64(0.5),
        "group c mixed pair must total exactly 1 before the division"
    );
}

/// `apply_aggregate_all` without grouping: the empty input still yields
/// `Null` for AVG (and the exact-int pair yields `F64(0.5)` end to end).
#[test]
fn aggregate_all_avg_empty_and_exact_pair() {
    let interner = Interner::default();
    let select = Select {
        items: vec![sel_agg(AggFunc::Avg, intern(&interner, "v"), 107)],
        distinct: false,
    };
    let empty =
        apply_aggregate_all(&[], &select, &interner, ScalarResolver::builtins_only()).unwrap();
    assert_eq!(empty.len(), 1);
    let mut expected_empty = new_map_wc(1);
    expected_empty.insert("avg_v".to_string(), QueryValue::Null);
    assert_eq!(
        empty[0],
        QueryValue::Map(expected_empty),
        "empty AVG must stay Null"
    );

    let records = vec![
        make_int_record(&interner, 9_007_199_254_740_993),
        make_int_record(&interner, -9_007_199_254_740_992),
    ];
    let result = apply_aggregate_all(
        &to_bytes_records(&with_ids(records)),
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    let mut expected = new_map_wc(1);
    expected.insert("avg_v".to_string(), QueryValue::F64(0.5));
    assert_eq!(result[0], QueryValue::Map(expected));
}

// ============================================================================
// Contract: exact mean, rounded ONCE (nearest, ties to even)
// ============================================================================

/// `9007199254740993 + 3 + (-1.5) = 9007199254740994.5`, and
/// `9007199254740994.5 / 3 = 3002399751580331.5` — the quotient itself is
/// exactly representable, so ONE rounding must land on it. The odd low bit
/// of the numerator must survive the mixed-subtotal combination; losing it
/// to a premature f64 rounding yields `3002399751580332.0` instead. Row
/// order must not matter.
#[test]
fn avg_exact_mean_rounds_once_nearest_even() {
    let interner = Interner::default();
    let hi = 9_007_199_254_740_993i64;
    let orders = vec![
        vec![
            make_int_record(&interner, hi),
            make_int_record(&interner, 3),
            make_f64_record(&interner, -1.5),
        ],
        vec![
            make_int_record(&interner, 3),
            make_f64_record(&interner, -1.5),
            make_int_record(&interner, hi),
        ],
        vec![
            make_f64_record(&interner, -1.5),
            make_int_record(&interner, hi),
            make_int_record(&interner, 3),
        ],
    ];
    for records in &orders {
        assert_eq!(
            avg_over(&interner, records),
            QueryValue::F64(3002399751580331.5),
            "exact mean must round once, nearest-even"
        );
    }
}

/// Same numerator through the grouped pipeline.
#[test]
fn grouped_avg_exact_mean_rounds_once() {
    let interner = Interner::default();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);
    let city_key = InternerKey::new(intern(&interner, "city"));
    let v_key = InternerKey::new(intern(&interner, "v"));
    let make = |city: &str, v: InnerValue| {
        let mut map = new_map();
        map.insert(city_key.clone(), InnerValue::Str(city.to_string()));
        map.insert(v_key.clone(), v);
        InnerValue::Map(map)
    };
    let records = vec![
        make("m", InnerValue::Int(9_007_199_254_740_993)),
        make("m", InnerValue::Int(3)),
        make("m", InnerValue::F64(-1.5)),
    ];
    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![
            sel_field(intern(&interner, "city"), 101),
            sel_agg(AggFunc::Avg, intern(&interner, "v"), 107),
        ],
        distinct: false,
    };
    let result = apply_group_by(
        &to_bytes_records(&with_ids(records)),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0]["avg_v"],
        QueryValue::F64(3002399751580331.5),
        "grouped exact mean must round once, nearest-even"
    );
}

/// Float cancellation beside a lone float row: the `±1e308` pair cancels in
/// any f64 running total (adding 1.0 to `1e308` is a no-op), so only the
/// exact per-row units keep the `1` — mean `1/3` (single rounding of the
/// exact quotient).
#[test]
fn avg_float_cancellation_leaves_integer_mean() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, 1e308),
        make_f64_record(&interner, 1.0),
        make_f64_record(&interner, -1e308),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::F64(1.0 / 3.0));
}

/// Subnormal ties: doubling the smallest subnormal halves back exactly;
/// odd-unit averages tie and resolve to the EVEN neighbour (bits 2, not 1
/// or 3); boundary pairs with the smallest normal round to it.
#[test]
fn avg_subnormal_ties_round_half_to_even() {
    let interner = Interner::default();
    let sub1 = f64::from_bits(1);
    let sub2 = f64::from_bits(2);
    let sub3 = f64::from_bits(3);
    let pair = |a: f64, b: f64| vec![make_f64_record(&interner, a), make_f64_record(&interner, b)];
    // (sub1 + sub1)/2 = sub1 exactly.
    assert_eq!(
        avg_over(&interner, &pair(sub1, sub1)),
        QueryValue::F64(sub1)
    );
    // (sub1 + sub2)/2 = 1.5 units → tie → even → sub2.
    assert_eq!(
        avg_over(&interner, &pair(sub1, sub2)),
        QueryValue::F64(sub2)
    );
    // (sub1 + sub3)/2 = 2 units → exact, no rounding.
    assert_eq!(
        avg_over(&interner, &pair(sub1, sub3)),
        QueryValue::F64(sub2)
    );
    // Largest subnormal with the smallest normal: the exact mean is the
    // midpoint; the tie resolves to the normal (even neighbour).
    let max_sub = f64::from_bits(0x000F_FFFF_FFFF_FFFF);
    let min_normal = f64::MIN_POSITIVE;
    assert_eq!(
        avg_over(&interner, &pair(max_sub, min_normal)),
        QueryValue::F64(min_normal)
    );
}

/// Normal ties around 1 and above 1: a tie must go to the neighbour with
/// the even significand — down at `1 + eps/2`, up at `1 + 1.5*eps`.
#[test]
fn avg_normal_ties_round_half_to_even() {
    let interner = Interner::default();
    let eps = f64::EPSILON; // 2^-52
    let one_plus = 1.0 + eps; // odd significand
    let one_plus2 = 1.0 + 2.0 * eps; // even significand
    let pair = |a: f64, b: f64| vec![make_f64_record(&interner, a), make_f64_record(&interner, b)];
    // (0.5 + (0.5 + eps/2))/2: midpoint tie → even → 0.5. The subtotal sum
    // is itself a tie; both roundings agree on 0.5.
    assert_eq!(
        avg_over(&interner, &pair(0.5, 0.5 + eps / 2.0)),
        QueryValue::F64(0.5)
    );
    // (1+eps + 1+2eps)/2 = 1+1.5eps: an exact midpoint tie between the odd
    // `1+eps` and the even `1+2eps` → up to the even neighbour.
    assert_eq!(
        avg_over(&interner, &pair(one_plus, one_plus2)),
        QueryValue::F64(one_plus2)
    );
    // (1.0 + (1 - 2^-53))/2 = 1 - 2^-54: a midpoint tie at the very top of
    // the significand range — rounding up must carry into the exponent and
    // land exactly on 1.0.
    let below_one = f64::from_bits(1.0f64.to_bits() - 1);
    assert_eq!(
        avg_over(&interner, &pair(1.0, below_one)),
        QueryValue::F64(1.0)
    );
}

/// At the extreme: two `f64::MAX` rows average back to exactly `f64::MAX`
/// (the exact total halves exactly); no `Null` at the boundary.
#[test]
fn avg_max_boundary_stays_max() {
    let interner = Interner::default();
    let records = vec![
        make_f64_record(&interner, f64::MAX),
        make_f64_record(&interner, f64::MAX),
    ];
    assert_eq!(avg_over(&interner, &records), QueryValue::F64(f64::MAX));
}

/// NaN poisons the mean in any position → `Null` (non-finite policy).
#[test]
fn avg_nan_in_any_position_is_null() {
    let interner = Interner::default();
    let first = vec![
        make_f64_record(&interner, f64::NAN),
        make_f64_record(&interner, 1.0),
    ];
    let last = vec![
        make_f64_record(&interner, 1.0),
        make_f64_record(&interner, f64::NAN),
    ];
    assert_eq!(avg_over(&interner, &first), QueryValue::Null);
    assert_eq!(avg_over(&interner, &last), QueryValue::Null);
}
