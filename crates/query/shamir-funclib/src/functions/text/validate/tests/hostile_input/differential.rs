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
    // The equality oracle itself stays STRICT. A generated case skips the
    // generic assertion ONLY when the classifier below PROVES it belongs to
    // one of the three disagreement classes that already have dedicated
    // red-oracle tests (number overflow, lone surrogate, depth 128). Those
    // three red oracles still assert each disagreement independently.
    if let Some(_class) = classify_covered_divergence(text) {
        return; // covered by the targeted red oracle for this class
    }
    assert_eq!(
        ours,
        serde_ok,
        "divergence FINDING: case={case} is_json={ours} serde_ok={serde_ok} hex={}",
        hex_head(text.as_bytes())
    );
}

// --- covered-disagreement classifier ----------------------------------------

/// The three disagreement classes that already have targeted red-oracle
/// tests in this file. Nothing else may be exempted from the strict
/// differential assertion.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum CoveredDivergence {
    /// A valid JSON number token OUTSIDE quoted strings whose Rust `f64`
    /// parse is infinite (serde_json: NumberOutOfRange; red oracle
    /// `red_oracle_number_out_of_range_divergence`).
    NumberOutOfRange,
    /// An unpaired UTF-16 surrogate in a `\uXXXX` string escape: a high
    /// surrogate D800-DBFF not immediately paired with a valid DC00-DFFF
    /// escape, or a lone DC00-DFFF (red oracle
    /// `red_oracle_lone_surrogate_escape_divergence`).
    LoneSurrogateEscape,
    /// Structural `{`/`[` nesting reaching 128 outside quoted/escaped
    /// string content (serde_json: RecursionLimitExceeded; red oracle
    /// `red_oracle_depth_128_disagreement`).
    Depth128,
}

