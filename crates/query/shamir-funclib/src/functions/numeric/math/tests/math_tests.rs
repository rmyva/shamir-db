//! Per-function `/math` tests — at least one correct-result assert and one
//! error/edge case per registered function.

use crate::math;
use crate::registry::{arg_dec, arg_f64, arg_i64, v_bool, v_dec, v_int, ScalarRegistry};
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_types::types::value::QueryValue;

fn reg() -> ScalarRegistry {
    let mut r = ScalarRegistry::new();
    math::register(&mut r);
    r
}

fn dec(s: &str) -> QueryValue {
    QueryValue::Dec(Decimal::from_str_exact(s).unwrap())
}

#[test]
fn abs_ok_and_neg() {
    let r = reg();
    assert_eq!(r.call("abs", &[dec("-3.5")]).unwrap(), dec("3.5"));
    assert_eq!(
        r.call("abs", &[QueryValue::Int(-7)]).unwrap(),
        v_dec(Decimal::from(7))
    );
    // error: wrong type
    assert_eq!(
        r.call("abs", &[QueryValue::Str("x".into())])
            .unwrap_err()
            .code,
        "type_mismatch"
    );
}

#[test]
fn ceil_floor_trunc() {
    let r = reg();
    assert_eq!(r.call("ceil", &[dec("2.1")]).unwrap(), dec("3"));
    assert_eq!(r.call("floor", &[dec("2.9")]).unwrap(), dec("2"));
    assert_eq!(r.call("trunc", &[dec("-2.9")]).unwrap(), dec("-2"));
    // edge: ceil of integer is itself
    assert_eq!(r.call("ceil", &[dec("5")]).unwrap(), dec("5"));
}

#[test]
fn round_default_and_places() {
    let r = reg();
    assert_eq!(r.call("round", &[dec("2.5")]).unwrap(), dec("3"));
    assert_eq!(
        r.call("round", &[dec("2.345"), QueryValue::Int(2)])
            .unwrap(),
        dec("2.35")
    );
    // error: negative decimal places
    assert_eq!(
        r.call("round", &[dec("2.5"), QueryValue::Int(-1)])
            .unwrap_err()
            .code,
        "out_of_range"
    );
}

#[test]
fn sign_and_neg() {
    let r = reg();
    assert_eq!(r.call("sign", &[dec("-9")]).unwrap(), v_int(-1));
    assert_eq!(r.call("sign", &[dec("0")]).unwrap(), v_int(0));
    assert_eq!(r.call("sign", &[dec("4")]).unwrap(), v_int(1));
    assert_eq!(r.call("neg", &[dec("4")]).unwrap(), dec("-4"));
    // error: neg missing arg -> arity
    assert_eq!(r.call("neg", &[]).unwrap_err().code, "arity");
}

#[test]
fn pow_sqrt() {
    let r = reg();
    // 2^10 = 1024
    match r
        .call("pow", &[QueryValue::Int(2), QueryValue::Int(10)])
        .unwrap()
    {
        QueryValue::Dec(d) => assert_eq!(d, Decimal::from(1024)),
        other => panic!("expected Dec, got {other:?}"),
    }
    match r.call("sqrt", &[QueryValue::Int(9)]).unwrap() {
        QueryValue::Dec(d) => assert_eq!(d, Decimal::from(3)),
        other => panic!("expected Dec, got {other:?}"),
    }
    // domain error: sqrt of negative
    assert_eq!(
        r.call("sqrt", &[QueryValue::Int(-1)]).unwrap_err().code,
        "domain"
    );
}

#[test]
fn exp_ln_log() {
    let r = reg();
    // ln(1) == 0
    match r.call("ln", &[QueryValue::Int(1)]).unwrap() {
        QueryValue::Dec(d) => assert_eq!(d, Decimal::ZERO),
        other => panic!("expected Dec, got {other:?}"),
    }
    // exp(0) == 1
    match r.call("exp", &[QueryValue::Int(0)]).unwrap() {
        QueryValue::Dec(d) => assert_eq!(d, Decimal::from(1)),
        other => panic!("expected Dec, got {other:?}"),
    }
    // log base 10 of 1000 == 3
    match r.call("log", &[QueryValue::Int(1000)]).unwrap() {
        QueryValue::Dec(d) => assert_eq!(d.round(), Decimal::from(3)),
        other => panic!("expected Dec, got {other:?}"),
    }
    // log base 2 of 8 == 3
    match r
        .call("log", &[QueryValue::Int(8), QueryValue::Int(2)])
        .unwrap()
    {
        QueryValue::Dec(d) => assert_eq!(d.round(), Decimal::from(3)),
        other => panic!("expected Dec, got {other:?}"),
    }
    // domain error: ln(0)
    assert_eq!(
        r.call("ln", &[QueryValue::Int(0)]).unwrap_err().code,
        "domain"
    );
}

