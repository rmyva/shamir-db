//! Hostile-input tests for `base::decode` / `base::decode16`
//! (base58btc grammar on untrusted strings).
//!
//! The production defect is FIXED: `base::decode` / `base::decode16`
//! refuse inputs longer than `MAX_TEXT_LEN` (22 — the longest base58
//! encoding of a 16-byte id) BEFORE decoding, because base-x decode cost grows
//! at least quadratically with input length. The former red oracles are
//! now plain tests. No 1M inputs are used.
//!
//! Harness invariant: every watchdog case in this module performs exactly
//! ONE parser entry invocation — either `base::decode` or `base::decode16`,
//! never both, and never `RecordId::from_str` (that lane lives under
//! `src/types/ids/record_id/hostile_input/`). Accepted values are asserted
//! through the crate encoder directly; typed refusals are matched against
//! `Base58Error` variants, never Display text.
//!
//! Determinism: the mutation/random corpus is built ONLY from fixed bytes
//! fed through `RecordId::try_from_bytes` and displayed via the crate
//! encoder (fixed xorshift seed). Producer-generated ids (`RecordId::system`,
//! `RecordId::from_ts_seq`) appear only as extra independent accepted
//! controls and never feed any corpus.

use crate::types::base::{self, Base58Error};
use crate::types::record_id::{RecordId, MAX_TEXT_LEN};

use super::prng::XorShift64Star;
use super::support::{input_hex, run_case};

/// Characters outside the base58btc alphabet (hostile replacements). Raw
/// 0xff/0x80 bytes are not representable in `&str`; these are the nearest
/// characters an anonymous client can send.
const OUTSIDE_CHARS: [char; 8] = ['\0', '0', 'O', 'I', 'l', '+', '/', '\u{ff}'];

/// Deterministic corpus items: fixed xorshift bytes through
/// `RecordId::try_from_bytes`, displayed via the crate encoder. Generation
/// guarantees at least one exactly-22-char text (the maximum accepted id
/// text length) for the accepted-boundary control: if the first six fixed
/// draws miss, further fixed-seed draws are taken for that slot only.
fn corpus_items() -> Vec<([u8; 16], String)> {
    let mut rng = XorShift64Star::new(0x2164_C002_0000_00FF);
    let mut items: Vec<([u8; 16], String)> = Vec::new();
    while items.len() < 6 {
        let mut bytes = [0u8; 16];
        for slot in bytes.iter_mut() {
            *slot = (rng.next_u64() & 0xff) as u8;
        }
        let text = RecordId::try_from_bytes(&bytes)
            .expect("fixed corpus bytes must be exactly 16 bytes")
            .to_string();
        let have_22 = items.iter().any(|(_, t)| t.len() == 22);
        if items.len() == 5 && !have_22 && text.len() != 22 {
            continue; // keep drawing from the fixed seed until a 22-char id appears
        }
        items.push((bytes, text));
    }
    debug_assert!(
        items.iter().any(|(_, t)| t.len() == 22),
        "deterministic corpus must contain an exactly-22-char encoding"
    );
    items
}

fn corpus_texts() -> Vec<String> {
    corpus_items().into_iter().map(|(_, t)| t).collect()
}

/// Producer-generated accepted controls (`RecordId::system` deterministic;
/// `from_ts_seq` random tail). Extra independent controls only.
fn producer_control_texts() -> Vec<String> {
    let mut ids = vec![RecordId::system("shamir"), RecordId::system("x")];
    ids.push(RecordId::from_ts_seq(1_769_817_600_000_000, 1));
    ids.iter().map(|id| id.to_string()).collect()
}

/// The exact base58btc alphabet, harvested from the crate's own encoder
/// output (never hand-typed): every alphabet char occurs in the encoding of
/// some single byte, and no other char can occur.
fn alphabet_chars() -> Vec<char> {
    let mut chars: Vec<char> = Vec::new();
    for byte in 0u8..=255 {
        chars.extend(base::encode(&[byte]).chars());
    }
    chars.sort_unstable();
    chars.dedup();
    chars
}