/// Accurate per-input classifier. Returns `Some(class)` only when the input
/// provably falls in one of the covered classes; `None` means the strict
/// equality assertion in `check` MUST run. Byte-level scan tracking JSON
/// string quotes/escapes so numbers and depth are only counted OUTSIDE
/// strings; all inputs are valid UTF-8 `&str`, so every examined index is a
/// valid boundary. No unsafe code.
///
/// Byte/brace balance alone is NOT sufficient proof of the class: a
/// structurally balanced document may still contain an unrelated syntax
/// error (e.g. `{bad 1e999999}` or a raw control character next to a lone
/// surrogate), which serde_json rejects for a DIFFERENT reason. Therefore a
/// class is returned only when the anomaly is NEUTRALIZED in a sanitized
/// candidate and serde_json parses the WHOLE candidate:
///
/// * `NumberOutOfRange`: all detected infinite numeric lexemes are replaced
///   with `0`; `serde_json::from_str::<Value>` on the candidate must be Ok.
/// * `LoneSurrogateEscape`: each unpaired `\uXXXX` escape span (the six
///   escape bytes only, surrounding quotes retained) is replaced with `a`;
///   the whole candidate must parse.
/// * If both anomaly families occur, both are neutralized and either class
///   is acceptable, but only when the sanitized whole input parses.
///
/// Structural validity remains part of the proof: the scan must complete
/// with balanced nesting (depth back to 0, no unterminated strings, no
/// malformed escapes, no closer underflow) before any candidate is built;
/// otherwise `None`. `Depth128` is proven by the structural opener alone
/// (serde_json refuses when the 128th nested parser opener is attempted,
/// BEFORE parsing its contents) and returns immediately; bracket bytes
/// inside string content never count toward depth.
fn classify_covered_divergence(text: &str) -> Option<CoveredDivergence> {
    /// Decode exactly 4 ASCII hex digits; `None` on anything else.
    fn hex4(b: &[u8]) -> Option<u32> {
        if b.len() != 4 || !b.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let mut v = 0u32;
        for &d in b {
            let digit = (d as char).to_digit(16)?;
            v = v * 16 + digit;
        }
        Some(v)
    }

    const MAX_DEPTH: usize = 128;
    let b = text.as_bytes();
    // Exact byte spans (start, end) of every lexically VALID infinite
    // numeric lexeme and every unpaired surrogate `\uXXXX` escape found
    // OUTSIDE mis-scan contexts. Replacement happens only after the whole
    // document is proven structurally balanced, and only when the
    // sanitized candidate parses with serde_json.
    let mut overflow_spans: Vec<(usize, usize)> = Vec::new();
    let mut surrogate_spans: Vec<(usize, usize)> = Vec::new();
    // Cleared by unterminated strings, truncated/malformed escapes and
    // closing brackets without a matching opener.
    let mut structurally_ok = true;
    // Legal token delimiter after a complete numeric lexeme: comma, closing
    // bracket, or JSON whitespace. EOF is legal ONLY for a number that
    // starts the whole document at depth 0 (a number nested in a truncated
    // document is refused by serde_json for TRUNCATION, not overflow, so it
    // must not be classified). Inlined at the single call site below, where
    // the EOF case must NOT index `b[j]` (j == b.len() there).
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'"' => {
                // Scan one JSON string, honouring escapes, so that number
                // tokens, brackets and escapes inside it are never counted.
                i += 1;
                let mut closed = false;
                while i < b.len() {
                    match b[i] {
                        b'\\' => {
                            if i + 1 >= b.len() {
                                // truncated escape: structural context not provable
                                structurally_ok = false;
                                i += 2;
                                break;
                            }
                            if b[i + 1] == b'u' {
                                if i + 6 > b.len()
                                    || !b[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit)
                                {
                                    // malformed \u escape: structural context not provable
                                    structurally_ok = false;
                                    i += 2;
                                    break;
                                }
                                let Some(cp) = hex4(&b[i + 2..i + 6]) else {
                                    // unreachable: hexdigits validated above
                                    structurally_ok = false;
                                    i += 2;
                                    break;
                                };
                                if (0xD800..=0xDBFF).contains(&cp) {
                                    // High surrogate: legal only if IMMEDIATELY
                                    // followed by a \uDC00-\uDFFF escape.
                                    let paired = i + 12 <= b.len()
                                        && b[i + 6] == b'\\'
                                        && b[i + 7] == b'u'
                                        && b[i + 8..i + 12].iter().all(u8::is_ascii_hexdigit);
                                    let low_ok = paired
                                        && matches!(hex4(&b[i + 8..i + 12]), Some(0xDC00..=0xDFFF));
                                    if !low_ok {
                                        // Record the EXACT escape span (the
                                        // six `\uXXXX` bytes; surrounding
                                        // quotes retained) for later
                                        // neutralization.
                                        surrogate_spans.push((i, i + 6));
                                        // No valid pair follows: consume ONLY
                                        // this escape so the rest of the
                                        // string is still scanned (and the
                                        // closing quote is still found).
                                        i += 6;
                                    } else {
                                        i += 12; // skip the paired second escape
                                    }
                                } else if (0xDC00..=0xDFFF).contains(&cp) {
                                    surrogate_spans.push((i, i + 6));
                                    i += 6;
                                } else {
                                    i += 6;
                                }
                            } else {
                                i += 2; // any other escape: consume both bytes
                            }
                        }
                        b'"' => {
                            i += 1;
                            closed = true;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                if !closed {
                    // Unterminated string: structural context not provable.
                    structurally_ok = false;
                }
            }
            b'[' | b'{' => {
                depth += 1;
                if depth >= MAX_DEPTH {
                    return Some(CoveredDivergence::Depth128);
                }
                i += 1;
            }
            b']' | b'}' => {
                if depth == 0 {
                    // closing bracket without a matching opener
                    structurally_ok = false;
                } else {
                    depth -= 1;
                }
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                // Match the full JSON numeric lexeme grammar: optional '-',
                // integer part (no leading zero run), optional fraction
                // with >=1 digit, optional exponent with optional sign and
                // >=1 digit.
                let start = i;
                let mut j = i;
                let mut ok = true;
                if b[j] == b'-' {
                    j += 1;
                }
                if j < b.len() && b[j].is_ascii_digit() {
                    if b[j] == b'0' {
                        j += 1;
                    } else {
                        while j < b.len() && b[j].is_ascii_digit() {
                            j += 1;
                        }
                    }
                    if j < b.len() && b[j] == b'.' {
                        j += 1;
                        if j < b.len() && b[j].is_ascii_digit() {
                            while j < b.len() && b[j].is_ascii_digit() {
                                j += 1;
                            }
                        } else {
                            ok = false;
                        }
                    }
                    if ok && j < b.len() && (b[j] == b'e' || b[j] == b'E') {
                        j += 1;
                        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                            j += 1;
                        }
                        if j < b.len() && b[j].is_ascii_digit() {
                            while j < b.len() && b[j].is_ascii_digit() {
                                j += 1;
                            }
                        } else {
                            ok = false;
                        }
                    }
                } else {
                    ok = false;
                }
                if ok {
                    let eof = j >= b.len();
                    // EOF is legal ONLY when the lexeme itself is the
                    // entire top-level document (start == 0 && depth == 0);
                    // otherwise a real delimiter byte is required. In
                    // particular a numeric lexeme at EOF inside an open
                    // container is truncation, NOT overflow, and must not
                    // classify. Index `b[j]` ONLY when `j < b.len()`.
                    let delim_ok = if eof {
                        start == 0 && depth == 0
                    } else {
                        matches!(b[j], b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r')
                    };
                    if delim_ok {
                        // ASCII-only span of a `&str`: slicing is boundary-safe.
                        let lexeme = &text[start..j];
                        if matches!(lexeme.parse::<f64>(), Ok(value) if value.is_infinite()) {
                            overflow_spans.push((start, j));
                        }
                        i = j;
                        continue; // closing brackets are handled by the outer loop
                    }
                }
                i = start + 1; // not a legal lexeme: advance one byte only
            }
            _ => i += 1,
        }
    }
    // Only a structurally balanced document proves the observed anomalies
    // are the ACTUAL divergence (serde_json refuses the very same thing for
    // the same reason); anything else must fall through to the strict
    // equality assertion in `check`.
    if !(structurally_ok && depth == 0) {
        return None;
    }
    if overflow_spans.is_empty() && surrogate_spans.is_empty() {
        return None;
    }
    // Byte/brace balance is NOT sufficient: an unrelated syntax error
    // elsewhere (malformed earlier token, raw control character in a
    // string, ...) would make serde_json reject for a DIFFERENT reason.
    // Build a sanitized candidate in which every detected anomaly is
    // neutralized and require serde_json to parse the WHOLE candidate.
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    for (s, e) in &overflow_spans {
        spans.push((*s, *e, "0"));
    }
    for (s, e) in &surrogate_spans {
        spans.push((*s, *e, "a"));
    }
    spans.sort_unstable();
    let mut candidate = String::with_capacity(text.len());
    let mut pos = 0usize;
    for (s, e, replacement) in spans {
        if s < pos {
            // Defensive: overlapping spans would mean a scan bug; never
            // classify on an ill-formed helper path.
            return None;
        }
        // All span boundaries are ASCII positions of a valid `&str`:
        // slicing is boundary-safe.
        candidate.push_str(&text[pos..s]);
        candidate.push_str(replacement);
        pos = e;
    }
    candidate.push_str(&text[pos..]);
    if serde_json::from_str::<serde_json::Value>(&candidate).is_err() {
        return None;
    }
    if !overflow_spans.is_empty() {
        Some(CoveredDivergence::NumberOutOfRange)
    } else {
        Some(CoveredDivergence::LoneSurrogateEscape)
    }
}

/// Classifier control: number-overflow class and its near misses. The
/// positives are the exact red-oracle input shapes; each near miss (finite
/// f64::MAX-like boundary `2.7976931348623157e+308`, other finite numbers,
/// the number inside a quoted string, a leading-zero-shape lexeme, trailing
/// garbage after the lexeme, and a truncated document `[1e999999` with an
/// unterminated container) must NOT classify as NumberOutOfRange.
#[test]
fn classifier_number_overflow_class_and_near_misses() {
    let positives = [
        "1e999999", // top-level EOF numeric positive (j == b.len()): was an index-out-of-bounds panic path
        "-1e999999", // top-level EOF numeric positive, signed
        "[1e999999]", // nested positive with real delimiter
    ];
    for p in positives {
        assert_eq!(
            classify_covered_divergence(p),
            Some(CoveredDivergence::NumberOutOfRange),
            "classifier class={:?} must be NumberOutOfRange for input hex={}",
            classify_covered_divergence(p),
            hex_head(p.as_bytes())
        );
    }
    let near_misses = [
        "2.7976931348623157e+308", // finite f64::MAX: parses to a finite value
        "1e308",                   // finite
        "-1e308",                  // finite
        "\"1e999999\"",            // inside a quoted string: not a number token
        "01e999999",               // leading-zero shape: not a legal JSON lexeme
        "1e999999x",               // trailing garbage: no legal delimiter
        "[1e999999",               // truncated document: EOF at depth 1, no delimiter
        "-42",            // top-level EOF finite negative control: parses fine, no divergence
        "-1e0",           // top-level EOF finite negative control, exponent form
        "{bad 1e999999}", // balanced bytes but earlier syntax error: serde_json rejects the sanitized candidate `{bad 0}` for a DIFFERENT reason
    ];
    for n in near_misses {
        assert_eq!(
            classify_covered_divergence(n),
            None,
            "classifier near miss must not classify AT ALL (got {:?}), input hex={}",
            classify_covered_divergence(n),
            hex_head(n.as_bytes())
        );
    }
}

/// Classifier control: lone-surrogate class and its near misses (valid
/// surrogate pair, escaped backslash before `uD800`, non-hex escape, and
/// structurally malformed contexts that must not classify — unterminated
/// string, unmatched closing bracket, truncated escape).
#[test]
fn classifier_lone_surrogate_class_and_near_misses() {
    let positives = ["\"\\ud800\"", "\"\\uD800\"", "\"\\udd81\"", "[\"\\ud800\"]"];
    for p in positives {
        assert_eq!(
            classify_covered_divergence(p),
            Some(CoveredDivergence::LoneSurrogateEscape),
            "classifier class={:?} must be LoneSurrogateEscape, input hex={}",
            classify_covered_divergence(p),
            hex_head(p.as_bytes())
        );
    }
    let near_misses = [
        "\"\\ud800\\udc00\"", // valid surrogate pair
        "\"\\\\ud800\"",      // escaped backslash before uD800: not an escape
        "\"\\uzzzz\"",        // malformed hex: structural context not provable
        "[\"\\ud800",         // unterminated string: structural context not provable
        "[\"\\ud800\"]}",     // unmatched closing bracket: closer underflow
        "[\"\\ud800\"",       // truncated document (unclosed container): not provable
        // Balanced bytes but an unrelated malformed context beside the lone surrogate:
        "{bad \"\\ud800\"}", // earlier syntax error: sanitized `{bad "a"}` still fails serde_json
        "[\"\\ud800\",\u{1}]", // raw control character (U+0001) beside the surrogate: serde_json rejects control chars
        "[\"\\ud800\u{1}x\"]", // raw control character INSIDE the same string as the surrogate
    ];
    for n in near_misses {
        assert_eq!(
            classify_covered_divergence(n),
            None,
            "classifier near miss must not classify AT ALL (got {:?}), input hex={}",
            classify_covered_divergence(n),
            hex_head(n.as_bytes())
        );
    }
}

/// Classifier control: depth-128 class and its near misses (depth 127,
/// bracket characters inside a string).
#[test]
fn classifier_depth128_class_and_near_misses() {
    let deep128 = format!("{}{}", "[".repeat(128), "]".repeat(128));
    assert_eq!(
        classify_covered_divergence(&deep128),
        Some(CoveredDivergence::Depth128),
        "classifier class={:?} must be Depth128, input hex={}",
        classify_covered_divergence(&deep128),
        hex_head(deep128.as_bytes())
    );
    let near_misses = [
        format!("{}{}", "[".repeat(127), "]".repeat(127)), // nesting 127: legal
        "\"[[[[[[[[\"".to_string(),                        // brackets inside a string: no depth
        "[\"[\",\"[\"]".to_string(),                       // mixed brackets and strings at depth 1
    ];
    for n in &near_misses {
        assert_ne!(
            classify_covered_divergence(n),
            Some(CoveredDivergence::Depth128),
            "classifier near miss must not be Depth128, input hex={}",
            hex_head(n.as_bytes())
        );
    }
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
/// rejects `"\\ud800"` with `UnexpectedEndOfHexEscape` (serde_json
/// 1.0.149 src/read.rs:927-932: after decoding a high surrogate the reader
/// requires the immediately following second `\u` escape, and a missing or
/// invalid low surrogate surfaces as that error, NOT as
/// `LoneLeadingSurrogateInHexEscape`). RFC 8259 §7's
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
