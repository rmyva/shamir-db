//! Hard hostile cases for `parse_json`: depth 10,000 / 1,000,000 nesting,
//! a 10 MiB digit string, a huge exponent, deeply repeated escapes, invalid
//! UTF-16 escapes, duplicate keys, trailing garbage, the empty string, the
//! byte-based linear allocation bound for refused deep inputs (per-case
//! computed bounds from the entered-frame derivation), post-refusal
//! registry state (invalid cases AND a valid control in ONE `guarded`
//! closure on ONE registry instance), and a green whitespace-variant
//! acceptance. Every case runs under the watchdog.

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
            // src/de.rs check_recursion!: remaining_depth decremented from
            // 128 and RecursionLimitExceeded at de.rs:1372-1377 when it
            // reaches zero, BEFORE entering that container); it refuses
            // before it can recurse or allocate containers for the input.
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
    // serde_json rejects a lone leading surrogate with
    // `UnexpectedEndOfHexEscape` for this exact fixture `"\\ud800"`
    // (serde_json-1.0.149 src/read.rs:927-932: after decoding a high
    // surrogate the reader requires the immediately following second `\u`
    // escape); the hand-written validator behind `is_json` now refuses the
    // same text (paired-surrogate fix), so both implementations agree.
    let t = "\"\\ud800\"".to_string();
    guarded("lone_surrogate_ud800".to_string(), t.clone(), move || {
        assert_refused("lone_surrogate_ud800", &t, &r);
    });
}

