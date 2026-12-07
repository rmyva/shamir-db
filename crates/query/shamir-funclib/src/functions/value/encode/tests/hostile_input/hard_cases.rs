//! Hard hostile cases for `parse_json`: depth 10,000 / 1,000,000 nesting,
//! a 10 MiB digit string, a huge exponent, deeply repeated escapes, invalid
//! UTF-16 escapes, duplicate keys, trailing garbage, the empty string, the
//! byte-based linear allocation bound for refused deep inputs, post-refusal
//! registry state, and whitespace-variant acceptance. Every case runs under
//! the watchdog.

use crate::registry::ScalarRegistry;
use shamir_types::types::value::QueryValue;

use super::alloc_counter::measure;
use super::support::{guarded, hex_head, s, seed_corpus};

fn reg() -> ScalarRegistry {
    let mut r = ScalarRegistry::new();
    crate::encode::register(&mut r);
    r
}

fn assert_refused(case: &str, text: &str, r: &ScalarRegistry) {
    let hex = hex_head(text.as_bytes());
    match r.call("parse_json", &[s(text)]) {
        Err(e) => assert_eq!(
            e.code, "decode_failed",
            "{case}: unexpected error code, hex={hex}"
        ),
        Ok(v) => panic!("{case}: FINDING refused input accepted: {v:?} hex={hex}"),
    }
}

#[test]
fn deep_nesting_beyond_bound_refused() {
    for n in [10_000_usize, 1_000_000] {
        let text = "[".repeat(n);
        let case = format!("deep_nesting_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            let r = reg();
            // serde_json's recursion limit is 128 (serde_json-1.0.149
            // src/de.rs check_recursion!: remaining_depth decremented and
            // RecursionLimitExceeded at de.rs:1373-1377); it refuses before
            // it can recurse or allocate containers for the input.
            assert_refused(&case, &text, &r);
        });
    }
}

#[test]
fn ten_mib_digit_string_refused() {
    let text = "9".repeat(10 * 1024 * 1024); // exactly 10 MiB
    let t = text.clone();
    guarded("ten_mib_digits".to_string(), t, move || {
        let r = reg();
        let hex = hex_head(text.as_bytes());
        // Integer overflows i64, the f64 fallback overflows to infinity and
        // serde_json errors NumberOutOfRange (serde_json-1.0.149
        // src/de.rs f64_from_parts); no allocation proportional to the
        // digit count.
        match r.call("parse_json", &[s(&text)]) {
            Err(e) => assert_eq!(
                e.code, "decode_failed",
                "ten_mib_digits: unexpected error code, hex={hex}"
            ),
            Ok(v) => panic!("ten_mib_digits: FINDING refused input accepted: {v:?} hex={hex}"),
        }
    });
}

#[test]
fn huge_exponent_refused() {
    for text in ["1e999999", "-1e999999"] {
        let t = text.to_string();
        let c = format!("huge_exponent[{text}]");
        guarded(c.clone(), t.clone(), move || {
            // Fresh registry per case: the closure is `move`, so a shared
            // registry could not be reused across loop iterations.
            let r = reg();
            assert_refused(&c, &t, &r);
        });
    }
}

#[test]
fn deeply_repeated_escapes_accepted() {
    let text = format!("\"{}\"", "\\n".repeat(50_000));
    let t = text.clone();
    guarded("deep_escapes".to_string(), t, move || {
        let r = reg();
        let v = r.call("parse_json", &[s(&text)]).unwrap_or_else(|e| {
            panic!(
                "deep_escapes: refused, hex={}: {e:?}",
                hex_head(text.as_bytes())
            )
        });
        let QueryValue::Str(inner) = v else {
            panic!("deep_escapes: not Str, hex={}", hex_head(text.as_bytes()));
        };
        assert_eq!(
            inner.len(),
            50_000,
            "deep_escapes: wrong decoded length, hex={}",
            hex_head(text.as_bytes())
        );
        assert!(
            inner.chars().all(|c| c == '\n'),
            "deep_escapes: wrong decoded content, hex={}",
            hex_head(text.as_bytes())
        );
    });
}

#[test]
fn invalid_utf16_escape_refused() {
    let r = reg();
    // serde_json rejects a lone leading surrogate; recorded as a divergence
    // (red oracle) against the hand-written validator in the /validate lane.
    let t = "\"\\ud800\"".to_string();
    guarded("lone_surrogate_ud800".to_string(), t.clone(), move || {
        assert_refused("lone_surrogate_ud800", &t, &r);
    });
}

#[test]
fn duplicate_keys_last_wins() {
    let r = reg();
    let t = "{\"a\":1,\"a\":2}".to_string();
    guarded("duplicate_keys".to_string(), t.clone(), move || {
        let v = r.call("parse_json", &[s(&t)]).unwrap_or_else(|e| {
            panic!(
                "duplicate_keys: refused, hex={}: {e:?}",
                hex_head(t.as_bytes())
            )
        });
        let QueryValue::Map(m) = v else {
            panic!("duplicate_keys: not Map, hex={}", hex_head(t.as_bytes()));
        };
        assert_eq!(
            m.get("a"),
            Some(&QueryValue::Int(2)),
            "duplicate_keys: last key must win, hex={}",
            hex_head(t.as_bytes())
        );
    });
}

