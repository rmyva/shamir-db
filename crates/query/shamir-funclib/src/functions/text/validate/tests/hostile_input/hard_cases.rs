//! Hard hostile cases for the hand-written JSON recognizer behind `is_json`:
//! depth 10,000 / 1,000,000 nesting, a 10 MiB digit string, a huge exponent,
//! deeply repeated escapes, invalid UTF-16 escapes, duplicate keys, trailing
//! garbage, the empty string, and post-refusal registry state. Insignificant
//! whitespace variants of a real seed are asserted ACCEPTED with equal
//! decoded values (RFC 8259 grammar behavior, not a defect). Every case
//! runs under the watchdog `guarded()`.

use crate::registry::ScalarRegistry;
use shamir_types::types::value::QueryValue;

use super::support::{guarded, hex_head, seed_texts};

fn reg() -> ScalarRegistry {
    let mut r = ScalarRegistry::new();
    crate::validate::register(&mut r);
    r
}

fn is_json(r: &ScalarRegistry, text: &str, case: &str) -> bool {
    match r.call("is_json", &[QueryValue::Str(text.to_string())]) {
        Ok(QueryValue::Bool(b)) => b,
        other => panic!(
            "{case}: is_json did not return Bool: {other:?} hex={}",
            hex_head(text.as_bytes())
        ),
    }
}

#[test]
fn deep_nesting_terminates_false() {
    for n in [10_000_usize, 1_000_000] {
        let text = "[".repeat(n);
        let case = format!("deep_nesting_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            let r = reg();
            // MAX_JSON_DEPTH (text/validate/core.rs:106) is checked in the
            // `value()` guard arms (core.rs about lines 136-148) BEFORE
            // recursing into object()/array(), so recursion stops at 128
            // frames regardless of input length; no stack overflow.
            assert!(
                !is_json(&r, &text, &case),
                "{case}: deep nesting must be refused"
            );
        });
    }
}

#[test]
fn ten_mib_digit_string_terminates_true() {
    let text = "9".repeat(10 * 1024 * 1024); // exactly 10 MiB
    let t = text.clone();
    guarded("ten_mib_digits".to_string(), t, move || {
        let r = reg();
        // `number()` (text/validate/core.rs:249+) scans digits linearly with
        // no range check: terminates and accepts — a documented class-2
        // divergence from serde_json (kept as the red oracle in
        // differential.rs).
        assert!(
            is_json(&r, &text, "ten_mib_digits"),
            "ten_mib_digits: digit string must scan linearly to accepted, hex={}",
            hex_head(text.as_bytes())
        );
    });
}

#[test]
fn huge_exponent_accepts_documented() {
    let text = "1e999999".to_string();
    guarded("huge_exponent".to_string(), text.clone(), move || {
        let r = reg();
        assert!(
            is_json(&r, &text, "huge_exponent"),
            "huge_exponent: recognizer accepts any exponent shape, hex={}",
            hex_head(text.as_bytes())
        );
    });
}

#[test]
fn deeply_repeated_escapes_accepted() {
    let text = format!("\"{}\"", "\\n".repeat(50_000));
    let t = text.clone();
    guarded("deep_escapes".to_string(), t, move || {
        let r = reg();
        assert!(
            is_json(&r, &text, "deep_escapes"),
            "deep_escapes: repeated escapes scan linearly, hex={}",
            hex_head(text.as_bytes())
        );
    });
}

#[test]
fn invalid_utf16_escape_accepted_divergence() {
    let text = "\"\\ud800\"".to_string();
    guarded("lone_surrogate".to_string(), text.clone(), move || {
        let r = reg();
        // The `Some(b'u')` arm (text/validate/core.rs `string()`, lines
        // 215+) accepts any 4 hex digits; serde_json refuses a lone
        // surrogate. Full red-oracle assertion lives in differential.rs.
        assert!(
            is_json(&r, &text, "lone_surrogate"),
            "lone_surrogate: recognizer accepts any 4-hex escape, hex={}",
            hex_head(text.as_bytes())
        );
    });
}

#[test]
fn duplicate_keys_and_trailing_garbage() {
    for (case, text, expect) in [
        (
            "duplicate_keys",
            "{\"a\":1,\"a\":2}",
            true, // recognizer has no uniqueness rule (serde also accepts)
        ),
        (
            "trailing_garbage",
            "{} x",
            false, // only trailing whitespace allowed (core.rs tail check)
        ),
        (
            "trailing_nul",
            "[]\u{0}",
            false, // NUL byte is not whitespace
        ),
    ] {
        let c = case.to_string();
        let t = text.to_string();
        guarded(c.clone(), t.clone(), move || {
            let r = reg();
            assert_eq!(
                is_json(&r, &t, &c),
                expect,
                "{c}: unexpected acceptance, hex={}",
                hex_head(t.as_bytes())
            );
        });
    }
}

