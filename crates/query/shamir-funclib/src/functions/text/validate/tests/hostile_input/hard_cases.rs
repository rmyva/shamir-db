//! Hard hostile cases for the hand-written JSON recognizer behind `is_json`:
//! depth 10,000 / 1,000,000 nesting, a 10 MiB digit string, a huge exponent,
//! deeply repeated escapes, invalid UTF-16 escapes, duplicate keys, trailing
//! garbage, the empty string, the depth cap boundary, and post-refusal
//! registry state (invalid cases AND a valid control run in ONE `guarded`
//! closure on ONE registry instance). A green insignificant-whitespace
//! acceptance variant of a real seed is also asserted (RFC 8259 grammar
//! behavior, not a defect). Every case runs under the watchdog `guarded()`.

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
            // MAX_JSON_DEPTH (text/validate/core.rs, = 127) is checked in
            // the `value()` guard arms (core.rs about lines 136-152) BEFORE
            // recursing into object()/array(), so recursion stops at 127
            // frames regardless of input length; no stack overflow.
            assert!(
                !is_json(&r, &text, &case),
                "{case}: deep nesting must be refused"
            );
        });
    }
}

#[test]
fn ten_mib_digit_string_refused() {
    let text = "9".repeat(10 * 1024 * 1024); // exactly 10 MiB
    let t = text.clone();
    guarded("ten_mib_digits".to_string(), t, move || {
        let r = reg();
        // The lexeme's f64 parse overflows to infinity: `number()` (text/
        // validate/core.rs) refuses it like serde_json NumberOutOfRange and
        // like the crate's own `parse_json`; the scan still terminates
        // linearly with no unbounded allocation.
        assert!(
            !is_json(&r, &text, "ten_mib_digits"),
            "ten_mib_digits: out-of-f64-range digit string must be refused, hex={}",
            hex_head(text.as_bytes())
        );
    });
}

#[test]
fn huge_exponent_refused() {
    let text = "1e999999".to_string();
    guarded("huge_exponent".to_string(), text.clone(), move || {
        let r = reg();
        assert!(
            !is_json(&r, &text, "huge_exponent"),
            "huge_exponent: infinite-f64 exponent must be refused, hex={}",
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
fn invalid_utf16_escape_refused() {
    let text = "\"\\ud800\"".to_string();
    guarded("lone_surrogate".to_string(), text.clone(), move || {
        let r = reg();
        // The `Some(b'u')` arm (text/validate/core.rs `string()`) now
        // requires a valid low-surrogate escape after a high one and refuses
        // a lone low surrogate, matching serde_json and `parse_json`.
        assert!(
            !is_json(&r, &text, "lone_surrogate"),
            "lone_surrogate: unpaired surrogate escape must be refused, hex={}",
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
    // Behavioural citation of MAX_JSON_DEPTH (text/validate/core.rs, = 127)
    // and the depth guard arms (core.rs about lines 134-152): the cap is
    // checked before object()/array() recursion. This test makes NO claim
    // about per-depth heap allocation; allocation counting for the parse
    // path is covered by the /encode lane's counting-allocator tests
    // instead.
    let ok127 = format!("{}{}", "[".repeat(127), "]".repeat(127));
    let deep128 = format!("{}{}", "[".repeat(128), "]".repeat(128));
    for (case, text, expect) in [
        ("depth_127", ok127, true),    // serde_json also accepts depth 127
        ("depth_128", deep128, false), // serde_json also refuses depth 128
    ] {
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

/// POST-REFUSAL REGISTRY STATE: every invalid case AND the valid control
/// run in ONE `guarded` closure against ONE SAME registry instance `r`, so
/// a refusal cannot be hidden by a fresh registry. Each refusal is asserted
/// via the documented `Bool(false)` return of `is_json` (typed result),
/// with the per-input case name and a ≤128-byte hex dump; then the valid
/// control goes through the SAME `r` and must return exactly
/// `Bool(true)`. Note: the lone-surrogate escape is deliberately NOT a
/// refusal case here — it has its own dedicated test
/// (`invalid_utf16_escape_refused` above).
#[test]
fn refusals_leave_registry_usable() {
    let cases: Vec<(String, String)> = ["", "{", "[1,", "{} x"]
        .iter()
        .map(|t| (format!("registry_state[{t:?}]"), t.to_string()))
        .collect();
    let ctrl = "[1,true,null]".to_string();
    // One closure, one registry: refusal and control share instance `r`.
    let label = cases
        .iter()
        .map(|(_, t)| t.as_str())
        .chain(std::iter::once(ctrl.as_str()))
        .collect::<Vec<&str>>()
        .join("|");
    guarded("registry_state".to_string(), label, move || {
        let r = reg();
        for (c, t) in &cases {
            let outcome = r.call("is_json", &[QueryValue::Str(t.clone())]);
            match outcome {
                Ok(QueryValue::Bool(false)) => {} // documented refusal result
                other => panic!(
                    "{c}: expected documented Bool(false) refusal, got {other:?} hex={}",
                    hex_head(t.as_bytes())
                ),
            }
        }
        let ok = r.call("is_json", &[QueryValue::Str(ctrl.clone())]);
        assert_eq!(
            ok,
            Ok(QueryValue::Bool(true)),
            "registry_state: control wrong after refusals on the SAME registry, hex={}",
            hex_head(ctrl.as_bytes())
        );
    });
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
/// these cases; the historical disagreement classes (lone surrogate,
/// out-of-range exponent, depth 128) are fixed in the validator and each
/// has a targeted agreement test.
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
