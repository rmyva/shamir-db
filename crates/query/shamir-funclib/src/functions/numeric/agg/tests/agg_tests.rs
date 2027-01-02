//! Tests for every built-in aggregator — happy-path, empty-input, and
//! cross-type min/max.

use crate::agg::{self, AggRegistry, Aggregator};
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_types::types::common::{new_map, new_set};
use shamir_types::types::value::QueryValue;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn registry() -> AggRegistry {
    let mut r = AggRegistry::new();
    agg::register(&mut r);
    r
}

fn run(name: &str, values: &[QueryValue]) -> Result<QueryValue, crate::registry::ScalarError> {
    let reg = registry();
    let mut a = reg.make(name).expect("aggregator not found");
    for v in values {
        a.accumulate(v)?;
    }
    a.finalize()
}

fn int(n: i64) -> QueryValue {
    QueryValue::Int(n)
}
fn f64v(f: f64) -> QueryValue {
    QueryValue::F64(f)
}
fn dec(s: &str) -> QueryValue {
    QueryValue::Dec(Decimal::from_str_exact(s).unwrap())
}
fn str_v(s: &str) -> QueryValue {
    QueryValue::Str(s.to_owned())
}
fn bool_v(b: bool) -> QueryValue {
    QueryValue::Bool(b)
}
fn big(b: BigInt) -> QueryValue {
    QueryValue::Big(b)
}

// ---------------------------------------------------------------------------
// count
// ---------------------------------------------------------------------------

#[test]
fn count_basic() {
    let r = run("count", &[int(1), int(2), QueryValue::Null, int(3)]).unwrap();
    assert_eq!(r, int(3));
}

#[test]
fn count_empty() {
    assert_eq!(run("count", &[]).unwrap(), int(0));
}

// ---------------------------------------------------------------------------
// count_distinct
// ---------------------------------------------------------------------------

#[test]
fn count_distinct_basic() {
    // Int 5 and Dec 5 are equal by compare, so count_distinct should be 2.
    let r = run(
        "count_distinct",
        &[int(5), dec("5"), int(3), QueryValue::Null],
    )
    .unwrap();
    assert_eq!(r, int(2));
}

#[test]
fn count_distinct_empty() {
    assert_eq!(run("count_distinct", &[]).unwrap(), int(0));
}

#[test]
fn count_distinct_distinct_maps_same_length() {
    // Two structurally-DIFFERENT single-entry Maps of equal length. Before
    // the compare.rs fix they compared Equal (length-only), so count_distinct
    // returned 1. Now they are distinct → count_distinct returns 2.
    let m1 = QueryValue::Map({
        let mut m = new_map();
        m.insert("a".to_owned(), int(1));
        m
    });
    let m2 = QueryValue::Map({
        let mut m = new_map();
        m.insert("b".to_owned(), int(2));
        m
    });
    let r = run("count_distinct", &[m1, m2]).unwrap();
    assert_eq!(r, int(2));
}

#[test]
fn count_distinct_identical_maps_different_order() {
    // Two structurally-identical Maps with different insertion order must
    // still count as one distinct value.
    let m1 = QueryValue::Map({
        let mut m = new_map();
        m.insert("a".to_owned(), int(1));
        m.insert("b".to_owned(), int(2));
        m
    });
    let m2 = QueryValue::Map({
        let mut m = new_map();
        m.insert("b".to_owned(), int(2));
        m.insert("a".to_owned(), int(1));
        m
    });
    let r = run("count_distinct", &[m1, m2]).unwrap();
    assert_eq!(r, int(1));
}

#[test]
fn count_distinct_distinct_sets_same_length() {
    let s1 = QueryValue::Set({
        let mut s = new_set();
        s.insert(int(1));
        s
    });
    let s2 = QueryValue::Set({
        let mut s = new_set();
        s.insert(int(2));
        s
    });
    let r = run("count_distinct", &[s1, s2]).unwrap();
    assert_eq!(r, int(2));
}

