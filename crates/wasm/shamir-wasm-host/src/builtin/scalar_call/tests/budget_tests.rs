//! Size ceilings at the limit and one above, and the fuel the import takes.

use shamir_types::types::value::QueryValue;

use super::support::{data, guest, module, run, wat_bytes, ARGS_AT, NAME_AT};
use crate::builtin::scalar_call::{
    prepare_scalar, scalar_input_fuel, MAX_ITEMS, MAX_SCALAR_ARG_BYTES, MAX_SCALAR_NAME_BYTES,
};
use crate::{test_linker_and_store, FunctionError, WasmEngine, WasmLimits};

const MIB: usize = 1 << 20;
const REPEAT: &[u8] = b"strings/repeat";

/// `["a", count]` with a fixed-width count.
fn repeat_args(count: u32) -> Vec<u8> {
    let mut args = vec![0x92, 0xa1, b'a', 0xce];
    args.extend_from_slice(&count.to_be_bytes());
    args
}

/// `strings/byte_length` of a blob of exactly `args_len` bytes built in the
/// guest: array header, str32 header and `a` filler.
fn long_argument(args_len: usize) -> String {
    let name: &[u8] = b"strings/byte_length";
    let text_len = args_len - 6;
    let mut header = vec![0x91, 0xdb];
    header.extend_from_slice(&(text_len as u32).to_be_bytes());
    let segments = format!(
        "(data (i32.const {NAME_AT}) \"{}\") (data (i32.const {ARGS_AT}) \"{}\")",
        wat_bytes(name),
        wat_bytes(&header)
    );
    let setup = format!(
        "(memory.fill (i32.const {}) (i32.const 97) (i32.const {text_len}))",
        ARGS_AT + 6
    );
    let call = [NAME_AT, name.len() as i32, ARGS_AT, args_len as i32];
    module(40, 2_097_152, &segments, &setup, call)
}

#[tokio::test]
async fn argument_bytes_are_bounded_at_one_mebibyte() {
    assert_eq!(MAX_SCALAR_ARG_BYTES, MIB);
    let value = run(&long_argument(MIB), WasmLimits::default())
        .await
        .expect("the limit is accepted");
    assert_eq!(value, QueryValue::Int((MIB - 6) as i64));
    let error = run(&long_argument(MIB + 1), WasmLimits::default())
        .await
        .expect_err("one byte above is refused");
    assert!(
        error
            .to_string()
            .contains("arguments length 1048577 outside"),
        "{error}"
    );
}

#[tokio::test]
async fn name_bytes_are_bounded() {
    let args = [0x91, 0xa1, b'A'];
    let at_limit = guest(&[b'x'; MAX_SCALAR_NAME_BYTES], &args);
    let error = run(&at_limit, WasmLimits::default())
        .await
        .expect_err("not a function");
    assert!(error.to_string().contains("unknown_function"), "{error}");
    let above = guest(&[b'x'; MAX_SCALAR_NAME_BYTES + 1], &args);
    let error = run(&above, WasmLimits::default())
        .await
        .expect_err("too long");
    assert!(error.to_string().contains("name length 65"), "{error}");
}

#[tokio::test]
async fn a_repeated_string_is_bounded_at_one_mebibyte() {
    let call = |count: u32| {
        let args = repeat_args(count);
        let extents = [NAME_AT, REPEAT.len() as i32, ARGS_AT, args.len() as i32];
        module(32, 65_536, &data(REPEAT, &args), "", extents)
    };
    let value = run(&call(MIB as u32), WasmLimits::default())
        .await
        .expect("the limit is accepted");
    assert!(matches!(&value, QueryValue::Str(text) if text.len() == MIB));
    let error = run(&call(MIB as u32 + 1), WasmLimits::default())
        .await
        .expect_err("one byte above is refused");
    assert!(
        error.to_string().contains("strings/repeat: out_of_range"),
        "{error}"
    );
}

/// Lowercasing grows `İ` from two bytes to three, so the result is checked
/// after the call as well.
#[test]
fn a_lowercased_string_is_bounded_at_one_mebibyte() {
    let lower = |text: String| {
        let args = QueryValue::List(vec![QueryValue::Str(text)])
            .to_bytes()
            .expect("arguments encode");
        prepare_scalar(b"strings/lower", &args).and_then(|call| call.run())
    };
    let at_limit = format!("{}a", "İ".repeat(349_525));
    let encoded = lower(at_limit.clone()).expect("the limit is accepted");
    // str32 header plus the text
    assert_eq!(encoded.len(), MIB + 5);
    let error = lower(format!("{at_limit}a")).expect_err("one byte above is refused");
    assert!(
        error.to_string().contains("strings/lower: out_of_range"),
        "{error}"
    );
}

#[test]
fn fuel_charges_follow_the_argument_and_result_sizes() {
    assert_eq!(scalar_input_fuel(0), 100);
    assert_eq!(scalar_input_fuel(37), 137);
    let fuel = |name: &[u8], args: Vec<QueryValue>| {
        let args = QueryValue::List(args).to_bytes().expect("arguments encode");
        prepare_scalar(name, &args)
            .map(|call| call.output_fuel())
            .expect("checked call")
    };
    let text = || QueryValue::Str("abc".to_string());
    assert_eq!(fuel(b"strings/byte_length", vec![text()]), 9);
    assert_eq!(fuel(b"strings/contains", vec![text(), text()]), 1);
    assert_eq!(fuel(b"strings/lower", vec![text()]), 6);
    assert_eq!(fuel(REPEAT, vec![text(), QueryValue::Int(7)]), 21);
}

