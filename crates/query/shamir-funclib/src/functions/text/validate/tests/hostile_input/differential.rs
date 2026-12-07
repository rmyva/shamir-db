//! Differential oracle: for every seed text and its mutations (empty prefix,
//! every proper prefix, single-byte replacements, pseudo-random byte swaps)
//! `is_json(s)` must agree with `serde_json::from_str::<Value>(s).is_ok()`
//! within the common safe depth limit 127. The one known depth-128
//! disagreement is kept as ONE targeted deliberate red-oracle test below
//! (`red_oracle_depth_128_disagreement`). Each other documented
//! disagreement class is also kept as one targeted red-oracle test.

use crate::registry::ScalarRegistry;
use shamir_types::types::value::QueryValue;

use super::support::{guarded, hex_head, next_utf8_string, seed_texts, XorShift};

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0x7f, 0x80, 0xff];
const RANDOM_CASES_PER_SEED: usize = 32;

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

/// Differential check for one text; panics naming the case with bounded hex.
fn check(case: &str, text: &str, r: &ScalarRegistry) {
    let ours = is_json(r, text, case);
    let serde_ok = serde_json::from_str::<serde_json::Value>(text).is_ok();
    // STRICT: no exemption class is tolerated here. The only known
    // divergence (out-of-range numbers) is covered by the dedicated red
    // oracle below, not by a blanket allowance in the corpus.
    assert_eq!(
        ours,
        serde_ok,
        "divergence FINDING: case={case} is_json={ours} serde_ok={serde_ok} hex={}",
        hex_head(text.as_bytes())
    );
}

#[test]
fn differential_corpus_prefixes_replacements() {
    for (si, seed) in seed_texts().into_iter().enumerate() {
        let mut cases: Vec<(String, String)> = Vec::new();
        cases.push((format!("seed[{si}]"), seed.clone()));
        cases.push((format!("empty_prefix[{si}]"), String::new()));
        for (pi, _) in seed.as_bytes().iter().enumerate() {
            // Build prefix candidates as BYTES and validate UTF-8: slicing
            // the seed `&str` at an arbitrary byte offset would panic on a
            // non-char-boundary, and the public APIs take `&str`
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
                // Invalid UTF-8 is unreachable: both parsers take `&str`
                // (QueryValue::Str is a Rust String) via the registry.
                if let Ok(text) = String::from_utf8(bytes) {
                    cases.push((format!("replace[{si}:{oi}:{byte:#04x}]"), text));
                }
            }
        }
        let mut rng = XorShift::new(0xAB1E_5EED + si as u64);
        for i in 0..RANDOM_CASES_PER_SEED {
            let mut bytes = seed.as_bytes().to_vec();
            let at = (rng.next_u64() as usize) % bytes.len();
            bytes[at] = rng.next_ascii();
            if let Ok(text) = String::from_utf8(bytes) {
                cases.push((format!("random[{si}:{i}]"), text));
            }
        }
        // Deterministic pseudo-random VALID UTF-8 documents (arbitrary
        // scalar values, surrogates re-drawn): the recognizer and serde_json
        // both see the same &str and must agree.
        let mut rng = XorShift::new(0xAB1E_C0DE_u64.wrapping_add(si as u64));
        for i in 0..RANDOM_CASES_PER_SEED {
            let len = (rng.next_u64() as usize % 64) + 1;
            let text = next_utf8_string(&mut rng, len);
            cases.push((format!("random_utf8[{si}:{i}]"), text));
        }
        for (case, text) in cases {
            let c = case.clone();
            let t = text.clone();
            guarded(case, text, move || {
                let r = reg();
                check(&c, &t, &r);
            });
        }
    }
}

/// Depth AGREEMENT at the common safe limit: both the hand-written
/// recognizer and serde_json 1.0.149 accept nesting depth 127, so the
/// differential oracle must hold. Depth 128 (and beyond) is covered by the
/// dedicated red oracle below — not here.
#[test]
fn differential_depth_127_agreement() {
    let ok127 = format!("{}{}", "[".repeat(127), "]".repeat(127));
    let case = "depth_127".to_string();
    let t = ok127;
    guarded(case.clone(), t.clone(), move || {
        let r = reg();
        check(&case, &t, &r);
    });
}

