//! The `math` builtins against `ScalarRegistry::call`, over boundary and
//! seeded values, tiny magnitudes included, and the calls they refuse.

use std::sync::Arc;

use shamir_lang::{compile, CompileOptions};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::builtin::builtin_scalars;
use crate::builtin::scalar_call::prepare_scalar;
use crate::{FnBatch, FnCtx, Params, ShamirFunction, WasmEngine, WasmFunction, WasmLimits};

/// Deterministic xorshift64*.
struct Prng(u64);

impl Prng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

const INT_BOUNDARIES: [i64; 11] = [
    i64::MIN,
    i64::MIN + 1,
    -1_000_000_000_000,
    -2,
    -1,
    0,
    1,
    2,
    1_000_000_000_000,
    i64::MAX - 1,
    i64::MAX,
];

/// Ties of `round`, the ends of `i64` and of the decimal range, and values
/// below what a decimal holds.
const FLOAT_BOUNDARIES: [f64; 31] = [
    0.0,
    -0.0,
    0.5,
    -0.5,
    1.5,
    -1.5,
    2.5,
    -2.5,
    0.499_999_999_999_999_94,
    0.999_999_999_999_999_9,
    1e-20,
    -1e-20,
    4_503_599_627_370_495.5,
    9_007_199_254_740_994.0,
    9.223_372_036_854_775e18,
    -9.223_372_036_854_776e18,
    9.223_372_036_854_776e18,
    1e22,
    1e28,
    7.9e28,
    1e29,
    1e57,
    1e300,
    f64::MAX,
    f64::MIN,
    1e-30,
    -1e-30,
    1e-60,
    f64::MIN_POSITIVE,
    5e-324,
    -5e-324,
];

fn int_vectors() -> Vec<i64> {
    let mut vectors = INT_BOUNDARIES.to_vec();
    let mut prng = Prng(0x5eed_9876_abcd_0001);
    for _ in 0..24 {
        vectors.push(prng.next() as i64);
        vectors.push((prng.next() % 2001) as i64 - 1000);
    }
    vectors
}

/// Finite values: the boundaries, random bit patterns and small fractions.
fn float_vectors() -> Vec<f64> {
    let mut vectors = FLOAT_BOUNDARIES.to_vec();
    let mut prng = Prng(0x5eed_9876_abcd_0002);
    while vectors.len() < 90 {
        let value = f64::from_bits(prng.next());
        if value.is_finite() {
            vectors.push(value);
        }
        vectors.push(((prng.next() % 2_000_001) as i64 - 1_000_000) as f64 / 128.0);
    }
    vectors
}

fn load(engine: &Arc<WasmEngine>, source: &str) -> WasmFunction {
    let module = compile(source, &CompileOptions::default())
        .unwrap_or_else(|error| panic!("{source}: {error:?}"));
    WasmFunction::from_binary(Arc::clone(engine), &module.wasm, WasmLimits::default())
        .expect("module loads")
}

/// The guest writes negative zero as zero.
fn unsigned_zero(value: QueryValue) -> QueryValue {
    match value {
        QueryValue::F64(number) => QueryValue::F64(number + 0.0),
        other => other,
    }
}

/// The registry result as the language type `result` holds it, converted here
/// independently of the host: `Err` is the refusal code.
fn language_form(result: &str, value: QueryValue) -> Result<QueryValue, String> {
    let decimal = match value {
        QueryValue::Dec(decimal) => decimal,
        other => return Ok(unsigned_zero(other)),
    };
    let text = decimal.to_string();
    match result {
        "i64" => text
            .parse()
            .map(QueryValue::Int)
            .map_err(|_| "out_of_range".to_string()),
        _ => text
            .parse()
            .map(|number| unsigned_zero(QueryValue::F64(number)))
            .map_err(|_| "out_of_range".to_string()),
    }
}

/// Runs the module and the registry on the same arguments and compares the
/// encoded results byte for byte, and the dispatch bytes exactly.
async fn agree(function: &WasmFunction, name: &str, result: &str, args: &[(&str, QueryValue)]) {
    let values: Vec<QueryValue> = args
        .iter()
        .map(|(_, value)| unsigned_zero(value.clone()))
        .collect();
    let params: TMap<String, QueryValue> = args
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    let expected = builtin_scalars()
        .call(name, &values)
        .map_err(|error| error.code)
        .and_then(|value| language_form(result, value));
    let actual = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
        .await;
    match (expected, actual) {
        (Ok(expected), Ok(actual)) => {
            let expected = expected.to_bytes().expect("result encodes");
            assert_eq!(
                actual.to_bytes().expect("result encodes"),
                expected,
                "{name}({args:?})"
            );
            let encoded = QueryValue::List(values)
                .to_bytes()
                .expect("arguments encode");
            let direct = prepare_scalar(name.as_bytes(), &encoded)
                .and_then(|call| call.run())
                .expect("dispatch succeeds");
            assert_eq!(direct, expected, "{name}({args:?})");
        }
        (Err(code), Err(actual)) => {
            let marker = format!("guest invalid argument: {name}: {code}");
            assert!(
                actual.to_string().contains(&marker),
                "{name}({args:?}): {actual}"
            );
        }
        (expected, actual) => panic!("{name}({args:?}): {expected:?} against {actual:?}"),
    }
}