/// Fuel one direct `repeat` call of `count` takes from its Store.
async fn consumed(count: u32) -> u64 {
    const BUDGET: u64 = 10_000_000;
    let args = repeat_args(count);
    let extents = [NAME_AT, REPEAT.len() as i32, ARGS_AT, args.len() as i32];
    let wat = module(2, 65_536, &data(REPEAT, &args), "", extents);
    let engine = WasmEngine::new().expect("engine");
    let (linker, mut store) = test_linker_and_store(&engine).expect("linker and store");
    store.set_fuel(BUDGET).expect("fuel");
    store.set_epoch_deadline(u64::MAX);
    let compiled =
        wasmtime::Module::new(engine.engine(), wat::parse_str(&wat).expect("wat")).expect("module");
    let instance = linker
        .instantiate_async(&mut store, &compiled)
        .await
        .expect("instantiate");
    let entry = instance
        .get_typed_func::<(i32, i32), i64>(&mut store, "shamir_call")
        .expect("entry");
    entry.call_async(&mut store, (0, 0)).await.expect("call");
    BUDGET - store.get_fuel().expect("fuel")
}

#[tokio::test]
async fn the_store_pays_for_the_result_before_it_is_built() {
    // same instructions and argument bytes, a thousand more result bytes
    assert_eq!(consumed(1_010).await - consumed(10).await, 1_000);
}

#[tokio::test]
async fn an_unaffordable_result_exhausts_the_fuel() {
    let call = |count: u32| {
        let args = repeat_args(count);
        let extents = [NAME_AT, REPEAT.len() as i32, ARGS_AT, args.len() as i32];
        module(32, 65_536, &data(REPEAT, &args), "", extents)
    };
    let limits = WasmLimits {
        fuel: 100_000,
        ..WasmLimits::default()
    };
    run(&call(10), limits.clone())
        .await
        .expect("a small result fits");
    let error = run(&call(MIB as u32), limits)
        .await
        .expect_err("the result costs more than the budget");
    assert!(matches!(error, FunctionError::FuelExhausted), "got {error}");
}

fn dispatch(name: &str, args: Vec<QueryValue>) -> Result<Vec<u8>, FunctionError> {
    let args = QueryValue::List(args).to_bytes().expect("arguments encode");
    prepare_scalar(name.as_bytes(), &args).and_then(|call| call.run())
}

fn decoded(name: &str, args: Vec<QueryValue>) -> QueryValue {
    let bytes = dispatch(name, args).unwrap_or_else(|error| panic!("{name}: {error}"));
    QueryValue::from_bytes(&bytes).expect("result decodes")
}

fn refused(name: &str, args: Vec<QueryValue>) {
    let error = dispatch(name, args).expect_err("one above the ceiling");
    assert!(
        error.to_string().contains(&format!("{name}: out_of_range")),
        "{error}"
    );
}

fn string_of(length: usize) -> QueryValue {
    QueryValue::Str("a".repeat(length))
}

fn length_of(value: QueryValue) -> usize {
    match value {
        QueryValue::Str(text) => text.len(),
        other => panic!("not a string: {other:?}"),
    }
}

#[test]
fn built_strings_are_bounded_at_one_mebibyte() {
    let half = MIB / 2;
    let concat = |second: usize| vec![string_of(half), string_of(second)];
    assert_eq!(
        length_of(decoded("strings/concat", concat(half))),
        MIB,
        "concat"
    );
    refused("strings/concat", concat(half + 1));

    // every `a` becomes four bytes
    let replace = |count: usize| {
        vec![
            string_of(count),
            string_of(1),
            QueryValue::Str("bbbb".to_string()),
        ]
    };
    assert_eq!(
        length_of(decoded("strings/replace", replace(MIB / 4))),
        MIB,
        "replace"
    );
    refused("strings/replace", replace(MIB / 4 + 1));

    for name in ["strings/pad_left", "strings/pad_right"] {
        let pad = |width: usize| vec![string_of(1), QueryValue::Int(width as i64), string_of(1)];
        assert_eq!(length_of(decoded(name, pad(MIB))), MIB, "{name}");
        refused(name, pad(MIB + 1));
        refused(
            name,
            vec![string_of(1), QueryValue::Int(i64::MAX), string_of(1)],
        );
    }

    // `\u{390}` is two bytes and uppercases to six
    let upper = |count: usize| vec![QueryValue::Str("\u{390}".repeat(count))];
    assert_eq!(
        length_of(decoded("strings/upper", upper(MIB / 6))),
        MIB / 6 * 6,
        "upper"
    );
    refused("strings/upper", upper(MIB / 6 + 1));
}

#[test]
fn lists_and_variadic_arguments_are_bounded() {
    let limit = MAX_ITEMS as usize;
    let split = |pieces: usize| {
        vec![
            QueryValue::Str(",".repeat(pieces - 1)),
            QueryValue::Str(",".to_string()),
        ]
    };
    match decoded("strings/split", split(limit)) {
        QueryValue::List(items) => assert_eq!(items.len(), limit),
        other => panic!("not a list: {other:?}"),
    }
    refused("strings/split", split(limit + 1));

    let concat = |count: usize| vec![string_of(1); count];
    assert_eq!(length_of(decoded("strings/concat", concat(limit))), limit);
    refused("strings/concat", concat(limit + 1));
}