fn is_valid_alphabet(text: &str) -> bool {
    let alphabet = alphabet_chars();
    text.chars().all(|c| alphabet.binary_search(&c).is_ok())
}

fn is_decode_error(e: &Base58Error) -> bool {
    matches!(e, Base58Error::DecodeError(_))
}

fn is_length_error(e: &Base58Error) -> bool {
    matches!(e, Base58Error::InvalidLength { expected: 16, .. })
}

/// Strict accepted-value oracle using ONLY the crate encoder (no second
/// parse): for base58, `base::encode(base::decode(t))` must equal `t`
/// EXACTLY — decode/encode round-trips are identity on every valid string,
/// so any disagreement is a decoder/encoder defect.
fn assert_canonical_reencode(bytes: &[u8], input: &str, case: &str) {
    assert_eq!(
        base::encode(bytes),
        input,
        "{case}: decoder/encoder disagreement — input does not canonically \
         re-encode to itself"
    );
}

#[test]
fn accepted_seed_control_roundtrip() {
    // Deterministic corpus: decode16 on the encoder's own canonical text
    // (one parse per case), asserted byte-exact and canonically printed.
    for (index, input) in corpus_texts().into_iter().enumerate() {
        let diag = input_hex(input.as_bytes());
        run_case(
            &format!("accepted_corpus_control_index_{index}"),
            diag,
            move || {
                let value = base::decode16(&input)
                    .unwrap_or_else(|e| panic!("corpus text must decode16: {e:?}"));
                assert_eq!(
                    base::encode(&value),
                    input,
                    "crate encoder is not canonical for its own corpus seed"
                );
                Ok(())
            },
        );
    }
    // Direct-decode controls over the same fixed corpus: per item ONE
    // run_case with exactly one base::decode call; decoded bytes must equal
    // the fixed seed bytes exactly and re-encode strictly to the input.
    for (index, (seed_bytes, input)) in corpus_items().into_iter().enumerate() {
        let diag = input_hex(input.as_bytes());
        run_case(
            &format!("accepted_corpus_direct_decode_index_{index}"),
            diag,
            move || {
                let decoded = base::decode(&input)
                    .unwrap_or_else(|e| panic!("corpus seed must decode directly, got {e:?}"));
                assert_eq!(
                    &decoded, &seed_bytes,
                    "decoded bytes must exactly equal the fixed seed bytes"
                );
                assert_eq!(
                    base::encode(&decoded),
                    input,
                    "direct decode must strictly re-encode to the exact input"
                );
                Ok(())
            },
        );
    }
    // Producer-generated accepted controls (independent, corpus-excluded).
    for (index, input) in producer_control_texts().into_iter().enumerate() {
        let diag = input_hex(input.as_bytes());
        run_case(
            &format!("accepted_producer_control_index_{index}"),
            diag,
            move || {
                let value = base::decode16(&input)
                    .unwrap_or_else(|e| panic!("producer text must decode16: {e:?}"));
                assert_eq!(
                    base::encode(&value),
                    input,
                    "producer id is not canonically printed"
                );
                Ok(())
            },
        );
    }
}