#[tokio::test]
async fn integer_functions_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    for plain in ["abs", "neg", "sign"] {
        let function = load(
            &engine,
            &format!("@entry scalar probe(a: i64) -> i64 {{ return math::{plain}(a); }}"),
        );
        for a in int_vectors() {
            let name = format!("math/{plain}");
            agree(&function, &name, "i64", &[("a", QueryValue::Int(a))]).await;
        }
    }
    let remainder = load(
        &engine,
        "@entry scalar probe(a: i64, b: i64) -> i64 { return math::mod(a, b); }",
    );
    let vectors = int_vectors();
    for a in INT_BOUNDARIES {
        for &b in vectors.iter().take(16) {
            let args = [("a", QueryValue::Int(a)), ("b", QueryValue::Int(b))];
            agree(&remainder, "math/mod", "i64", &args).await;
        }
    }
}

#[tokio::test]
async fn rounding_and_square_roots_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    for (plain, result) in [
        ("ceil", "i64"),
        ("floor", "i64"),
        ("round", "i64"),
        ("trunc", "i64"),
        ("sqrt", "f64"),
    ] {
        let function = load(
            &engine,
            &format!("@entry scalar probe(x: f64) -> {result} {{ return math::{plain}(x); }}"),
        );
        for x in float_vectors() {
            let name = format!("math/{plain}");
            agree(&function, &name, result, &[("x", QueryValue::F64(x))]).await;
        }
    }
}

/// The admitted square roots are the IEEE ones, to the last bit.
#[test]
fn square_roots_are_correctly_rounded() {
    let mut vectors = float_vectors();
    vectors.extend([1.5e-22, 2e-30, 1e-20, 2.0, 3.0, 1e-19]);
    for x in vectors {
        if x.is_sign_negative() || x >= 6.2e57 {
            continue;
        }
        let args = QueryValue::List(vec![QueryValue::F64(x)])
            .to_bytes()
            .expect("arguments encode");
        let answer = prepare_scalar(b"math/sqrt", &args)
            .and_then(|call| call.run())
            .unwrap_or_else(|error| panic!("sqrt({x:e}): {error}"));
        let value = QueryValue::from_bytes(&answer).expect("answer decodes");
        let QueryValue::F64(root) = value else {
            panic!("sqrt({x:e}): {value:?}");
        };
        assert_eq!(root.to_bits(), x.sqrt().to_bits(), "sqrt({x:e})");
    }
}

#[tokio::test]
async fn ordering_functions_agree_with_the_registry_over_both_number_types() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let ints: Vec<QueryValue> = int_vectors().into_iter().map(QueryValue::Int).collect();
    let floats: Vec<QueryValue> = float_vectors().into_iter().map(QueryValue::F64).collect();
    for (ty, vectors) in [("i64", ints), ("f64", floats)] {
        let header = format!("@entry scalar probe(a: {ty}, b: {ty}, c: {ty})");
        let functions = [
            ("math/min", ty, "math::min(a, b, c)"),
            ("math/max", ty, "math::max(a, b, c)"),
            ("math/clamp", ty, "math::clamp(a, b, c)"),
            ("math/between", "bool", "math::between(a, b, c)"),
        ];
        let loaded: Vec<(&str, &str, WasmFunction)> = functions
            .into_iter()
            .map(|(name, result, call)| {
                let source = format!("{header} -> {result} {{ return {call}; }}");
                (name, result, load(&engine, &source))
            })
            .collect();
        let mut prng = Prng(0x5eed_9876_abcd_0003);
        for round in 0..120 {
            let mut pick = || vectors[(prng.next() % vectors.len() as u64) as usize].clone();
            let (a, b) = (pick(), pick());
            // ties, and ties of the signed zeros
            let c = match round % 4 {
                0 => a.clone(),
                1 => b.clone(),
                _ => pick(),
            };
            let args = [("a", a), ("b", b), ("c", c)];
            for (name, result, function) in &loaded {
                agree(function, name, result, &args).await;
            }
        }
    }
    let single = load(
        &engine,
        "@entry scalar probe(a: f64) -> f64 { return math::max(a); }",
    );
    for x in [0.0, -0.0, 1.5] {
        agree(&single, "math/max", "f64", &[("a", QueryValue::F64(x))]).await;
    }
}