#[test]
fn count_distinct_int_big_precision() {
    // i64::MAX and Big(i64::MAX - 1) are genuinely distinct values. Before
    // the compare.rs fix, both rounded to the same f64 and compared Equal,
    // so count_distinct returned 1. Now exact via BigInt → 2.
    let r = run(
        "count_distinct",
        &[int(i64::MAX), big(BigInt::from(i64::MAX) - 1)],
    )
    .unwrap();
    assert_eq!(r, int(2));
}

#[test]
fn min_max_int_big_precision() {
    // min/max over Int(i64::MAX) and Big(i64::MAX - 1): i64::MAX is greater.
    let hi = int(i64::MAX);
    let lo = big(BigInt::from(i64::MAX) - 1);
    assert_eq!(run("min", &[hi.clone(), lo.clone()]).unwrap(), lo);
    assert_eq!(run("max", &[hi.clone(), lo.clone()]).unwrap(), hi);
}

// ---------------------------------------------------------------------------
// sum
// ---------------------------------------------------------------------------

#[test]
fn sum_basic() {
    let r = run("sum", &[int(1), int(2), int(3)]).unwrap();
    assert_eq!(r, QueryValue::Dec(Decimal::from(6)));
}

#[test]
fn sum_empty() {
    assert_eq!(run("sum", &[]).unwrap(), int(0));
}

#[test]
fn sum_type_mismatch() {
    assert_eq!(run("sum", &[str_v("x")]).unwrap_err().code, "type_mismatch");
}

// ---------------------------------------------------------------------------
// avg
// ---------------------------------------------------------------------------

#[test]
fn avg_basic() {
    let r = run("avg", &[int(2), int(4), int(6)]).unwrap();
    assert_eq!(r, QueryValue::Dec(Decimal::from(4)));
}

#[test]
fn avg_empty() {
    assert_eq!(run("avg", &[]).unwrap_err().code, "empty");
}

// ---------------------------------------------------------------------------
// min / max — CROSS-TYPE test
// ---------------------------------------------------------------------------

#[test]
fn min_cross_type() {
    // Bool(true) has rank 1, Int(5) rank 2, Str("a") rank 3.
    // So min = Bool(true), max = Str("a").
    let r = run("min", &[int(5), str_v("a"), bool_v(true)]).unwrap();
    assert_eq!(r, bool_v(true));
}

#[test]
fn max_cross_type() {
    let r = run("max", &[int(5), str_v("a"), bool_v(true)]).unwrap();
    assert_eq!(r, str_v("a"));
}

#[test]
fn min_empty() {
    assert_eq!(run("min", &[]).unwrap_err().code, "empty");
}

#[test]
fn max_empty() {
    assert_eq!(run("max", &[]).unwrap_err().code, "empty");
}

#[test]
fn min_numeric() {
    let r = run("min", &[int(10), dec("3.5"), f64v(7.0)]).unwrap();
    assert_eq!(r, dec("3.5"));
}

// ---------------------------------------------------------------------------
// median
// ---------------------------------------------------------------------------

#[test]
fn median_odd() {
    let r = run("median", &[int(3), int(1), int(5)]).unwrap();
    assert_eq!(r, int(3));
}

#[test]
fn median_even() {
    // Even count: lower-median (index n/2 - 1 after sort).
    let r = run("median", &[int(1), int(2), int(3), int(4)]).unwrap();
    assert_eq!(r, int(2));
}

#[test]
fn median_empty() {
    assert_eq!(run("median", &[]).unwrap_err().code, "empty");
}

// ---------------------------------------------------------------------------
// stddev / variance
// ---------------------------------------------------------------------------

#[test]
fn variance_basic() {
    // [2, 4, 4, 4, 5, 5, 7, 9] -> mean=5, variance=4
    let vals: Vec<QueryValue> = vec![
        int(2),
        int(4),
        int(4),
        int(4),
        int(5),
        int(5),
        int(7),
        int(9),
    ];
    let r = run("variance", &vals).unwrap();
    assert_eq!(r, QueryValue::Dec(Decimal::from(4)));
}

#[test]
fn stddev_basic() {
    let vals: Vec<QueryValue> = vec![
        int(2),
        int(4),
        int(4),
        int(4),
        int(5),
        int(5),
        int(7),
        int(9),
    ];
    let r = run("stddev", &vals).unwrap();
    // stddev = 2.0
    assert_eq!(r, QueryValue::Dec(Decimal::from(2)));
}