#[test]
fn outside_alphabet_refused() {
    // Every hostile text gets exactly two watchdog cases, one per parser
    // (`base::decode`, then `base::decode16`); each case performs exactly
    // ONE parser call. Both must refuse with DecodeError — an
    // outside-alphabet char can never be a length refusal.
    let seeds = corpus_texts();
    for ch in OUTSIDE_CHARS {
        let mut cases: Vec<(String, Option<usize>)> = vec![(ch.to_string(), None)];
        for seed in &seeds {
            for offset in [0usize, seed.len() / 2, seed.len()] {
                let mut text = seed.clone();
                text.insert(offset, ch);
                cases.push((text, Some(offset)));
            }
        }
        for (text, offset) in cases {
            let input = text;
            let diag = input_hex(input.as_bytes());
            let name = format!(
                "outside_alphabet_ch_{}{}",
                ch.escape_default(),
                offset.map(|o| format!("_off_{o}")).unwrap_or_default()
            );
            let detail = format!("outside-alphabet char {ch:?} at offset {offset:?}");
            // Each of the two per-parser cases owns its own clones of the
            // input, diagnostic hex and detail text (no shared move reuse).
            run_case(&name, diag.clone(), {
                let input = input.clone();
                let detail = detail.clone();
                move || {
                    match base::decode(&input) {
                        Ok(bytes) => panic!(
                            "{detail}: base::decode accepted outside-alphabet input ({bytes:?})"
                        ),
                        Err(e) => assert!(
                            is_decode_error(&e),
                            "{detail}: base::decode refused with unexpected variant {e:?}"
                        ),
                    }
                    Ok(())
                }
            });
            run_case(&format!("{name}_decode16"), diag, move || {
                match base::decode16(&input) {
                    Ok(value) => panic!(
                        "{detail}: decode16 accepted outside-alphabet input ({})",
                        base::encode(&value)
                    ),
                    Err(e) => assert!(
                        is_decode_error(&e),
                        "{detail}: decode16 refused with unexpected variant {e:?}"
                    ),
                }
                Ok(())
            });
        }
    }
}

#[test]
fn decoded_length_must_be_exactly_16() {
    // Empty input: decode must be the empty vector (green control, one
    // parse), decode16 must be a typed InvalidLength with exact actual 0.
    run_case("decode_empty_len_0", input_hex(b""), || {
        assert_eq!(
            base::decode(""),
            Ok(Vec::new()),
            "base::decode(\"\") must be Ok(Vec::new())"
        );
        Ok(())
    });
    run_case("decode16_empty_len_0", input_hex(b""), || {
        match base::decode16("") {
            Err(Base58Error::InvalidLength {
                expected: 16,
                actual,
            }) => {
                assert_eq!(actual, 0, "empty input must report actual length 0")
            }
            other => panic!("empty input must be a typed length refusal, got {other:?}"),
        }
        Ok(())
    });
    // Every proper prefix of every deterministic corpus text is its own
    // watchdog case, alternating parser per prefix length so each case has
    // exactly one parse. Prefixes of a canonical text are valid-alphabet,
    // so the exact expected outcomes are enumerated:
    //   decode:  always Ok (valid alphabet); the value must canonically
    //            re-encode to the prefix itself (a prefix of a canonical
    //            text is canonical for its decoded value).
    //   decode16: Ok(16 bytes, canonical) OR typed InvalidLength — never
    //            DecodeError.
    for seed in corpus_texts() {
        for end in 1..seed.len() {
            let prefix = seed[..end].to_string();
            let diag = input_hex(prefix.as_bytes());
            let name = format!("length_gate_prefix_len_{end}");
            if end % 2 == 0 {
                run_case(&name, diag, move || {
                    match base::decode16(&prefix) {
                        Ok(value) => assert_eq!(
                            base::encode(&value),
                            prefix,
                            "prefix of length {end} does not canonically re-encode to itself"
                        ),
                        Err(e) => assert!(
                            is_length_error(&e),
                            "prefix of length {end} refused with {e:?}; valid-alphabet input \
                             must be InvalidLength"
                        ),
                    }
                    Ok(())
                });
            } else {
                run_case(&name, diag, move || {
                    match base::decode(&prefix) {
                        Ok(bytes) => assert_canonical_reencode(&bytes, &prefix, "prefix decode"),
                        Err(e) => {
                            panic!("prefix of length {end} (valid alphabet) must decode, got {e:?}")
                        }
                    }
                    Ok(())
                });
            }
        }
    }
}