fn dispatch(name: &str, args: Vec<QueryValue>) -> Result<QueryValue, String> {
    let bytes = QueryValue::List(args).to_bytes().expect("arguments encode");
    let answer = prepare_scalar(name.as_bytes(), &bytes)
        .and_then(|call| call.run())
        .map_err(|error| error.to_string())?;
    Ok(QueryValue::from_bytes(&answer).expect("answer decodes"))
}

fn assert_code(name: &str, args: Vec<QueryValue>, code: &str) {
    let label = format!("{name}({args:?})");
    let error = dispatch(name, args).expect_err(&label);
    let marker = format!("guest invalid argument: {name}: {code}");
    assert!(error.contains(&marker), "{label}: {error}");
}

/// Tiny arguments answer exactly, and what does not fit a type is refused.
#[test]
fn tiny_values_are_exact_and_unrepresentable_results_are_refused() {
    let float = |value: f64| vec![QueryValue::F64(value)];
    for (name, x, expected) in [
        ("math/floor", -1e-30, -1),
        ("math/floor", 1e-30, 0),
        ("math/ceil", 1e-30, 1),
        ("math/ceil", -1e-30, 0),
        ("math/trunc", -1e-30, 0),
        ("math/round", 1e-30, 0),
    ] {
        assert_eq!(
            dispatch(name, float(x)),
            Ok(QueryValue::Int(expected)),
            "{name}({x:e})"
        );
    }
    for x in [1e-60_f64, 2e-30] {
        let x = std::hint::black_box(x);
        assert_eq!(
            dispatch("math/sqrt", float(x)),
            Ok(QueryValue::F64(x.sqrt()))
        );
    }
    assert_code("math/sqrt", float(-1.0), "domain");
    assert_code("math/sqrt", float(-1e-30), "domain");
    assert_code("math/sqrt", float(1e58), "out_of_range");

    let min = vec![QueryValue::Int(i64::MIN)];
    assert_code("math/abs", min.clone(), "out_of_range");
    assert_code("math/neg", min, "out_of_range");
    assert_code(
        "math/floor",
        float(9.223_372_036_854_776e18),
        "out_of_range",
    );
    assert_eq!(
        dispatch("math/floor", float(-9.223_372_036_854_776e18)),
        Ok(QueryValue::Int(i64::MIN))
    );
    let zero_divisor = vec![QueryValue::Int(1), QueryValue::Int(0)];
    assert_code("math/mod", zero_divisor, "div_by_zero");
}

/// A hand-written module cannot widen what a builtin takes.
#[test]
fn numeric_arguments_of_the_wrong_form_are_refused() {
    let int = || QueryValue::Int(1);
    let float = || QueryValue::F64(1.5);
    assert_code("math/floor", vec![int()], "type_mismatch");
    assert_code("math/sqrt", vec![int()], "type_mismatch");
    assert_code("math/abs", vec![float()], "type_mismatch");
    assert_code("math/sign", vec![float()], "type_mismatch");
    assert_code("math/min", vec![int(), float()], "type_mismatch");
    assert_code("math/max", vec![float(), float(), int()], "type_mismatch");
    assert_code("math/between", vec![int(), int(), float()], "type_mismatch");
    assert_code("math/min", vec![QueryValue::Bool(true)], "type_mismatch");
    assert_code("math/min", vec![QueryValue::Null], "null_argument");
    assert_code("math/min", Vec::new(), "arity");
    assert_code("math/round", vec![float(), int()], "arity");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_code("math/floor", vec![QueryValue::F64(bad)], "out_of_range");
        assert_code(
            "math/max",
            vec![float(), QueryValue::F64(bad)],
            "out_of_range",
        );
    }
    // a float32 is not the form the guest writes
    let float32 = [0x91, 0xca, 0x3f, 0x80, 0x00, 0x00];
    let error = prepare_scalar(b"math/floor", &float32)
        .and_then(|call| call.run())
        .expect_err("float32");
    assert!(error.to_string().contains("type_mismatch"), "{error}");
}

/// NaN and infinities arise inside the guest and stop at its encoder.
#[tokio::test]
async fn a_non_finite_value_never_leaves_the_guest() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    for (result, call) in [
        ("i64", "math::floor(x / x)"),
        ("f64", "math::sqrt(1.0 / x)"),
        ("f64", "math::max(x, 1.0 / x)"),
        ("bool", "math::between(x / x, 0.0, 1.0)"),
    ] {
        let source = format!("@entry scalar probe(x: f64) -> {result} {{ return {call}; }}");
        let function = load(&engine, &source);
        let params: TMap<String, QueryValue> = [("x".to_string(), QueryValue::F64(0.0))]
            .into_iter()
            .collect();
        let error = function
            .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
            .await
            .expect_err(call);
        assert!(
            error.to_string().contains("guest codec: nonfin"),
            "{call}: {error}"
        );
    }
}