// --- red oracles: one targeted test per documented disagreement class -------

/// RED ORACLE (suspected production defect, kept red on purpose): depth-128
/// disagreement. The hand-written recognizer accepts nesting depth 128:
/// `MAX_JSON_DEPTH = 128` (text/validate/core.rs:106) is enforced in the
/// `value()` guard arms (core.rs:142-148) as `depth < MAX_JSON_DEPTH`, so
/// the 128th bracket is still descended into before the check fails at
/// depth 129. serde_json 1.0.149 refuses depth 128: its recursion counter
/// (de.rs:63) starts at 128 and is decremented BEFORE entering each
/// container, so the 128th nested container exceeds it
/// (RecursionLimitExceeded, de.rs:1372-1377). This is the ONLY test for
/// this disagreement class.
#[test]
fn red_oracle_depth_128_disagreement() {
    let deep128 = format!("{}{}", "[".repeat(128), "]".repeat(128));
    guarded(
        "red_oracle_depth_128".to_string(),
        deep128.clone(),
        move || {
            let r = reg();
            let ours = is_json(&r, &deep128, "red_oracle_depth_128");
            let serde_ok = serde_json::from_str::<serde_json::Value>(&deep128).is_ok();
            assert_eq!(
                ours, serde_ok,
                "RED ORACLE (suspected production defect, kept red on purpose): \
             depth-128 disagreement — is_json accepts (MAX_JSON_DEPTH, \
             text/validate/core.rs:106, guards core.rs:142-148) while \
             serde_json 1.0.149 refuses (recursion counter de.rs:63, \
             RecursionLimitExceeded de.rs:1372-1377)"
            );
        },
    );
}

/// KNOWN DIVERGENCE, red oracle (deliberately failing): the hand-written
/// recognizer accepts any `\u` followed by 4 hex digits, including a lone
/// surrogate (`string()`, text/validate/core.rs:229-237), while serde_json
/// rejects `"\\ud800"` (LoneLeadingSurrogateInHexEscape). RFC 8259 §7's
/// grammar syntactically allows this escape form (4 hex digits, any value),
/// and §8.2 explicitly says parsers MAY accept such escapes but behavior
/// for unpaired surrogates is UNPREDICTABLE: some implementations reject,
/// some preserve the escape. The two implementations simply differ, and the
/// RFC leaves this case implementation-dependent — neither is clearly
/// nonconformant. The targeted differential red oracle is kept on purpose.
#[test]
fn red_oracle_lone_surrogate_escape_divergence() {
    let text = "\"\\ud800\"".to_string();
    guarded(
        "red_oracle_lone_surrogate".to_string(),
        text.clone(),
        move || {
            let r = reg();
            let ours = is_json(&r, &text, "red_oracle_lone_surrogate");
            let serde_ok = serde_json::from_str::<serde_json::Value>(&text).is_ok();
            assert_eq!(
                ours, serde_ok,
                "red oracle: is_json accepts lone-surrogate escape \\ud800 that serde_json refuses"
            );
        },
    );
}

/// KNOWN DIVERGENCE, red oracle (deliberately failing): `number()` accepts
/// any digit/exponent shape (text/validate/core.rs `number()`, about lines
/// 249-288) while serde_json refuses floats that overflow to infinity with
/// NumberOutOfRange (serde_json de.rs `f64_from_parts`).
#[test]
fn red_oracle_number_out_of_range_divergence() {
    let text = "1e999999".to_string();
    guarded(
        "red_oracle_out_of_range".to_string(),
        text.clone(),
        move || {
            let r = reg();
            let ours = is_json(&r, &text, "red_oracle_out_of_range");
            let serde_ok = serde_json::from_str::<serde_json::Value>(&text).is_ok();
            assert_eq!(
                ours, serde_ok,
                "red oracle: is_json accepts out-of-range number 1e999999 that serde_json refuses"
            );
        },
    );
}