#[test]
fn single_replacement_refused_or_stable() {
    // In-alphabet replacements may legitimately yield a different valid id
    // (no checksum): inherent, not a defect. The oracle is value stability:
    // whatever is decoded must canonically re-encode to the input (or to
    // the input with excess leading '1's collapsed), and refusals must be
    // exactly typed (valid alphabet => InvalidLength in-cap, InputTooLong
    // over cap, else DecodeError).
    // Each watchdog case performs exactly one parser call, alternating
    // decode / decode16 per replacement character.
    let seeds = corpus_texts();
    let mut replacement_chars = OUTSIDE_CHARS.to_vec();
    replacement_chars.push('\u{7f}');
    replacement_chars.push('\u{80}');
    replacement_chars.extend(['1', 'z', '9']);
    for seed in &seeds {
        for offset in 0..seed.len() {
            for (ch_index, &ch) in replacement_chars.iter().enumerate() {
                if ch.is_ascii() && seed.as_bytes()[offset] == ch as u8 {
                    continue; // no-op flips are forbidden
                }
                let mut text = seed.clone();
                text.replace_range(offset..offset + 1, &ch.to_string());
                let diag = input_hex(text.as_bytes());
                let detail = format!(
                    "replacement at offset {offset} with {:?} (index {ch_index})",
                    ch.escape_default()
                );
                if ch_index % 2 == 0 {
                    let name = format!(
                        "replace_off_{offset}_idx_{ch_index}_decode_ch_{:?}",
                        ch.escape_default()
                    );
                    run_case(&name, diag, move || {
                        // Over-cap inputs are refused BEFORE decoding; the
                        // typed refusal must classify by alphabet exactly
                        // as in-cap ones.
                        if text.len() > MAX_TEXT_LEN {
                            match base::decode(&text) {
                                Ok(bytes) => {
                                    panic!("{detail}: over-cap input accepted ({bytes:?})")
                                }
                                Err(e) => {
                                    if is_valid_alphabet(&text) {
                                        match e {
                                            Base58Error::InputTooLong { max, actual } => {
                                                assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                                                assert_eq!(
                                                    actual,
                                                    text.chars().count(),
                                                    "refusal carries the exact character count"
                                                );
                                            }
                                            other => panic!(
                                                "{detail}: over-cap valid-alphabet input must be typed InputTooLong, got {other:?}"
                                            ),
                                        }
                                    } else {
                                        assert!(
                                            is_decode_error(&e),
                                            "{detail}: over-cap invalid-alphabet input refused with {e:?}; \
                                             only DecodeError is admissible"
                                        );
                                    }
                                }
                            }
                            return Ok(());
                        }
                        // Direct decode is strict: a valid-alphabet input
                        // must decode and canonically re-encode EXACTLY; an
                        // Err is admissible only for invalid alphabet.
                        if is_valid_alphabet(&text) {
                            let bytes = base::decode(&text).unwrap_or_else(|e| {
                                panic!("{detail}: valid-alphabet input must decode, got {e:?}")
                            });
                            assert_eq!(
                                base::encode(&bytes),
                                text,
                                "{detail}: decoded value does not strictly re-encode to the input"
                            );
                        } else {
                            match base::decode(&text) {
                                Ok(bytes) => {
                                    panic!("{detail}: invalid-alphabet input accepted ({bytes:?})")
                                }
                                Err(e) => assert!(
                                    is_decode_error(&e),
                                    "{detail}: decode refused with unexpected variant {e:?}"
                                ),
                            }
                        }
                        Ok(())
                    });
                } else {
                    let name = format!(
                        "replace_off_{offset}_idx_{ch_index}_decode16_ch_{:?}",
                        ch.escape_default()
                    );
                    run_case(&name, diag, move || {
                        // Over-cap inputs are refused BEFORE decoding; the
                        // typed refusal must classify by alphabet exactly
                        // as in-cap ones.
                        if text.len() > MAX_TEXT_LEN {
                            match base::decode16(&text) {
                                Ok(value) => panic!(
                                    "{detail}: over-cap input accepted ({})",
                                    base::encode(&value)
                                ),
                                Err(e) => {
                                    if is_valid_alphabet(&text) {
                                        match e {
                                            Base58Error::InputTooLong { max, actual } => {
                                                assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                                                assert_eq!(
                                                    actual,
                                                    text.chars().count(),
                                                    "refusal carries the exact character count"
                                                );
                                            }
                                            other => panic!(
                                                "{detail}: over-cap valid-alphabet input must be typed InputTooLong, got {other:?}"
                                            ),
                                        }
                                    } else {
                                        assert!(
                                            is_decode_error(&e),
                                            "{detail}: over-cap invalid-alphabet input refused with {e:?}; \
                                             only DecodeError is admissible"
                                        );
                                    }
                                }
                            }
                            return Ok(());
                        }
                        match base::decode16(&text) {
                            Ok(value) => assert_canonical_reencode(&value, &text, &detail),
                            Err(e) => {
                                if is_valid_alphabet(&text) {
                                    assert!(
                                        is_length_error(&e),
                                        "{detail}: valid-alphabet input refused with {e:?}; \
                                         only InvalidLength is admissible"
                                    );
                                } else {
                                    assert!(
                                        is_decode_error(&e),
                                        "{detail}: invalid-alphabet input refused with {e:?}; \
                                         only DecodeError is admissible"
                                    );
                                }
                            }
                        }
                        Ok(())
                    });
                }
            }
        }
    }
}