#[test]
fn variance_empty() {
    assert_eq!(run("variance", &[]).unwrap_err().code, "empty");
}

#[test]
fn stddev_empty() {
    assert_eq!(run("stddev", &[]).unwrap_err().code, "empty");
}

// ---------------------------------------------------------------------------
// percentile
// ---------------------------------------------------------------------------

#[test]
fn percentile_default_is_median() {
    let r = run("percentile", &[int(1), int(2), int(3), int(4), int(5)]).unwrap();
    // p=0.5 on 5 elements: ceil(0.5*5)=3, index=2 -> value 3
    assert_eq!(r, int(3));
}

#[test]
fn percentile_empty() {
    assert_eq!(run("percentile", &[]).unwrap_err().code, "empty");
}

fn percentile_with(p: f64, values: &[QueryValue]) -> QueryValue {
    let factory = agg::percentile(p);
    let mut a = factory();
    for v in values {
        a.accumulate(v).unwrap();
    }
    a.finalize().unwrap()
}

fn ints_1_to(n: i64) -> Vec<QueryValue> {
    (1..=n).map(int).collect()
}

#[test]
fn percentile_decimal_rank_avoids_float_rounding() {
    assert_eq!(percentile_with(0.07, &ints_1_to(100)), int(7));
    assert_eq!(percentile_with(0.14, &ints_1_to(50)), int(7));
    assert_eq!(percentile_with(0.28, &ints_1_to(50)), int(14));
    assert_eq!(percentile_with(0.55, &ints_1_to(100)), int(55));
    assert_eq!(percentile_with(0.55, &ints_1_to(200)), int(110));
    assert_eq!(percentile_with(0.56, &ints_1_to(100)), int(56));
    assert_eq!(percentile_with(0.56, &ints_1_to(200)), int(112));
}

#[test]
fn percentile_edges_and_non_exact_rank() {
    // p = 0.0 -> first element; p = 1.0 -> last element.
    assert_eq!(percentile_with(0.0, &ints_1_to(10)), int(1));
    assert_eq!(percentile_with(1.0, &ints_1_to(10)), int(10));

    // n = 1 for all p.
    let single = [int(42)];
    assert_eq!(percentile_with(0.0, &single), int(42));
    assert_eq!(percentile_with(0.5, &single), int(42));
    assert_eq!(percentile_with(1.0, &single), int(42));

    // Non-exact ranks round up via ceil.
    assert_eq!(percentile_with(0.5, &ints_1_to(3)), int(2));
    assert_eq!(percentile_with(0.01, &ints_1_to(3)), int(1));
}

// ---------------------------------------------------------------------------
// first / last
// ---------------------------------------------------------------------------

#[test]
fn first_basic() {
    let r = run("first", &[QueryValue::Null, int(10), int(20)]).unwrap();
    assert_eq!(r, int(10));
}

#[test]
fn last_basic() {
    let r = run("last", &[int(10), int(20), QueryValue::Null]).unwrap();
    assert_eq!(r, int(20));
}

#[test]
fn first_empty() {
    assert_eq!(run("first", &[]).unwrap_err().code, "empty");
}

#[test]
fn last_empty() {
    assert_eq!(run("last", &[]).unwrap_err().code, "empty");
}

// ---------------------------------------------------------------------------
// string_agg
// ---------------------------------------------------------------------------

#[test]
fn string_agg_basic() {
    let r = run("string_agg", &[str_v("a"), str_v("b"), str_v("c")]).unwrap();
    assert_eq!(r, str_v("a,b,c"));
}

#[test]
fn string_agg_empty() {
    assert_eq!(run("string_agg", &[]).unwrap(), str_v(""));
}

#[test]
fn string_agg_type_mismatch() {
    assert_eq!(
        run("string_agg", &[int(1)]).unwrap_err().code,
        "type_mismatch"
    );
}

// ---------------------------------------------------------------------------
// array_agg (includes Nulls)
// ---------------------------------------------------------------------------

