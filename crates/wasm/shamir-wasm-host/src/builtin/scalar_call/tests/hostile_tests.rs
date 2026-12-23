//! A guest that calls the import directly with bad pointers, lengths, names,
//! encodings, types or sizes is refused; nothing panics.

use shamir_lang::sem::{ScalarType, SCALAR_SIGNATURES};
use shamir_types::types::value::QueryValue;

use super::support::{data, guest, module, run, ARGS_AT, NAME_AT};
use crate::builtin::scalar_call::prepare_scalar;
use crate::{WasmEngine, WasmFunction, WasmLimits};

const LOWER: &[u8] = b"strings/lower";
const REPEAT: &[u8] = b"strings/repeat";
/// `["A"]`.
const ONE_A: &[u8] = &[0x91, 0xa1, b'A'];

async fn assert_refused(label: &str, wat: &str, marker: &str) {
    match run(wat, WasmLimits::default()).await {
        Ok(value) => panic!("{label}: accepted, answered {value:?}"),
        Err(error) => assert!(error.to_string().contains(marker), "{label}: {error}"),
    }
}

#[tokio::test]
async fn a_well_formed_direct_call_is_answered() {
    let value = run(&guest(LOWER, ONE_A), WasmLimits::default())
        .await
        .expect("valid call");
    assert_eq!(value, QueryValue::Str("a".to_string()));
}

#[tokio::test]
async fn names_outside_the_allowlist_are_refused() {
    let names: [(&str, &[u8]); 9] = [
        ("unknown", b"strings/nope"),
        ("source spelling", b"strings::lower"),
        ("staged", b"math/pow"),
        ("regex", b"strings/is_reg_match"),
        ("generator", b"gen/uuid_v4"),
        ("clock", b"datetime/now"),
        ("crypto", b"crypto/argon2id"),
        ("not utf-8", &[0xff, 0xfe]),
        ("empty", b""),
    ];
    for (label, name) in names {
        assert_refused(label, &guest(name, ONE_A), "scalar_call: unknown_function").await;
    }
}

#[tokio::test]
async fn malformed_or_wrongly_typed_arguments_are_refused() {
    let nested = [0x91; 4096];
    let lower: [(&str, &[u8], &str); 18] = [
        ("empty blob", &[], "decode_failed"),
        ("not an array", &[0xa1, b'A'], "decode_failed"),
        ("no arguments", &[0x90], "arity"),
        ("two arguments", &[0x92, 0xa1, b'A', 0xa1, b'B'], "arity"),
        ("huge count", &[0xdd, 0xff, 0xff, 0xff, 0xff], "arity"),
        ("cut string", &[0x91, 0xa5, b'A'], "decode_failed"),
        (
            "huge string",
            &[0x91, 0xdb, 0xff, 0xff, 0xff, 0xff],
            "decode_failed",
        ),
        ("bad utf-8", &[0x91, 0xa1, 0xff], "decode_failed"),
        ("integer", &[0x91, 0x01], "type_mismatch"),
        ("nil", &[0x91, 0xc0], "null_argument"),
        (
            "float",
            &[0x91, 0xcb, 0, 0, 0, 0, 0, 0, 0, 0],
            "type_mismatch",
        ),
        ("binary", &[0x91, 0xc4, 0x01, b'A'], "type_mismatch"),
        ("list", &[0x91, 0x91, 0xa1, b'A'], "type_mismatch"),
        ("map", &[0x91, 0x80], "type_mismatch"),
        ("extension", &[0x91, 0xd4, 0x01, 0x00], "type_mismatch"),
        ("reserved marker", &[0x91, 0xc1], "type_mismatch"),
        ("deep nesting", &nested, "type_mismatch"),
        ("trailing bytes", &[0x91, 0xa1, b'A', 0x00], "decode_failed"),
    ];
    for (label, args, code) in lower {
        let marker = format!("strings/lower: {code}");
        assert_refused(label, &guest(LOWER, args), &marker).await;
    }
}

#[tokio::test]
async fn hostile_counts_are_refused() {
    let repeat: [(&str, &[u8], &str); 6] = [
        (
            "string count",
            &[0x92, 0xa1, b'A', 0xa1, b'B'],
            "type_mismatch",
        ),
        ("boolean count", &[0x92, 0xa1, b'A', 0xc3], "type_mismatch"),
        (
            "beyond i64",
            &[
                0x92, 0xa1, b'A', 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ],
            "out_of_range",
        ),
        ("negative", &[0x92, 0xa1, b'A', 0xff], "out_of_range"),
        (
            "minimum",
            &[0x92, 0xa1, b'A', 0xd3, 0x80, 0, 0, 0, 0, 0, 0, 0],
            "out_of_range",
        ),
        (
            "maximum",
            &[
                0x92, 0xa1, b'A', 0xcf, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ],
            "out_of_range",
        ),
    ];
    for (label, args, code) in repeat {
        let marker = format!("strings/repeat: {code}");
        assert_refused(label, &guest(REPEAT, args), &marker).await;
    }
}