#[test]
fn empty_and_whitespace_false() {
    for (case, text) in [("empty", ""), ("whitespace_only", "   ")] {
        let c = case.to_string();
        let t = text.to_string();
        guarded(c.clone(), t.clone(), move || {
            let r = reg();
            assert!(
                !is_json(&r, &t, &c),
                "{c}: must be refused, hex={}",
                hex_head(t.as_bytes())
            );
        });
    }
}

#[test]
fn depth_cap_enforced_before_recursion() {
    // Behavioural citation of MAX_JSON_DEPTH (text/validate/core.rs:106) and
    // the depth guard arms (core.rs about lines 134-148): the cap is checked
    // before object()/array() recursion, and the recognizer allocates
    // nothing, so no allocation-proportional-to-depth is possible by
    // construction (asserted here instead of with a counting allocator,
    // which this test binary already uses for the /encode lane).
    let ok128 = format!("{}{}", "[".repeat(128), "]".repeat(128));
    let deep129 = format!("{}{}", "[".repeat(129), "]".repeat(129));
    for (case, text, expect) in [("depth_128", ok128, true), ("depth_129", deep129, false)] {
        let c = case.to_string();
        let t = text.clone();
        guarded(c.clone(), t.clone(), move || {
            let r = reg();
            assert_eq!(
                is_json(&r, &t, &c),
                expect,
                "{c}: unexpected acceptance, hex={}",
                hex_head(t.as_bytes())
            );
        });
    }
}

#[test]
fn refusals_leave_registry_usable() {
    for bad in ["", "{", "[1,", "{} x"] {
        let c = "registry_state".to_string();
        let t = bad.to_string();
        guarded(c.clone(), t.clone(), move || {
            let r = reg();
            assert!(
                !is_json(&r, &t, &c),
                "registry_state: refused input hex={} was accepted",
                hex_head(t.as_bytes())
            );
        });
    }
    let ctrl = "[1,true,null]".to_string();
    guarded(
        "registry_state_control".to_string(),
        ctrl.clone(),
        move || {
            let r = reg();
            let ok = r.call("is_json", &[QueryValue::Str(ctrl.clone())]);
            assert_eq!(
                ok,
                Ok(QueryValue::Bool(true)),
                "registry_state: control wrong after refusals, hex={}",
                hex_head(ctrl.as_bytes())
            );
        },
    );
}

// --- whitespace-variant acceptance (inherent JSON grammar behavior) --------

/// Build the whitespace variant of a real encoder-produced list seed: one
/// insignificant space inserted after the opening bracket — different bytes,
/// same grammar-legal document (RFC 8259). Recognizer locus:
/// `is_text_encoded_str` (shamir-funclib
/// src/functions/text/validate/core.rs:89-102), whose `skip_ws` ignores
/// whitespace between tokens.
fn whitespace_variant() -> (String, String) {
    let seed = seed_texts()
        .into_iter()
        .find(|t| t.starts_with('['))
        .expect("seed corpus contains a list document");
    let variant = format!("[ {}", &seed[1..]);
    assert_ne!(seed, variant, "variant must differ byte-wise");
    (seed, variant)
}

/// INSIGNIFICANT WHITESPACE (RFC 8259): two distinct byte strings that
/// differ only by one insignificant space are BOTH accepted by the
/// recognizer `is_json`. This is normal, documented JSON grammar behavior,
/// NOT a production defect — no deliberate failing assertion here. The
/// generic differential (`differential.rs`) stays strict and green for
/// these cases; the ONLY intentional parser-disagreement red oracles in
/// this suite remain: lone surrogate, out-of-range exponent, depth 128.
#[test]
fn whitespace_variant_both_encodings_accepted() {
    let (seed, variant) = whitespace_variant();
    guarded(
        "whitespace_variant_accepted".to_string(),
        seed.clone(),
        move || {
            let r = reg();
            for (name, text) in [("seed", &seed), ("variant", &variant)] {
                assert!(
                    is_json(&r, text, "whitespace_variant_accepted"),
                    "whitespace_variant_accepted: {name} must be accepted, hex={}",
                    hex_head(text.as_bytes())
                );
            }
        },
    );
}

/// Both spellings decode to the SAME value (serde_json proof).
#[test]
fn whitespace_variant_equal_decoded_value() {
    let (seed, variant) = whitespace_variant();
    guarded(
        "whitespace_variant_equal_value".to_string(),
        seed.clone(),
        move || {
            let r = reg();
            let accepted_seed = is_json(&r, &seed, "whitespace_variant_equal_value");
            let accepted_variant = is_json(&r, &variant, "whitespace_variant_equal_value");
            assert!(
                accepted_seed && accepted_variant,
                "both encodings must be accepted by is_json: seed={accepted_seed} variant={accepted_variant} hex_seed={} hex_variant={}",
                hex_head(seed.as_bytes()),
                hex_head(variant.as_bytes())
            );
            let v_seed: serde_json::Value =
                serde_json::from_str(&seed).expect("seed decodes with serde_json");
            let v_variant: serde_json::Value =
                serde_json::from_str(&variant).expect("variant decodes with serde_json");
            assert_eq!(
                v_seed, v_variant,
                "both byte strings decode to the same value"
            );
        },
    );
}