#[test]
fn array_agg_basic() {
    let r = run("array_agg", &[int(1), QueryValue::Null, str_v("x")]).unwrap();
    assert_eq!(
        r,
        QueryValue::List(vec![int(1), QueryValue::Null, str_v("x")])
    );
}

#[test]
fn array_agg_empty() {
    assert_eq!(run("array_agg", &[]).unwrap(), QueryValue::List(vec![]));
}

// ---------------------------------------------------------------------------
// bool_and / bool_or
// ---------------------------------------------------------------------------

#[test]
fn bool_and_basic() {
    assert_eq!(
        run("bool_and", &[bool_v(true), bool_v(true)]).unwrap(),
        bool_v(true)
    );
    assert_eq!(
        run("bool_and", &[bool_v(true), bool_v(false)]).unwrap(),
        bool_v(false)
    );
}

#[test]
fn bool_and_empty() {
    assert_eq!(run("bool_and", &[]).unwrap(), bool_v(true));
}

#[test]
fn bool_or_basic() {
    assert_eq!(
        run("bool_or", &[bool_v(false), bool_v(true)]).unwrap(),
        bool_v(true)
    );
    assert_eq!(
        run("bool_or", &[bool_v(false), bool_v(false)]).unwrap(),
        bool_v(false)
    );
}

#[test]
fn bool_or_empty() {
    assert_eq!(run("bool_or", &[]).unwrap(), bool_v(false));
}

// ---------------------------------------------------------------------------
// mode
// ---------------------------------------------------------------------------

#[test]
fn mode_basic() {
    let r = run("mode", &[int(1), int(2), int(2), int(3)]).unwrap();
    assert_eq!(r, int(2));
}

#[test]
fn mode_empty() {
    assert_eq!(run("mode", &[]).unwrap_err().code, "empty");
}

#[test]
fn mode_over_maps_correct_mode() {
    // mode over [{"a":1}, {"b":2}, {"b":2}] → {"b":2} (the value that
    // appears twice). Before the compare.rs fix, the length-only equality
    // caused all same-length maps to compare Equal, so run-length counting
    // merged them and the result was arbitrary.
    let m_a1 = QueryValue::Map({
        let mut m = new_map();
        m.insert("a".to_owned(), int(1));
        m
    });
    let m_b2 = QueryValue::Map({
        let mut m = new_map();
        m.insert("b".to_owned(), int(2));
        m
    });
    let r = run("mode", &[m_a1.clone(), m_b2.clone(), m_b2.clone()]).unwrap();
    assert_eq!(r, m_b2);
}

#[test]
fn mode_over_sets_correct_mode() {
    // mode over [{1}, {2}, {1}] → {1} (appears twice).
    let s1 = QueryValue::Set({
        let mut s = new_set();
        s.insert(int(1));
        s
    });
    let s2 = QueryValue::Set({
        let mut s = new_set();
        s.insert(int(2));
        s
    });
    let r = run("mode", &[s1.clone(), s2, s1.clone()]).unwrap();
    assert_eq!(r, s1);
}

// ---------------------------------------------------------------------------
// range
// ---------------------------------------------------------------------------

#[test]
fn range_basic() {
    let r = run("range", &[int(3), int(10), int(1)]).unwrap();
    assert_eq!(r, QueryValue::Dec(Decimal::from(9)));
}

#[test]
fn range_empty() {
    assert_eq!(run("range", &[]).unwrap(), int(0));
}

// ---------------------------------------------------------------------------
// Registry coverage
// ---------------------------------------------------------------------------

#[test]
fn all_aggregators_registered() {
    let reg = registry();
    let expected = vec![
        "count",
        "count_distinct",
        "sum",
        "avg",
        "min",
        "max",
        "median",
        "stddev",
        "variance",
        "percentile",
        "first",
        "last",
        "string_agg",
        "array_agg",
        "bool_and",
        "bool_or",
        "mode",
        "range",
    ];
    let names = reg.names();
    for name in &expected {
        assert!(names.contains(name), "missing aggregator: {}", name);
    }
    assert_eq!(names.len(), expected.len());
}

// ---------------------------------------------------------------------------
// DistinctWrapper — generic distinct-dedup wrapper over any Aggregator
// ---------------------------------------------------------------------------