#[test]
fn pseudo_random_strings_all_outcomes_asserted() {
    // N=600 fixed-seed cases over the deterministic alphabet + hostile
    // chars. Each watchdog case performs exactly ONE parser call
    // (alternating decode / decode16 by case index) and EVERY outcome is
    // asserted.
    const N: usize = 600;
    let mut rng = XorShift64Star::new(0x5EED_2164_300F_00BA);
    let mut pool = alphabet_chars();
    pool.extend(OUTSIDE_CHARS);
    pool.push('\u{7f}');
    pool.push('\u{80}');
    pool.push('\u{e9}');
    for case in 0..N {
        let len = rng.below(49);
        let mut text = String::with_capacity(len);
        for _ in 0..len {
            text.push(*rng.pick(&pool));
        }
        let input = text;
        let diag = input_hex(input.as_bytes());
        let valid = is_valid_alphabet(&input);
        let name = format!("pseudo_random_case_{case}_len_{}", input.len());
        if case % 2 == 0 {
            run_case(&name, diag, move || {
                // Over-cap inputs are refused BEFORE decoding; the typed
                // refusal must classify by alphabet exactly as in-cap ones.
                if input.len() > MAX_TEXT_LEN {
                    match base::decode16(&input) {
                        Ok(value) => {
                            panic!("{case}: over-cap input accepted ({})", base::encode(&value))
                        }
                        Err(e) => {
                            if valid {
                                assert!(
                                    valid && input.len() > MAX_TEXT_LEN,
                                    "{case}: over-cap branch requires valid alphabet and input over the cap"
                                );
                                match e {
                                    Base58Error::InputTooLong { max, actual } => {
                                        assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                                        assert_eq!(
                                            actual,
                                            input.chars().count(),
                                            "refusal carries the exact character count"
                                        );
                                    }
                                    other => panic!(
                                        "{case}: over-cap valid-alphabet input must be typed InputTooLong, got {other:?}"
                                    ),
                                }
                            } else {
                                assert!(
                                    is_decode_error(&e),
                                    "{case}: over-cap invalid-alphabet input refused with {e:?}"
                                );
                            }
                        }
                    }
                    return Ok(());
                }
                match base::decode16(&input) {
                    Ok(value) => {
                        assert_eq!(
                            base::encode(&value),
                            input,
                            "{case}: accepted value does not canonically re-encode to the input"
                        );
                    }
                    Err(e) => {
                        if is_valid_alphabet(&input) {
                            assert!(
                                is_length_error(&e),
                                "{case}: valid-alphabet input refused with {e:?}"
                            );
                        } else {
                            assert!(
                                is_decode_error(&e),
                                "{case}: invalid-alphabet input refused with {e:?}"
                            );
                        }
                    }
                }
                Ok(())
            });
        } else {
            run_case(&name, diag, move || {
                // Over-cap inputs are refused BEFORE decoding; the typed
                // refusal must classify by alphabet exactly as in-cap ones.
                if input.len() > MAX_TEXT_LEN {
                    match base::decode(&input) {
                        Ok(bytes) => panic!("{case}: over-cap input accepted ({bytes:?})"),
                        Err(e) => {
                            if valid {
                                assert!(
                                    valid && input.len() > MAX_TEXT_LEN,
                                    "{case}: over-cap branch requires valid alphabet and input over the cap"
                                );
                                match e {
                                    Base58Error::InputTooLong { max, actual } => {
                                        assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                                        assert_eq!(
                                            actual,
                                            input.chars().count(),
                                            "refusal carries the exact character count"
                                        );
                                    }
                                    other => panic!(
                                        "{case}: over-cap valid-alphabet input must be typed InputTooLong, got {other:?}"
                                    ),
                                }
                            } else {
                                assert!(
                                    is_decode_error(&e),
                                    "{case}: over-cap invalid-alphabet input refused with {e:?}"
                                );
                            }
                        }
                    }
                    return Ok(());
                }
                // Direct decode is strict: valid alphabet must decode and
                // canonically re-encode EXACTLY; Err only when !valid.
                if valid {
                    let bytes = base::decode(&input).unwrap_or_else(|e| {
                        panic!("{case}: valid-alphabet input must decode, got {e:?}")
                    });
                    assert_eq!(
                        base::encode(&bytes),
                        input,
                        "{case}: decoded value does not strictly re-encode to the input"
                    );
                } else {
                    match base::decode(&input) {
                        Ok(bytes) => panic!("{case}: invalid-alphabet input accepted ({bytes:?})"),
                        Err(e) => assert!(
                            is_decode_error(&e),
                            "{case}: decode refused with unexpected variant {e:?}"
                        ),
                    }
                }
                Ok(())
            });
        }
    }
}