#[test]
fn duplicate_keys_refused_strict() {
    let r = reg();
    let t = "{\"a\":1,\"a\":2}".to_string();
    guarded("duplicate_keys".to_string(), t.clone(), move || {
        // CHARACTERIZATION (deliberate strictness, not a defect): serde_json
        // parses duplicate object members last-wins into a Value, but
        // parse_json decodes into QueryValue, whose map deserializer refuses
        // a duplicate key outright (insert_strict,
        // shamir-types/src/types/value.rs:298-311: "persisted and untrusted
        // bytes must be STRICT: a duplicate map member must never silently
        // collapse or override"). The typed refusal is pinned here; changing
        // it to last-wins would be a wire-semantics decision for the owner.
        let err = match r.call("parse_json", &[s(&t)]) {
            Ok(v) => panic!(
                "duplicate_keys: FINDING refused input accepted: {v:?} hex={}",
                hex_head(t.as_bytes())
            ),
            Err(e) => e,
        };
        assert_eq!(
            err.code,
            "decode_failed",
            "duplicate_keys: unexpected error code, hex={}",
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

// Bound derivation from INSPECTED source (not guessed), serde_json 1.0.149:
//
// * `check_recursion!` (de.rs:1372-1377) DECREMENTS `remaining_depth`
//   (starting at 128) before entering each container and returns the
//   initial `peek_error(RecursionLimitExceeded)` when it reaches zero —
//   BEFORE entering that container. So at most 127 array/map frames are
//   ever ENTERED, regardless of input depth: entered_frames = min(depth, 127).
//
// * On unwinding, each entered array/map frame runs `end_seq`/`end_map`
//   (de.rs:1433-1452; end_seq/end_map bodies around de.rs:1072-1100), each
//   of which MAY allocate one extra fixed-size `Error` even when the
//   original error is propagated. We do NOT claim "no unwinding
//   allocations" — the ceiling below explicitly accounts for them.
//
// * Each `Error::syntax` boxes an `ErrorImpl { code, line, column }`
//   (error.rs:17-22, 230-234, 315-318): one fixed-size boxed struct per
//   error. No claim is made here about any message formatting the error
//   type may or may not perform; the ceiling above simply accounts for
//   (entered_frames + 1) fixed-size boxes.
//
// * Error count: ONE initial recursion error plus up to 127 unwinding
//   errors, i.e. at most `entered_frames + 1` boxed `ErrorImpl`s.
//
// * Deep nested OBJECTS also own up to 127 one-character keys: MapAccess's
//   `next_key_seed` deserializes each `MapKey` and `ValueVisitor::visit_str`
//   calls `to_owned` (shamir-types/src/types/value.rs:204-211); the actual
//   parser map insert does not finish when the nested value errors, but we
//   still count the owned keys conservatively.
//
// * The registry wraps the failure in its own `decode_failed` code string
//   (registry.rs:63-69, 13 bytes), plus a small explicit slack for
//   transient parser scaffolding (Vec/stack bookkeeping, scratch buffers).
//
// There are NO JSON-declared length/count fields in the JSON grammar, so
// an attacker-declared-count inflation mutation (claiming N elements up
// front) is NOT applicable to these inputs.
//
// Ceiling per case = BASE_ALLOWANCE + (entered_frames + 1) * 64
//                    + owned_key_count * 16,
// where 64 bytes safely covers one boxed fixed-size `ErrorImpl`, 16 bytes
// is a generous bound per one-character owned key, entered_frames =
// min(depth, 127), and owned_key_count = min(depth, 127) for deep objects,
// 0 for deep arrays. This is a BYTE ceiling (not an allocation-call
// count), measured over the synchronous registry parse only.
const ERROR_IMPL_BOX_BYTES: usize = 64;
const OWNED_KEY_BYTES: usize = 16;
/// Registry `decode_failed` code string (13 bytes) + slack for transient
/// parser scaffolding (scratch buffers, stack bookkeeping).
const ALLOC_BASE_ALLOWANCE: usize = 4096;
/// serde_json enters at most 127 frames: `check_recursion!` (de.rs:1372-1377)
/// fails when `remaining_depth` reaches 0, BEFORE entering the 128th frame.
const SERDE_ENTERED_FRAME_MAX: usize = 127;

/// Whether the deep refused input nests arrays or objects (objects also own
/// one-character keys).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum DeepShape {
    Array,
    Object,
}

/// Compute the per-case byte ceiling from the derivation above.
fn alloc_byte_ceiling(depth: usize, shape: DeepShape) -> usize {
    let entered_frames = depth.min(SERDE_ENTERED_FRAME_MAX);
    let owned_key_count = match shape {
        DeepShape::Array => 0,
        DeepShape::Object => depth.min(SERDE_ENTERED_FRAME_MAX),
    };
    ALLOC_BASE_ALLOWANCE
        + (entered_frames + 1) * ERROR_IMPL_BOX_BYTES
        + owned_key_count * OWNED_KEY_BYTES
}

/// Assert one deep input is refused with the typed `decode_failed` code and
/// that its measured allocation BYTES stay under the per-case ceiling
/// computed from its actual depth and shape.
fn assert_deep_refusal_alloc_bounded(case: &str, text: &str, depth: usize, shape: DeepShape) {
    let r = reg();
    // The argument (a full copy of the input) is constructed BEFORE arming
    // `measure`, so the measurement covers only the synchronous registry
    // parse; the whole call runs under the test's `guarded()` watchdog.
    let arg = s(text);
    let ceiling = alloc_byte_ceiling(depth, shape);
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
        "{case}: {bytes} bytes allocated exceeds per-case ceiling {ceiling} \
         (shape={shape:?}, depth={depth}, entered_frames={} = min(depth, 127), \
         errors ≤ entered_frames+1 boxed fixed-size ErrorImpl \
         (de.rs:1372-1377, de.rs:1433-1452, error.rs:315-318), owned_keys={} * 16B, \
         base {ALLOC_BASE_ALLOWANCE}B incl. decode_failed string registry.rs:63-69), hex={hex}",
        depth.min(SERDE_ENTERED_FRAME_MAX),
        match shape {
            DeepShape::Object => depth.min(SERDE_ENTERED_FRAME_MAX),
            DeepShape::Array => 0,
        }
    );
}

/// Seven measurement cases, each with its OWN computed bound: three
/// unclosed arrays (depths 1k/10k/1m), two balanced deep arrays (1k/10k),
/// two balanced deep objects (1k/10k). All get entered_frames = 127
/// (serde_json's limit); the object cases add up to 127 owned one-character
/// keys, so their ceilings are strictly larger than the array cases'.
#[test]
fn refused_deep_nesting_allocation_bounded_by_frames() {
    for n in [1_000_usize, 10_000, 1_000_000] {
        // Unclosed deep array: serde_json refuses via RecursionLimitExceeded
        // (check_recursion!, de.rs:1372-1377) after entering 127 frames,
        // independent of n.
        let text = "[".repeat(n);
        let case = format!("alloc_frames_depth_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            assert_deep_refusal_alloc_bounded(&case, &text, n, DeepShape::Array);
        });
    }
}

#[test]
fn refused_closed_deep_array_allocation_bounded() {
    for n in [1_000_usize, 10_000] {
        // Balanced deep array (closed with matching brackets): still refused
        // at the recursion limit before any container is built.
        let text = format!("{}{}", "[".repeat(n), "]".repeat(n));
        let case = format!("alloc_closed_array_depth_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            assert_deep_refusal_alloc_bounded(&case, &text, n, DeepShape::Array);
        });
    }
}