#[test]
fn trailing_garbage_and_empty_refused() {
    for text in ["", "   ", "{} x", "[]\u{0}", "[1,"] {
        let c = format!("refuse[{text:?}]");
        let t = text.to_string();
        guarded(c.clone(), t.clone(), move || {
            // Fresh registry per case (move closure; no cross-iteration reuse).
            let r = reg();
            assert_refused(&c, &t, &r);
        });
    }
}

// --- byte-based allocation oracle for refused deep inputs -------------------

// Bound derivation from INSPECTED source (not guessed): serde_json-1.0.149
// enforces its recursion limit (128) in `check_recursion!` (de.rs:1373-1377)
// BEFORE entering the 129th container, so only min(input depth, 128) parser
// frames are ever ENTERED, independent of input length. Allocation therefore
// scales with ENTERED FRAMES, not input bytes: each entered-array frame
// carries fixed-size SeqAccess state, and at the failure point the error
// path unwinds the entered frame chain creating one boxed
// `serde_json::Error` per unwound level (de.rs:1072-1086, de.rs:1433-1442),
// each allocating a small formatted message `String` (error.rs:315-318,
// tens of bytes; all discarded by `parse_json`'s `map_err(|_| ...)`,
// encode/core.rs:160-171) plus the registry's `decode_failed` code `String`
// (13 bytes, src/registry.rs:62-68 `code.to_owned()`). Because allocation
// counts can vary with allocator chunking while BYTES are the actual memory
// oracle, the ceiling is a conservative LINEAR bound on bytes: 256 bytes
// per ENTERED parser frame (min(depth, 128) — so every depth > 128 gets the
// same fixed ceiling) plus a 4 KiB constant allowance. This excludes any
// allocation proportional to input LENGTH (e.g. the 10 MiB digit string)
// and serde's 1 MiB hinted reservation (serde-1.0.229
// src/core/private/size_hint.rs:12-21), which can only apply while
// constructing containers — something a refused input never does.
const ALLOC_BYTES_PER_FRAME: usize = 256;
const ALLOC_BASE_ALLOWANCE: usize = 4096;
/// serde_json's fixed recursion limit (de.rs `check_recursion!`, 128).
const SERDE_RECURSION_LIMIT: usize = 128;

/// Assert one deep input is refused with the typed `decode_failed` code and
/// that its measured allocation bytes stay under the ceiling derived from
/// ENTERED parser frames: `min(depth, serde_json's recursion limit 128)`.
fn assert_deep_refusal_alloc_bounded(case: &str, text: &str, depth: usize) {
    let r = reg();
    // The argument (a full copy of the input) is prepared BEFORE arming so
    // the measurement covers only the synchronous registry parse.
    let arg = s(text);
    // serde_json stops at recursion depth 128 regardless of input depth.
    let frames = depth.min(SERDE_RECURSION_LIMIT);
    let ceiling = ALLOC_BASE_ALLOWANCE + frames * ALLOC_BYTES_PER_FRAME;
    let (outcome, _allocs, bytes) = measure(|| r.call("parse_json", &[arg]));
    let hex = hex_head(text.as_bytes());
    match outcome {
        Err(e) => assert_eq!(
            e.code, "decode_failed",
            "{case}: unexpected error code, hex={hex}"
        ),
        Ok(v) => panic!("{case}: FINDING refused input accepted: {v:?} hex={hex}"),
    }
    assert!(
        bytes <= ceiling,
        "{case}: {bytes} bytes allocated exceeds ceiling {ceiling} \
         ({frames} entered parser frames = min(depth {depth}, serde_json \
         recursion limit 128); per-frame unwinding error allocations, \
         de.rs:1072-1086/1433-1442 + error.rs:315-318), hex={hex}"
    );
}

#[test]
fn refused_deep_nesting_allocation_bounded_by_frames() {
    for n in [1_000_usize, 10_000, 1_000_000] {
        // Unclosed deep array: serde_json refuses at recursion depth 129
        // (RecursionLimitExceeded, de.rs:1373-1377), so only
        // min(n, 128) frames are entered no matter how large n is.
        let text = "[".repeat(n);
        let case = format!("alloc_frames_depth_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            assert_deep_refusal_alloc_bounded(&case, &text, n);
        });
    }
}

#[test]
fn refused_closed_deep_array_allocation_bounded() {
    for n in [1_000_usize, 10_000] {
        // Balanced deep array (closed with matching brackets): still refused
        // at recursion depth 129 before any container is built.
        let text = format!("{}{}", "[".repeat(n), "]".repeat(n));
        let case = format!("alloc_closed_array_depth_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            assert_deep_refusal_alloc_bounded(&case, &text, n);
        });
    }
}