#[tokio::test]
async fn bad_pointers_and_lengths_are_refused() {
    let name_len = LOWER.len() as i32;
    let args_len = ONE_A.len() as i32;
    // two pages
    let end = 131_072;
    let outside = "scalar_call: pointer outside guest memory";
    let cases: [(&str, [i32; 4], &str); 10] = [
        ("negative name", [-1, name_len, ARGS_AT, args_len], outside),
        ("negative args", [NAME_AT, name_len, -1, args_len], outside),
        (
            "name past end",
            [end - 1, name_len, ARGS_AT, args_len],
            outside,
        ),
        ("args past end", [NAME_AT, name_len, end, 1], outside),
        ("args overflow", [NAME_AT, name_len, i32::MAX, 4], outside),
        (
            "negative name length",
            [NAME_AT, -1, ARGS_AT, args_len],
            "name length -1 outside",
        ),
        (
            "long name",
            [NAME_AT, 65, ARGS_AT, args_len],
            "name length 65 outside",
        ),
        (
            "negative args length",
            [NAME_AT, name_len, ARGS_AT, -1],
            "arguments length -1 outside",
        ),
        (
            "huge args length",
            [NAME_AT, name_len, ARGS_AT, i32::MAX],
            "arguments length",
        ),
        (
            "args beyond memory",
            [NAME_AT, name_len, ARGS_AT, 1 << 20],
            outside,
        ),
    ];
    for (label, call, marker) in cases {
        let wat = module(2, 65_536, &data(LOWER, ONE_A), "", call);
        assert_refused(label, &wat, marker).await;
    }
}

#[test]
fn a_wrong_import_signature_does_not_load() {
    let wat = r#"(module
  (import "shamir_host" "scalar_call" (func (param i32 i32 i32) (result i64)))
  (memory (export "memory") 1)
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 0))
  (func (export "shamir_call") (param i32 i32) (result i64) (i64.const 0)))"#;
    let engine = std::sync::Arc::new(WasmEngine::new().expect("engine"));
    let error = match WasmFunction::from_wat(engine, wat, WasmLimits::default()) {
        Ok(_) => panic!("a three-argument scalar_call loaded"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("scalar_call"), "{error}");
}

#[test]
fn mutated_argument_blobs_never_panic() {
    let seeds: [(&[u8], &[u8]); 10] = [
        (LOWER, &[0x91, 0xd9, 0x03, b'A', b'b', b'C']),
        (REPEAT, &[0x92, 0xa2, b'a', b'b', 0xcd, 0x00, 0x09]),
        (
            b"strings/concat",
            &[0x93, 0xa1, b'a', 0xa0, 0xa2, b'b', b'c'],
        ),
        (
            b"strings/replace",
            &[0x93, 0xa3, b'a', b'b', b'a', 0xa1, b'a', 0xa2, b'x', b'y'],
        ),
        (
            b"strings/split",
            &[0x92, 0xa3, b'a', b',', b'b', 0xa1, b','],
        ),
        (
            b"strings/pad_left",
            &[0x93, 0xa1, b'a', 0xcd, 0x00, 0x09, 0xa1, b'-'],
        ),
        (b"math/floor", &[0x91, 0xcb, 0x40, 0x04, 0, 0, 0, 0, 0, 0]),
        (b"math/sqrt", &[0x91, 0xcb, 0x40, 0x00, 0, 0, 0, 0, 0, 0]),
        (b"math/mod", &[0x92, 0xd3, 0x80, 0, 0, 0, 0, 0, 0, 0, 0xff]),
        (
            b"math/clamp",
            &[0x93, 0xcc, 0xc8, 0xd0, 0x80, 0xcd, 0x01, 0x00],
        ),
    ];
    let mut state = 0x5eed_9876_u64;
    for (name, seed) in seeds {
        for _ in 0..4_000 {
            let mut blob = seed.to_vec();
            for _ in 0..3 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let at = (state % blob.len() as u64) as usize;
                blob[at] = (state >> 32) as u8;
            }
            blob.truncate(1 + (state >> 40) as usize % blob.len());
            // any outcome is fine as long as it is returned
            let _ = prepare_scalar(name, &blob).and_then(|call| call.run());
        }
    }
}

/// A nil argument is the kind-2 refusal in every position of every builtin.
#[test]
fn a_null_argument_is_refused_everywhere() {
    for signature in SCALAR_SIGNATURES {
        let good: Vec<QueryValue> = signature
            .params
            .iter()
            .map(|kind| match kind {
                ScalarType::I64 | ScalarType::Number => QueryValue::Int(1),
                ScalarType::F64 => QueryValue::F64(1.0),
                _ => QueryValue::Str("a".to_string()),
            })
            .collect();
        // a variadic builtin also gets a repeated argument
        let extra = usize::from(signature.variadic);
        for position in 0..good.len() + extra {
            let mut args = good.clone();
            if position == args.len() {
                args.push(QueryValue::Null);
            } else {
                args[position] = QueryValue::Null;
            }
            let args = QueryValue::List(args).to_bytes().expect("arguments encode");
            let error = match prepare_scalar(signature.name.as_bytes(), &args) {
                Ok(_) => panic!("{}: nil accepted", signature.name),
                Err(error) => error.to_string(),
            };
            let marker = format!("guest invalid argument: {}: null_argument", signature.name);
            assert!(error.contains(&marker), "{error}");
        }
    }
}