#[test]
fn modulo() {
    let r = reg();
    assert_eq!(
        r.call("mod", &[QueryValue::Int(10), QueryValue::Int(3)])
            .unwrap(),
        dec("1")
    );
    // div by zero
    assert_eq!(
        r.call("mod", &[QueryValue::Int(10), QueryValue::Int(0)])
            .unwrap_err()
            .code,
        "div_by_zero"
    );
}

#[test]
fn clamp() {
    let r = reg();
    assert_eq!(
        r.call("clamp", &[dec("5"), dec("1"), dec("3")]).unwrap(),
        dec("3")
    );
    assert_eq!(
        r.call("clamp", &[dec("0"), dec("1"), dec("3")]).unwrap(),
        dec("1")
    );
    assert_eq!(
        r.call("clamp", &[dec("2"), dec("1"), dec("3")]).unwrap(),
        dec("2")
    );
    // bad bounds: lo > hi
    assert_eq!(
        r.call("clamp", &[dec("2"), dec("3"), dec("1")])
            .unwrap_err()
            .code,
        "bad_bounds"
    );
}

#[test]
fn min_max_nary() {
    let r = reg();
    assert_eq!(
        r.call("min", &[dec("5"), dec("2"), dec("8"), dec("-1")])
            .unwrap(),
        dec("-1")
    );
    assert_eq!(
        r.call("max", &[dec("5"), dec("2"), dec("8"), dec("-1")])
            .unwrap(),
        dec("8")
    );
    // single arg ok
    assert_eq!(r.call("min", &[dec("42")]).unwrap(), dec("42"));
    // error: empty args -> arity (min_args = 1)
    assert_eq!(r.call("max", &[]).unwrap_err().code, "arity");
}

#[test]
fn between() {
    let r = reg();
    assert_eq!(
        r.call("between", &[dec("5"), dec("1"), dec("10")]).unwrap(),
        v_bool(true)
    );
    assert_eq!(
        r.call("between", &[dec("11"), dec("1"), dec("10")])
            .unwrap(),
        v_bool(false)
    );
    // inclusive edges
    assert_eq!(
        r.call("between", &[dec("1"), dec("1"), dec("10")]).unwrap(),
        v_bool(true)
    );
    // bad bounds
    assert_eq!(
        r.call("between", &[dec("5"), dec("10"), dec("1")])
            .unwrap_err()
            .code,
        "bad_bounds"
    );
}

#[test]
fn min_max_cross_type() {
    let r = reg();
    // Numbers (rank 2) < Strings (rank 3), so Int 5 < Str "a".
    assert_eq!(
        r.call("min", &[QueryValue::Int(5), QueryValue::Str("a".into())])
            .unwrap(),
        QueryValue::Int(5)
    );
    assert_eq!(
        r.call("max", &[QueryValue::Int(5), QueryValue::Str("a".into())])
            .unwrap(),
        QueryValue::Str("a".into())
    );
    // Bool (rank 1) < Int (rank 2) < Str (rank 3).
    assert_eq!(
        r.call(
            "min",
            &[
                QueryValue::Str("z".into()),
                QueryValue::Int(10),
                QueryValue::Bool(true)
            ]
        )
        .unwrap(),
        QueryValue::Bool(true)
    );
}

#[test]
fn clamp_cross_type() {
    let r = reg();
    // Clamp a Bool (rank 1) into [Int 0, Str "z"] -> Bool stays (between ranks).
    assert_eq!(
        r.call(
            "clamp",
            &[
                QueryValue::Bool(false),
                QueryValue::Int(0),
                QueryValue::Str("z".into())
            ]
        )
        .unwrap(),
        // Bool rank 1 < Int rank 2 (lo), so clamped up to lo.
        QueryValue::Int(0)
    );
}

#[test]
fn between_cross_type() {
    let r = reg();
    // Int 5 is between Bool false (rank 1) and Str "a" (rank 3).
    assert_eq!(
        r.call(
            "between",
            &[
                QueryValue::Int(5),
                QueryValue::Bool(false),
                QueryValue::Str("a".into())
            ]
        )
        .unwrap(),
        v_bool(true)
    );
    // Bool false is NOT between Int 1 and Str "z" (Bool rank 1 < Int rank 2 = lo).
    assert_eq!(
        r.call(
            "between",
            &[
                QueryValue::Bool(false),
                QueryValue::Int(1),
                QueryValue::Str("z".into())
            ]
        )
        .unwrap(),
        v_bool(false)
    );
}

fn float(value: f64) -> QueryValue {
    QueryValue::F64(value)
}

