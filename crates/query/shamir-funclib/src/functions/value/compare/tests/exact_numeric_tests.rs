use crate::compare::compare;
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_types::types::value::QueryValue as V;
use std::cmp::Ordering::{Equal, Greater, Less};

fn decimal(s: &str) -> V {
    V::Dec(Decimal::from_str_exact(s).unwrap())
}

#[test]
fn exact_boundary_triples_and_transitivity() {
    let values = [
        V::Int(9_007_199_254_740_992),
        V::F64(9_007_199_254_740_992.0),
        V::Int(9_007_199_254_740_993),
    ];
    assert_eq!(compare(&values[0], &values[1]), Equal);
    assert_eq!(compare(&values[1], &values[2]), Less);
    assert_eq!(compare(&values[2], &values[0]), Greater);
    for a in &values {
        for b in &values {
            for c in &values {
                if compare(a, b) != Greater && compare(b, c) != Greater {
                    assert_ne!(compare(a, c), Greater);
                }
            }
        }
    }
}

#[test]
fn decimal_float_binary_boundaries_and_subnormals() {
    assert_eq!(compare(&decimal("0.1"), &V::F64(0.1)), Less);
    assert_eq!(compare(&decimal("-0.1"), &V::F64(-0.1)), Greater);
    assert_eq!(compare(&decimal("0.125"), &V::F64(0.125)), Equal);
    assert_eq!(compare(&V::F64(f64::from_bits(1)), &V::Int(0)), Greater);
    assert_eq!(compare(&V::F64(-0.0), &decimal("0.000")), Equal);
    assert_eq!(
        compare(
            &decimal("79228162514264337593543950335"),
            &V::Big(BigInt::from(1_u8) << 96_usize)
        ),
        Less
    );
}

#[test]
fn huge_integers_are_finite_and_nan_is_last() {
    let huge = BigInt::from(1_u8) << 2000_usize;
    assert_eq!(compare(&V::Big(huge.clone()), &V::F64(f64::INFINITY)), Less);
    assert_eq!(compare(&V::Big(-huge), &V::F64(f64::NEG_INFINITY)), Greater);
    assert_eq!(compare(&V::F64(f64::INFINITY), &V::F64(f64::NAN)), Less);
    assert_eq!(
        compare(
            &V::F64(f64::NAN),
            &V::F64(f64::from_bits(0xfff8_0000_0000_0001))
        ),
        Equal
    );
}

/// Homogeneous `F64`/`F64` pairs take the direct fast path; it must agree
/// with the exact-fraction `ExactNumber` semantics on boundary pairs:
/// signed zeros equal, ±inf at the ends, all NaN equal and last.
#[test]
fn f64_f64_direct_matches_exact_number_semantics() {
    let neg_zero = f64::from_bits(0x8000_0000_0000_0000);
    assert_eq!(compare(&V::F64(0.0), &V::F64(neg_zero)), Equal);
    assert_eq!(compare(&V::F64(-0.0), &V::F64(0.5)), Less);
    assert_eq!(compare(&V::F64(1.0), &V::F64(2.0)), Less);
    assert_eq!(compare(&V::F64(2.0), &V::F64(1.0)), Greater);
    assert_eq!(compare(&V::F64(1.0), &V::F64(1.0)), Equal);
    assert_eq!(compare(&V::F64(0.1 + 0.2), &V::F64(0.3)), Greater);
    assert_eq!(
        compare(&V::F64(f64::NEG_INFINITY), &V::F64(-f64::MAX)),
        Less
    );
    assert_eq!(compare(&V::F64(f64::INFINITY), &V::F64(f64::MAX)), Greater);
    assert_eq!(compare(&V::F64(f64::NAN), &V::F64(f64::MAX)), Greater);
    assert_eq!(compare(&V::F64(f64::MIN), &V::F64(f64::NAN)), Less);
}

/// `F64` sort stays stable for equal elements (all NaNs equal, signed
/// zeros equal) in BOTH directions; NaN payloads are preserved verbatim.
#[test]
fn f64_sort_is_stable_for_equal_nan_and_zero_in_both_directions() {
    let f = |v: &V| match v {
        V::F64(x) => x.to_bits(),
        _ => unreachable!(),
    };
    let nan_a = V::F64(f64::NAN);
    let nan_b = V::F64(f64::from_bits(0xfff8_0000_0000_0001));
    let neg_zero = V::F64(f64::from_bits(0x8000_0000_0000_0000));
    let pos_one = V::F64(1.0);
    let pos_zero = V::F64(0.0);
    let mut asc = [
        nan_a.clone(),
        pos_one.clone(),
        nan_b.clone(),
        neg_zero.clone(),
        pos_zero.clone(),
    ];
    asc.sort_by(compare);
    // -0.0, +0.0, 1.0 in front; the two NaNs equal and last, in input
    // order.
    assert_eq!(f(&asc[0]), f(&neg_zero));
    assert_eq!(f(&asc[1]), f(&pos_zero));
    assert_eq!(asc[2], pos_one);
    assert_eq!(f(&asc[3]), f(&nan_a));
    assert_eq!(f(&asc[4]), f(&nan_b));
    // Reverse direction: NaNs first (still in stable relative order), then
    // 1.0 and the two signed zeros — equality never reorders them.
    let mut desc = asc.clone();
    desc.sort_by(|x, y| compare(y, x));
    assert_eq!(f(&desc[0]), f(&nan_a));
    assert_eq!(f(&desc[1]), f(&nan_b));
    assert_eq!(desc[2], pos_one);
    // Bits-wise like the ascending half: equal zeros may compare Equal but
    // must keep their input order (no ±0 swap).
    assert_eq!(f(&desc[3]), f(&neg_zero));
    assert_eq!(f(&desc[4]), f(&pos_zero));
}
