//! Mutational lattice for `parse_json`: the EMPTY prefix and every proper
//! prefix, single-byte replacements (00 / 7f / 80 / ff) at every offset, and
//! pseudo-random ASCII strings — every case asserts a typed outcome and
//! differential equality with `serde_json::Value`.

use crate::registry::ScalarRegistry;
use shamir_types::types::value::QueryValue;

use super::support::{guarded, hex_head, next_utf8_string, s, seed_corpus, XorShift};

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0x7f, 0x80, 0xff];
const RANDOM_CASES: usize = 64;

fn reg() -> ScalarRegistry {
    let mut r = ScalarRegistry::new();
    crate::encode::register(&mut r);
    r
}

/// Assert the `parse_json` outcome for one hostile text: a typed refusal
/// (`decode_failed`) or an Ok whose value is stable under re-encode and
/// equal (as a `serde_json::Value`) to what serde parses from the same text.
fn assert_outcome(case: String, text: String) {
    let r = reg();
    let outcome = r.call("parse_json", &[s(&text)]);
    let serde_ok = serde_json::from_str::<serde_json::Value>(&text).is_ok();
    match outcome {
        Err(e) => {
            assert_eq!(
                e.code,
                "decode_failed",
                "{case}: unexpected error code, hex={}",
                hex_head(text.as_bytes())
            );
            assert!(
                !serde_ok,
                "{case}: FINDING parse_json refuses what serde_json::Value accepts, hex={}",
                hex_head(text.as_bytes())
            );
        }
        Ok(v) => {
            let re = r
                .call("to_json", std::slice::from_ref(&v))
                .unwrap_or_else(|e| panic!("{case}: to_json failed: {e:?}"));
            let QueryValue::Str(re_text) = re else {
                panic!(
                    "{case}: to_json did not return Str, hex={}",
                    hex_head(text.as_bytes())
                );
            };
            let dec2 = r
                .call("parse_json", &[QueryValue::Str(re_text.clone())])
                .unwrap_or_else(|e| panic!("{case}: re-parse refused: {e:?}"));
            assert_eq!(dec2, v, "{case}: not stable under re-encode");
            let sv = serde_json::from_str::<serde_json::Value>(&text).unwrap_or_else(|e| {
                panic!("{case}: FINDING parse_json accepted what serde_json refused: {e}")
            });
            let rv = serde_json::from_str::<serde_json::Value>(&re_text)
                .unwrap_or_else(|e| panic!("{case}: re-encode not re-parsable: {e}"));
            assert_eq!(rv, sv, "{case}: parse_json diverges from serde_json::Value");
        }
    }
}

#[test]
fn parse_json_prefix_and_replacement_lattice() {
    for (si, (seed, _value)) in seed_corpus().into_iter().enumerate() {
        let mut cases: Vec<(String, String)> = Vec::new();
        cases.push((format!("seed[{si}]"), seed.clone()));
        cases.push((format!("empty_prefix[{si}]"), String::new()));
        for (pi, _) in seed.as_bytes().iter().enumerate() {
            // Build prefix candidates as BYTES and validate UTF-8: slicing
            // the seed `&str` at an arbitrary byte offset would panic on a
            // non-char-boundary, and the public API takes `&str`
            // (`QueryValue::Str(String)`), so invalid byte strings cannot
            // be passed. Skip invalid-UTF-8 prefixes; keep the offset in
            // the case label.
            if let Ok(prefix) = std::str::from_utf8(&seed.as_bytes()[..pi]) {
                cases.push((format!("prefix[{si}:{pi}]"), prefix.to_string()));
            }
        }
        for (oi, _) in seed.as_bytes().iter().enumerate() {
            for byte in REPLACEMENT_BYTES {
                let mut bytes = seed.as_bytes().to_vec();
                if bytes[oi] == byte {
                    continue; // a "flip" that does not change the byte: skip
                }
                bytes[oi] = byte;
                // Invalid-UTF-8 mutants are unreachable: both entry points
                // take a `&str` (QueryValue::Str is a Rust String), so those
                // byte strings cannot reach either parser via the registry.
                if let Ok(text) = String::from_utf8(bytes) {
                    cases.push((format!("replace[{si}:{oi}:{byte:#04x}]"), text));
                }
            }
        }
        for (case, text) in cases {
            let c = case.clone();
            let t = text.clone();
            guarded(case, text, move || assert_outcome(c, t));
        }
    }
}

#[test]
fn parse_json_random_ascii_typed_outcome() {
    let mut rng = XorShift::new(0x5EED_C0DE);
    for i in 0..RANDOM_CASES {
        let len: usize = (rng.next_u64() as usize % 64) + 1;
        let mut bytes: Vec<u8> = Vec::with_capacity(len);
        for _ in 0..len {
            bytes.push(rng.next_ascii());
        }
        let text = String::from_utf8(bytes).expect("random ascii is utf-8");
        let case = format!("random[{i}]");
        let text2 = text.clone();
        guarded(case.clone(), text2, move || assert_outcome(case, text));
    }
}

#[test]
fn parse_json_random_valid_utf8_typed_outcome() {
    // Deterministic pseudo-random VALID UTF-8 documents (arbitrary scalar
    // values, surrogate code points re-drawn because `String` cannot hold
    // them). Invalid UTF-8 byte strings are unreachable by construction:
    // the public boundary is `QueryValue::Str(String)` (shamir-types
    // src/types/value.rs), so no unsafe invalid-UTF-8 corpus is possible or
    // needed.
    let mut rng = XorShift::new(0x0EFD_BEEF_u64);
    for i in 0..RANDOM_CASES {
        let len = (rng.next_u64() as usize % 64) + 1;
        let text = next_utf8_string(&mut rng, len);
        let case = format!("random_utf8[{i}]");
        let text2 = text.clone();
        guarded(case.clone(), text2, move || assert_outcome(case, text));
    }
}