/// The decimal form of these arguments is zero; their sign must survive.
#[test]
fn a_tiny_float_keeps_its_sign_in_ceil_floor_and_sign() {
    let r = reg();
    for tiny in [1e-30, 1e-300, f64::MIN_POSITIVE, 5e-324] {
        assert_eq!(
            r.call("ceil", &[float(tiny)]).unwrap(),
            dec("1"),
            "{tiny:e}"
        );
        assert_eq!(
            r.call("floor", &[float(-tiny)]).unwrap(),
            dec("-1"),
            "{tiny:e}"
        );
        for (value, function) in [(tiny, "floor"), (-tiny, "ceil")] {
            assert_eq!(
                r.call(function, &[float(value)]).unwrap(),
                dec("0"),
                "{value:e}"
            );
        }
        assert_eq!(
            r.call("sign", &[float(tiny)]).unwrap(),
            v_int(1),
            "{tiny:e}"
        );
        assert_eq!(
            r.call("sign", &[float(-tiny)]).unwrap(),
            v_int(-1),
            "{tiny:e}"
        );
    }
    assert_eq!(r.call("sign", &[float(-0.0)]).unwrap(), v_int(0));
}

#[test]
fn a_tiny_float_stays_a_float_in_abs_neg_and_mod() {
    let r = reg();
    for tiny in [1e-30, 1.5e-20] {
        assert_eq!(r.call("abs", &[float(-tiny)]).unwrap(), float(tiny));
        assert_eq!(r.call("neg", &[float(tiny)]).unwrap(), float(-tiny));
    }
    assert_eq!(
        r.call("mod", &[float(-1e-30), float(1.0)]).unwrap(),
        float(-1e-30)
    );
    assert_eq!(
        r.call("mod", &[float(1.0), float(1e-30)]).unwrap_err().code,
        "out_of_range"
    );
    assert_eq!(
        r.call("mod", &[float(1.0), float(0.0)]).unwrap_err().code,
        "div_by_zero"
    );
}

/// A root below `1e-11` has fewer digits in 28 decimal places than the float.
#[test]
fn square_roots_of_tiny_floats_are_exact() {
    let r = reg();
    for x in [2e-30_f64, 1e-60, 3e-23, f64::MIN_POSITIVE, 5e-324] {
        let x = std::hint::black_box(x);
        assert_eq!(
            r.call("sqrt", &[float(x)]).unwrap(),
            float(x.sqrt()),
            "{x:e}"
        );
    }
    // from here up the decimal holds the root
    for x in [1.5e-22_f64, 2e-22, 5e-21, 2.0] {
        let x = std::hint::black_box(x);
        let QueryValue::Dec(root) = r.call("sqrt", &[float(x)]).unwrap() else {
            panic!("sqrt({x:e}) is not a decimal");
        };
        let read: f64 = root.to_string().parse().unwrap();
        assert_eq!(read.to_bits(), x.sqrt().to_bits(), "{x:e}");
    }
}

#[test]
fn tiny_powers_are_not_zero() {
    let r = reg();
    let (base, exponent) = (std::hint::black_box(10.0_f64), std::hint::black_box(-30.0));
    assert_eq!(
        r.call("pow", &[float(base), float(exponent)]).unwrap(),
        float(base.powf(exponent))
    );
    let x = std::hint::black_box(-100.0_f64);
    assert_eq!(r.call("exp", &[float(x)]).unwrap(), float(x.exp()));
}

/// `abs` accepts a `Big` above `i64::MAX` via `arg_dec`, not `type_mismatch`.
#[test]
fn abs_accepts_big() {
    let r = reg();
    let value = QueryValue::Big(BigInt::from(9_223_372_036_854_775_809u64));
    assert_eq!(r.call("abs", &[value]).unwrap(), dec("9223372036854775809"));
}

/// `arg_i64`, `arg_f64`, and `arg_dec` coerce `Big` values with range checks.
#[test]
fn numeric_extractors_accept_big() {
    let forty_two = QueryValue::Big(BigInt::from(42u64));
    assert_eq!(arg_i64(std::slice::from_ref(&forty_two), 0).unwrap(), 42);
    assert_eq!(arg_f64(std::slice::from_ref(&forty_two), 0).unwrap(), 42.0);
    assert_eq!(arg_dec(&[forty_two], 0).unwrap(), Decimal::from(42));

    let above_max = QueryValue::Big(BigInt::from(9_223_372_036_854_775_809u64));
    assert_eq!(
        arg_dec(std::slice::from_ref(&above_max), 0).unwrap(),
        Decimal::from_str_exact("9223372036854775809").unwrap()
    );
    assert_eq!(
        arg_f64(std::slice::from_ref(&above_max), 0).unwrap(),
        9223372036854775809.0
    );
    assert_eq!(
        arg_i64(std::slice::from_ref(&above_max), 0)
            .unwrap_err()
            .code,
        "out_of_range"
    );

    let huge = QueryValue::Big(BigInt::from(10u128.pow(30)));
    assert_eq!(
        arg_dec(std::slice::from_ref(&huge), 0).unwrap_err().code,
        "out_of_range"
    );
}

/// Only a user's own vouched function may back a functional index, so no
/// stored index holds a value these builtins computed.
#[test]
fn math_builtins_cannot_back_a_functional_index() {
    let r = reg();
    for name in r.names() {
        assert!(!r.get(name).unwrap().is_indexable(), "{name}");
    }
}
