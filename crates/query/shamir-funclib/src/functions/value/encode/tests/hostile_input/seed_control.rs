//! Accepted-seed control: `decode(encode(x)) == x` compared as decoded values
//! (lossless kinds), re-encoding stability for every seed, and canonical byte
//! checks — all through the public registry functions `to_json` / `parse_json`.

use crate::registry::ScalarRegistry;
use shamir_types::types::value::QueryValue;

use super::support::{guarded, seed_corpus};

fn reg() -> ScalarRegistry {
    let mut r = ScalarRegistry::new();
    crate::encode::register(&mut r);
    r
}

/// Lossless round-trip kinds per the encode module contract (encode/core.rs
/// doc comment): Null/Bool/Int/finite F64/Str/List/Map. Dec/Big/Set/Bin decay.
fn lossless(v: &QueryValue) -> bool {
    match v {
        QueryValue::Null
        | QueryValue::Bool(_)
        | QueryValue::Int(_)
        | QueryValue::Str(_)
        | QueryValue::List(_)
        | QueryValue::Map(_) => true,
        QueryValue::F64(x) => x.is_finite(),
        _ => false,
    }
}

fn as_str(v: QueryValue, case: &str) -> String {
    match v {
        QueryValue::Str(t) => t,
        other => panic!("{case}: expected Str, got {other:?}"),
    }
}

#[test]
fn seed_control_decode_encode_roundtrip() {
    for (i, (text, value)) in seed_corpus().into_iter().enumerate() {
        let case = format!("seed_control[{i}] {text}");
        let lossless_seed = lossless(&value);
        let expect_text = text.clone();
        let text2 = text.clone();
        guarded(case.clone(), text2, move || {
            let r = reg();
            let enc = r
                .call("to_json", std::slice::from_ref(&value))
                .unwrap_or_else(|e| panic!("{case}: to_json failed: {e:?}"));
            let encoded = as_str(enc, &case);
            assert_eq!(encoded, expect_text, "{case}: encoder bytes not canonical");
            let dec = r
                .call("parse_json", &[QueryValue::Str(encoded)])
                .unwrap_or_else(|e| panic!("{case}: parse_json refused a seed: {e:?}"));
            if lossless_seed {
                assert_eq!(dec, value, "{case}: decoded value differs from seed");
            }
            // Clone before the move into the registry call: `dec` is still
            // needed below for the stability comparison.
            let dec_for_re = dec.clone();
            let re = r
                .call("to_json", &[dec_for_re])
                .unwrap_or_else(|e| panic!("{case}: re-encode failed: {e:?}"));
            let re_text = as_str(re, &case);
            let dec2 = r
                .call("parse_json", &[QueryValue::Str(re_text)])
                .unwrap_or_else(|e| panic!("{case}: re-parse refused: {e:?}"));
            assert_eq!(dec2, dec, "{case}: not stable under re-encode");
        });
    }
}

#[test]
fn to_json_nonfinite_f64_documented_null() {
    let r = reg();
    let enc = r
        .call("to_json", &[QueryValue::F64(f64::INFINITY)])
        .expect("to_json_nonfinite_f64_documented_null: to_json failed");
    assert_eq!(
        enc,
        QueryValue::Str("null".to_string()),
        "nonfinite F64 documents as null (encode/core.rs contract)"
    );
}