#[test]
fn distinct_wrapper_deduplicates_string_agg() {
    // string_agg over ["a","a","b"] with distinct → "a,b" (not "a,a,b").
    let factory = agg::string_agg(",".to_owned());
    let mut a = Box::new(agg::DistinctWrapper::new(factory()));
    a.accumulate(&str_v("a")).unwrap();
    a.accumulate(&str_v("a")).unwrap();
    a.accumulate(&str_v("b")).unwrap();
    assert_eq!(a.finalize().unwrap(), str_v("a,b"));
}

#[test]
fn distinct_wrapper_preserves_non_distinct_behaviour_without_dupes() {
    // When there are no duplicates, DistinctWrapper is transparent.
    let factory = agg::string_agg(";".to_owned());
    let mut a = Box::new(agg::DistinctWrapper::new(factory()));
    a.accumulate(&str_v("x")).unwrap();
    a.accumulate(&str_v("y")).unwrap();
    a.accumulate(&str_v("z")).unwrap();
    assert_eq!(a.finalize().unwrap(), str_v("x;y;z"));
}

#[test]
fn distinct_wrapper_cross_type_dedup() {
    // Int(5) and Dec(5) are equal by compare → second is deduped.
    let factory = agg::percentile(1.0); // max via percentile p=1.0
    let mut a = Box::new(agg::DistinctWrapper::new(factory()));
    a.accumulate(&int(5)).unwrap();
    a.accumulate(&dec("5")).unwrap(); // deduped
    a.accumulate(&int(3)).unwrap();
    // After dedup: [5, 3] → sorted [3, 5] → p=1.0 → index n-1 = 5.
    assert_eq!(a.finalize().unwrap(), int(5));
}

#[test]
fn distinct_wrapper_passes_null_through_to_inner() {
    // Nulls pass through to the inner aggregator unchanged (each aggregator
    // decides its own Null handling). For sum, Nulls are skipped anyway.
    let factory = agg::percentile(0.5);
    let mut a = Box::new(agg::DistinctWrapper::new(factory()));
    a.accumulate(&QueryValue::Null).unwrap();
    a.accumulate(&int(1)).unwrap();
    a.accumulate(&QueryValue::Null).unwrap();
    a.accumulate(&int(3)).unwrap();
    // [Null(passes through, skipped by PercentileAgg), 1, Null, 3]
    // → [1, 3] → median (p=0.5) → nearest-rank ceil(0.5*2)=1 → idx 0 → 1.
    assert_eq!(a.finalize().unwrap(), int(1));
}

#[test]
fn rv_funclib_a1b1a620_count_distinct_hash_equivalence() {
    // The hash-based dedup must preserve `compare` equality exactly:
    // Int(1)/Dec(1.0)/F64(1.0)/Dec(1.00) are one distinct value, Str("1")
    // is another. 2^53 and 2^53+1 are distinct (exact Int↔Int compare),
    // while F64(2^53) equals only the first integer exactly.
    let two_pow_53: i64 = 9_007_199_254_740_992;
    let vals = [
        int(1),
        dec("1.0"),
        f64v(1.0),
        str_v("1"),
        dec("1.00"),
        int(two_pow_53),
        int(two_pow_53 + 1),
        f64v(two_pow_53 as f64),
        QueryValue::Null,
        QueryValue::Null,
    ];
    assert_eq!(run("count_distinct", &vals).unwrap(), int(4));
}

#[test]
fn rv_funclib_b30dc9ac_distinct_wrapper_hash_order_preserved() {
    // DISTINCT string_agg: duplicates removed, representatives forwarded in
    // first-occurrence order (hash-based dedup must not reorder inputs).
    let factory = agg::string_agg(",".to_owned());
    let mut a = Box::new(agg::DistinctWrapper::new(factory()));
    for v in [
        str_v("b"),
        str_v("a"),
        str_v("b"),
        str_v("c"),
        str_v("a"),
        QueryValue::Null,
        str_v("b"),
    ] {
        a.accumulate(&v).unwrap();
    }
    assert_eq!(a.finalize().unwrap(), str_v("b,a,c"));
    let mut retry = Box::new(agg::DistinctWrapper::new(agg::string_agg(",".to_owned())()));
    assert_eq!(retry.accumulate(&int(7)).unwrap_err().code, "type_mismatch");
    assert_eq!(retry.accumulate(&int(7)).unwrap_err().code, "type_mismatch");
    retry.accumulate(&str_v("accepted")).unwrap();
    retry.accumulate(&str_v("accepted")).unwrap();
    assert_eq!(retry.finalize().unwrap(), str_v("accepted"));
}