/// `base::decode` refuses any input longer than `MAX_TEXT_LEN` (22)
/// with the typed `InputTooLong` BEFORE decoding; this 100_000-char
/// valid-alphabet input must be refused within the watchdog (the former
/// red oracle `red_oracle_decode_100k_zed_refused_within_watchdog`).
#[test]
fn decode_100k_zed_refused_before_decoding() {
    let text = "z".repeat(100_000);
    let diag = input_hex(text.as_bytes());
    run_case(
        "decode_100k_zed_len_100000",
        diag,
        move || match base::decode(&text) {
            Ok(bytes) => panic!(
                "100k-char input decoded to {} bytes; expected a pre-decode length refusal",
                bytes.len()
            ),
            Err(e) => {
                match e {
                    Base58Error::InputTooLong { max, actual } => {
                        assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                        assert_eq!(
                            actual,
                            text.chars().count(),
                            "refusal carries the exact character count"
                        );
                    }
                    other => panic!(
                        "100k-char valid-alphabet input must be a typed InputTooLong refusal, got {other:?}"
                    ),
                }
                Ok(())
            }
        },
    );
}

/// Same finding with an all-'1' input: leading '1's decode cheaply to zero
/// bytes, so the 100_000-char input must be refused by the length pre-check
/// before decoding (the former red oracle
/// `red_oracle_decode_100k_leading_ones_refused_within_watchdog`).
#[test]
fn decode_100k_leading_ones_refused_before_decoding() {
    let text = "1".repeat(100_000);
    let diag = input_hex(text.as_bytes());
    run_case(
        "decode_100k_ones_len_100000",
        diag,
        move || match base::decode(&text) {
            Ok(bytes) => panic!(
                "100k all-ones input decoded to {} bytes; expected a pre-decode length refusal",
                bytes.len()
            ),
            Err(e) => {
                match e {
                    Base58Error::InputTooLong { max, actual } => {
                        assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                        assert_eq!(
                            actual,
                            text.chars().count(),
                            "refusal carries the exact character count"
                        );
                    }
                    other => panic!(
                        "100k all-ones input must be a typed InputTooLong refusal, got {other:?}"
                    ),
                }
                Ok(())
            }
        },
    );
}