#[test]
fn refused_deep_object_allocation_bounded() {
    for n in [1_000_usize, 10_000] {
        // Balanced deep object with repeated one-character keys: refused at
        // the recursion limit like the array shapes, but each entered frame
        // may also own a one-character key (to_owned, value.rs:204-211).
        let text = format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n));
        let case = format!("alloc_closed_object_depth_{n}");
        let t = text.clone();
        guarded(case.clone(), t, move || {
            assert_deep_refusal_alloc_bounded(&case, &text, n, DeepShape::Object);
        });
    }
}

/// POST-REFUSAL REGISTRY STATE: every invalid case AND the valid control
/// run in ONE `guarded` closure against ONE SAME registry instance `r`, so
/// a refusal cannot be hidden by a fresh registry. Each refusal is asserted
/// via the explicit typed `decode_failed` error of `parse_json`, with the
/// per-input case name and a ≤128-byte hex dump; then the valid control
/// goes through the SAME `r` and must return the exact value. Note: the
/// lone-surrogate escape `"\\ud800"` is deliberately NOT among the refusal
/// cases here (see `invalid_utf16_escape_refused` above for that single
/// dedicated refusal).
#[test]
fn refusals_leave_registry_usable() {
    let cases: Vec<(String, String)> = ["", "{", "}", "[1,", "1e999", "{\"a\":}"]
        .iter()
        .map(|t| (format!("registry_state[{t:?}]"), t.to_string()))
        .collect();
    let ctrl = "[1,true,null]".to_string();
    let label = cases
        .iter()
        .map(|(_, t)| t.as_str())
        .chain(std::iter::once(ctrl.as_str()))
        .collect::<Vec<&str>>()
        .join("|");
    guarded("registry_state".to_string(), label, move || {
        // ONE registry for every refusal AND the control.
        let r = reg();
        for (c, t) in &cases {
            let hex = hex_head(t.as_bytes());
            // Explicit typed-error refusal on the SAME registry `r`.
            let err = match r.call("parse_json", &[s(t)]) {
                Ok(v) => panic!("{c}: FINDING refused input accepted: {v:?} hex={hex}"),
                Err(e) => e,
            };
            assert_eq!(err.code, "decode_failed", "{c}: unexpected code, hex={hex}");
        }
        let ok = r.call("parse_json", &[s(&ctrl)]).unwrap_or_else(|e| {
            panic!(
                "registry_state: control refused after refusals on the SAME registry, hex={}: {e:?}",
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
            "registry_state: control result wrong, hex={}",
            hex_head(ctrl.as_bytes())
        );
    });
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
/// cases; the historical validator disagreement classes (lone surrogate,
/// out-of-range exponent, depth 128) are fixed in the validator.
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