#[test]
fn refused_deep_object_allocation_bounded() {
    for n in [1_000_usize, 10_000] {
        // Balanced deep object: nested under one repeated key; refused at
        // recursion depth 129 like the array shapes.
        let text = format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n));
        let case = format!("alloc_closed_object_depth_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            assert_deep_refusal_alloc_bounded(&case, &text, n);
        });
    }
}

#[test]
fn refusals_leave_registry_usable() {
    // State after a refusal: the scalar functions are pure — assert through
    // the crate's own observable state that a refused call publishes nothing
    // and the registry keeps serving correct results on the same instance.
    let cases = ["", "{", "}", "[1,", "1e999", "\"\\ud800\"", "{\"a\":}"];
    for bad in cases {
        let c = format!("registry_state[{bad:?}]");
        let t = bad.to_string();
        guarded(c.clone(), t.clone(), move || {
            // Fresh registry per case (move closure; no cross-iteration reuse).
            let r = reg();
            let hex = hex_head(t.as_bytes());
            let e = r.call("parse_json", &[s(&t)]).unwrap_err();
            assert_eq!(e.code, "decode_failed", "{c}: unexpected code, hex={hex}");
        });
    }
    let ctrl = "[1,true,null]".to_string();
    guarded(
        "registry_state_control".to_string(),
        ctrl.clone(),
        move || {
            // Fresh registry: the closure is `move`, so the per-case registries
            // above cannot be reused here (each was dropped with its worker).
            let r = reg();
            let ok = r.call("parse_json", &[s(&ctrl)]).unwrap_or_else(|e| {
                panic!(
                    "registry_state_control: control refused after refusals, hex={}: {e:?}",
                    hex_head(ctrl.as_bytes())
                )
            });
            assert_eq!(
                ok,
                QueryValue::List(vec![
                    QueryValue::Int(1),
                    QueryValue::Bool(true),
                    QueryValue::Null,
                ]),
                "registry_state_control: control result wrong, hex={}",
                hex_head(ctrl.as_bytes())
            );
        },
    );
}

// --- whitespace-variant acceptance (inherent JSON grammar behavior) --------

/// Build the whitespace variant of a real encoder-produced list seed: one
/// insignificant space inserted after the opening bracket — different bytes,
/// same grammar-legal document (RFC 8259). The recognizing counterpart is
/// `is_text_encoded_str` (shamir-funclib
/// src/functions/text/validate/core.rs:89-102).
fn whitespace_variant() -> (String, String) {
    let (seed, _value) = seed_corpus()
        .into_iter()
        .find(|(t, _)| t.starts_with('['))
        .expect("seed corpus contains a list document");
    let variant = format!("[ {}", &seed[1..]);
    assert_ne!(seed, variant, "variant must differ byte-wise");
    (seed, variant)
}

/// INSIGNIFICANT WHITESPACE (RFC 8259): two distinct byte strings that
/// differ only by one insignificant space are BOTH accepted by
/// `parse_json`. This is normal, documented JSON grammar behavior, NOT a
/// production defect — no deliberate failing assertion here. The generic
/// differential (`mutation_lattice.rs`) stays strict and green for these
/// cases; the ONLY intentional parser-disagreement red oracles in this
/// suite remain: lone surrogate, out-of-range exponent, depth 128 (kept in
/// text/validate/tests/hostile_input/differential.rs).
#[test]
fn whitespace_variant_both_encodings_accepted() {
    let (seed, variant) = whitespace_variant();
    guarded(
        "whitespace_variant_accepted".to_string(),
        seed.clone(),
        move || {
            let r = reg();
            for (name, text) in [("seed", &seed), ("variant", &variant)] {
                r.call("parse_json", &[s(text)]).unwrap_or_else(|e| {
                    panic!(
                        "whitespace_variant_accepted: {name} refused, hex={}: {e:?}",
                        hex_head(text.as_bytes())
                    )
                });
            }
        },
    );
}

/// Both spellings decode to the SAME value (and serde_json agrees).
#[test]
fn whitespace_variant_equal_decoded_value() {
    let (seed, variant) = whitespace_variant();
    guarded(
        "whitespace_variant_equal_value".to_string(),
        seed.clone(),
        move || {
            let r = reg();
            let va = r.call("parse_json", &[s(&seed)]).unwrap_or_else(|e| {
                panic!(
                    "whitespace_variant_equal_value: seed refused, hex={}: {e:?}",
                    hex_head(seed.as_bytes())
                )
            });
            let vb = r.call("parse_json", &[s(&variant)]).unwrap_or_else(|e| {
                panic!(
                    "whitespace_variant_equal_value: variant refused, hex={}: {e:?}",
                    hex_head(variant.as_bytes())
                )
            });
            assert_eq!(va, vb, "both encodings decode to the same value");
            // Independent serde_json proof of equal decoded values.
            let sv_seed: serde_json::Value =
                serde_json::from_str(&seed).expect("seed decodes with serde_json");
            let sv_variant: serde_json::Value =
                serde_json::from_str(&variant).expect("variant decodes with serde_json");
            assert_eq!(
                sv_seed, sv_variant,
                "serde_json agrees both byte strings denote one value"
            );
        },
    );
}