#[test]
fn green_accepted_max_22_char_seed_id() {
    // GREEN control at the exact accepted boundary: the deterministic corpus
    // provably contains a REAL 22-char id (see `corpus_items`). One parse
    // per case. The accepted value must be a success whose bytes equal the
    // fixed corpus bytes and whose canonical encoding equals the exact input.
    let items = corpus_items();
    let index = items
        .iter()
        .position(|(_, t)| t.len() == 22)
        .expect("deterministic corpus must contain a 22-char encoding");
    let (seed_bytes, input) = items
        .into_iter()
        .nth(index)
        .expect("corpus index must exist");
    let diag = input_hex(input.as_bytes());
    run_case(
        &format!("green_accepted_22_char_seed_index_{index}_len_22"),
        diag,
        move || {
            let value = base::decode16(&input)
                .unwrap_or_else(|e| panic!("22-char corpus seed must be accepted, got {e:?}"));
            assert_eq!(
                &value, &seed_bytes,
                "decoded bytes must equal the fixed seed bytes"
            );
            assert_eq!(
                base::encode(&value),
                input,
                "canonical encoding must equal the exact 22-char input"
            );
            Ok(())
        },
    );
}

#[test]
fn green_boundary_valid_alphabet_23_char_typed_length_refusal() {
    // A valid-alphabet 23-char string is over the 22-char cap and must be
    // refused BEFORE decoding with the typed InputTooLong variant carrying
    // the exact input length, never DecodeError and never InvalidLength.
    // One parse per case.
    let text = "z".repeat(23);
    let diag = input_hex(text.as_bytes());
    run_case("green_boundary_23_z_len_23", diag, move || {
        match base::decode16(&text) {
            Err(Base58Error::InputTooLong { max, actual }) => {
                assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                assert_eq!(actual, 23, "23-char z-run reports its exact input length");
            }
            other => panic!(
                "23-char valid-alphabet string must be a typed InputTooLong refusal, got {other:?}"
            ),
        }
        Ok(())
    });
    // All-'1' 23-char string: the typed refusal must report the exact
    // input length as actual.
    let ones = "1".repeat(23);
    let diag = input_hex(ones.as_bytes());
    run_case("green_boundary_23_ones_len_23", diag, move || {
        match base::decode16(&ones) {
            Err(Base58Error::InputTooLong { max, actual }) => {
                assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                assert_eq!(actual, 23, "23 leading ones report the exact input length");
            }
            other => {
                panic!(
                    "23-char all-ones string must be a typed InputTooLong refusal, got {other:?}"
                )
            }
        }
        Ok(())
    });
    // Invalid alphabet at the same length must stay a typed DecodeError.
    let invalid = "0".repeat(23);
    let diag = input_hex(invalid.as_bytes());
    run_case(
        "green_boundary_23_invalid_alphabet_len_23",
        diag,
        move || {
            match base::decode16(&invalid) {
                Err(e) => assert!(
                    is_decode_error(&e),
                    "invalid-alphabet input refused with {e:?}; only DecodeError is admissible"
                ),
                Ok(value) => panic!(
                    "23-char invalid-alphabet string accepted ({})",
                    base::encode(&value)
                ),
            }
            Ok(())
        },
    );
}

#[test]
fn green_boundary_long_valid_alphabet_typed_refusals() {
    // 2_000 and 10_000-char cases: over the 22-char cap they must be
    // refused BEFORE any decoding with the typed InputTooLong variant
    // (exact max and input length), inside the 2 s watchdog. No
    // performance tests are used.
    for len in [2_000usize, 10_000usize] {
        let text = "z".repeat(len);
        let diag = input_hex(text.as_bytes());
        run_case(
            &format!("green_long_valid_alphabet_len_{len}"),
            diag,
            move || {
                match base::decode16(&text) {
                    Err(Base58Error::InputTooLong { max, actual }) => {
                        assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                        assert_eq!(
                            actual, len,
                            "refusal reports the exact input length"
                        );
                    }
                    other => panic!(
                    "{len}-char valid-alphabet string must be a typed InputTooLong refusal, got {other:?}"
                ),
                }
                Ok(())
            },
        );
    }
}