#[test]
fn big_numeric_aggregates_preserve_u64_max_exactly() {
    let exact = BigInt::from(u64::MAX);
    let expected = dec("18446744073709551615");
    assert_eq!(run("sum", &[big(exact.clone())]).unwrap(), expected);
    assert_eq!(run("avg", &[big(exact)]).unwrap(), expected);
}

#[test]
fn welford_failure_does_not_commit_partial_state() {
    for name in ["variance", "stddev"] {
        let mut agg = registry().make(name).unwrap();
        agg.accumulate(&int(0)).unwrap();
        assert_eq!(
            agg.accumulate(&int(1_000_000_000_000_000))
                .unwrap_err()
                .code,
            "out_of_range"
        );
        assert_eq!(
            agg.accumulate(&int(1_000_000_000_000_000))
                .unwrap_err()
                .code,
            "out_of_range"
        );
        agg.accumulate(&int(2)).unwrap();
        assert_eq!(agg.finalize().unwrap(), dec("1"), "{name}");
    }
}

#[test]
fn rv_funclib_676f82a9_variance_streams_without_column_buffer() {
    // Streaming Welford keeps state bounded; repeated large constants yield zero.
    let vals: Vec<QueryValue> = (0..20).map(|_| QueryValue::Dec(Decimal::MAX)).collect();
    assert_eq!(run("variance", &vals).unwrap(), dec("0"));
    assert_eq!(run("stddev", &vals).unwrap(), dec("0"));
    assert_eq!(
        run(
            "variance",
            &[QueryValue::Dec(Decimal::MAX), QueryValue::Dec(Decimal::MIN)]
        )
        .unwrap_err()
        .code,
        "out_of_range"
    );
}

#[test]
fn rv_funclib_0ceb1ab2_checked_decimal_aggregate_and_array_overflow() {
    let top = QueryValue::Dec(Decimal::MAX);
    assert_eq!(
        run("sum", &[top.clone(), top.clone()]).unwrap_err().code,
        "out_of_range"
    );
    assert_eq!(
        run("avg", &[top.clone(), top.clone()]).unwrap_err().code,
        "out_of_range"
    );
    let bottom = QueryValue::Dec(Decimal::MIN);
    assert_eq!(
        run("range", &[bottom, QueryValue::Dec(Decimal::MAX)])
            .unwrap_err()
            .code,
        "out_of_range"
    );
    let mut arrays = crate::registry::ScalarRegistry::new();
    crate::arrays::register(&mut arrays);
    let input = QueryValue::List(vec![top.clone(), top]);
    let sum = arrays.get("sum").unwrap();
    assert_eq!(
        (sum.f)(std::slice::from_ref(&input)).unwrap_err().code,
        "out_of_range"
    );
    let avg = arrays.get("avg").unwrap();
    assert_eq!((avg.f)(&[input]).unwrap_err().code, "out_of_range");
}

#[test]
fn welford_decimal_rounding_high_offset_and_order_are_documented() {
    let normal = [int(1), int(2), int(3), int(4)];
    assert_eq!(run("variance", &normal).unwrap(), dec("1.25"));
    let high_offset = [
        int(1_000_000_000_001),
        int(1_000_000_000_002),
        int(1_000_000_000_003),
    ];
    assert_eq!(
        run("variance", &high_offset).unwrap(),
        dec("0.6666666666666666666666666667")
    );
    let rounded = [
        dec("0.0000000000000000000000000001"),
        dec("0.0000000000000000000000000002"),
        dec("0.0000000000000000000000000003"),
    ];
    assert!(run("variance", &rounded).is_ok());
}
