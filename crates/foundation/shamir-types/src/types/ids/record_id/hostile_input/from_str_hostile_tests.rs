//! Hostile-input tests for `RecordId::from_str`
//! (src/types/ids/record_id.rs:170-172), run as descendant test modules of
//! `record_id.rs` so the private `RecordIdError(Base58Error)` tuple field
//! can be matched directly (`err.0`) with no visibility widening and no
//! Display-prefix parsing.
//!
//! The production defect is FIXED: `from_str` delegates to
//! `base::decode16`, which refuses inputs longer than 22 chars (the longest
//! base58 encoding of a 16-byte id) BEFORE decoding, so client-supplied
//! over-long ids can no longer burn superlinear CPU. The former red oracle
//! is now a plain test.
//!
//! Harness invariant: every watchdog case below contains exactly ONE
//! `from_str` invocation, and no `decode16`/`decode` call.

use crate::types::base::Base58Error;
use crate::types::record_id::{RecordId, MAX_TEXT_LEN};
use std::str::FromStr;

use super::prng::XorShift64Star;
use super::support::{input_hex, run_case};

/// Characters outside the base58 alphabet a client may send. Raw 0xff bytes
/// are not representable in `&str`; U+00FF is the character a client can
/// actually transmit in a string.
const OUTSIDE_CHARS: [char; 10] = ['\0', '0', 'O', 'I', 'l', '+', '/', ' ', '\t', '\u{ff}'];

/// Deterministic corpus items: fixed bytes through `try_from_bytes`,
/// displayed via the crate encoder. Never uses `from_ts_seq` (random tail),
/// which is reserved for independent producer controls. Generation
/// guarantees at least one exactly-22-char text for the accepted-boundary
/// control (see the base lane `corpus_items` for the same pattern).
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

/// Producer-generated accepted controls (`RecordId::system` is
/// deterministic; `from_ts_seq` has a random tail). Extra independent
/// controls only — they never feed the mutation/random corpus.
fn producer_control_texts() -> Vec<String> {
    let mut ids = vec![RecordId::system("shamir"), RecordId::system("x")];
    ids.push(RecordId::from_ts_seq(1_769_817_600_000_000, 1));
    ids.iter().map(|id| id.to_string()).collect()
}

fn base58_alphabet() -> Vec<char> {
    let mut chars: Vec<char> = Vec::new();
    for byte in 0u8..=255 {
        chars.extend(crate::types::base::encode(&[byte]).chars());
    }
    chars.sort_unstable();
    chars.dedup();
    chars
}

fn is_valid_alphabet(text: &str) -> bool {
    let alphabet = base58_alphabet();
    text.chars().all(|c| alphabet.binary_search(&c).is_ok())
}

/// Typed refusal oracle: the private inner `Base58Error` variant is matched
/// directly via the tuple field — never through Display text.
fn expect_typed(text: &str, case: &str) {
    match RecordId::from_str(text) {
        Ok(id) => panic!("{case}: expected refusal, got Ok {id}"),
        Err(err) => match err.0 {
            Base58Error::DecodeError(_) => {
                assert!(
                    !is_valid_alphabet(text),
                    "{case}: valid-alphabet input must never yield DecodeError"
                );
            }
            Base58Error::InvalidLength { expected: 16, .. } => {
                assert!(
                    is_valid_alphabet(text),
                    "{case}: invalid-alphabet input must yield DecodeError, got InvalidLength"
                );
            }
            other => panic!("{case}: unexpected error variant {other:?}"),
        },
    }
}

#[test]
fn from_str_refuses_outside_alphabet_and_empty() {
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
                "from_str_outside_alphabet_ch_{}{}",
                ch.escape_default(),
                offset.map(|o| format!("_off_{o}")).unwrap_or_default()
            );
            run_case(&name, diag, move || {
                expect_typed(&input, "outside-alphabet char");
                Ok(())
            });
        }
    }
    // The empty string decodes to zero bytes: the length gate must refuse it.
    run_case("from_str_empty_len_0", input_hex(b""), || {
        match RecordId::from_str("") {
            Ok(id) => panic!("empty string accepted, got Ok {id}"),
            Err(err) => assert!(
                matches!(err.0, Base58Error::InvalidLength { expected: 16, .. }),
                "empty string must be a typed InvalidLength refusal, got {:?}",
                err.0
            ),
        }
        Ok(())
    });
}

#[test]
fn from_str_prints_back_identical_text() {
    for (index, input) in corpus_texts().into_iter().enumerate() {
        let diag = input_hex(input.as_bytes());
        run_case(
            &format!("from_str_canonical_print_back_index_{index}"),
            diag,
            move || {
                let parsed = RecordId::from_str(&input)
                    .unwrap_or_else(|e| panic!("corpus text must parse: {:?}", e.0));
                // Re-encode stability via the crate encoder (Display uses it).
                let parsed_bytes = *parsed.as_bytes();
                assert_eq!(
                    crate::types::base::encode(&parsed_bytes),
                    input,
                    "accepted id must re-encode to the IDENTICAL text"
                );
                Ok(())
            },
        );
    }
    for (index, input) in producer_control_texts().into_iter().enumerate() {
        let diag = input_hex(input.as_bytes());
        run_case(
            &format!("from_str_producer_control_print_back_index_{index}"),
            diag,
            move || {
                let parsed = RecordId::from_str(&input)
                    .unwrap_or_else(|e| panic!("producer id must parse: {:?}", e.0));
                assert_eq!(
                    parsed.to_string(),
                    input,
                    "producer id must print back the IDENTICAL text"
                );
                Ok(())
            },
        );
    }
}

#[test]
fn canonical_form_second_text_oracle() {
    // RED-IF-FIRED ORACLE: base58 leading '1's stand for leading zero bytes,
    // so a text with a different number of leading '1's that still decodes
    // to exactly 16 bytes would be a SECOND text for the same id. Any
    // accepted variant must print back to ITSELF and never equal the seed
    // id unless the text IS the seed's own canonical text. If that fires,
    // it is the two-texts finding. Base-x decode is injective and the
    // 16-byte gate pins the leading-'1' count, so these variants are
    // predicted refused (valid alphabet): over-cap variants as typed
    // InputTooLong, in-cap ones as typed InvalidLength.
    for (index, (seed_bytes, canonical)) in corpus_items().into_iter().enumerate() {
        let mut variants: Vec<String> = vec![format!("1{canonical}")];
        if let Some(text) = canonical.strip_prefix('1') {
            variants.push(text.to_string());
        }
        for variant in variants {
            let canonical = canonical.clone();
            let lead1 = variant.chars().take_while(|&c| c == '1').count();
            let over_cap = variant.len() > MAX_TEXT_LEN;
            let diag = input_hex(variant.as_bytes());
            let name = format!(
                "from_str_second_text_index_{index}_len_{}_lead1_{lead1}",
                variant.len()
            );
            run_case(&name, diag, move || {
                // EXACTLY ONE parser call per watchdog case: the Ok arm must
                // prove the variant's seed bytes differ from the corpus seed
                // bytes, not merely that the texts differ.
                match RecordId::from_str(&variant) {
                    Ok(id) => {
                        assert_eq!(
                            id.to_string(),
                            variant,
                            "accepted variant is not its own canonical print-back"
                        );
                        if variant == canonical.clone() {
                            assert_eq!(
                                id.as_bytes(),
                                &seed_bytes,
                                "canonical variant must decode to its own seed bytes"
                            );
                        } else {
                            assert_ne!(
                                id.as_bytes(),
                                &seed_bytes,
                                "two different texts accepted for the same seed id"
                            );
                        }
                    }
                    Err(err) => {
                        if over_cap {
                            // Valid-alphabet over-cap variant: refused
                            // BEFORE decoding as typed InputTooLong.
                            match err.0 {
                                Base58Error::InputTooLong { max, actual } => {
                                    assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                                    assert_eq!(actual, variant.len(), "exact input length");
                                }
                                other => panic!(
                                    "over-cap valid-alphabet variant must be typed InputTooLong, got {other:?}"
                                ),
                            }
                        } else {
                            assert!(
                                matches!(err.0, Base58Error::InvalidLength { expected: 16, .. }),
                                "in-cap valid-alphabet variant must be refused as typed InvalidLength, got {:?}",
                                err.0
                            );
                        }
                    }
                }
                Ok(())
            });
        }
    }
}

/// `RecordId::from_str` refuses inputs longer than `MAX_TEXT_LEN` (22)
/// with the typed `InputTooLong` BEFORE decoding; a 100_000-char
/// valid-alphabet id must be refused within the watchdog (the former red
/// oracle `red_oracle_from_str_100k_refused_within_watchdog`).
#[test]
fn from_str_100k_refused_before_decoding() {
    let text = "z".repeat(100_000);
    let diag = input_hex(text.as_bytes());
    run_case("from_str_100k_len_100000", diag, move || {
        match RecordId::from_str(&text) {
            Ok(id) => panic!("100k-char id accepted: {id}"),
            Err(err) => match err.0 {
                Base58Error::InputTooLong { max, actual } => {
                    assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                    assert_eq!(actual, 100_000, "refusal carries the exact input length");
                }
                other => panic!(
                    "over-cap valid-alphabet id must be a typed InputTooLong refusal, got {other:?}"
                ),
            },
        }
        Ok(())
    });
}

#[test]
fn from_str_pseudo_random_strings_all_outcomes_asserted() {
    // N=200 fixed-seed cases; each watchdog case performs exactly ONE
    // from_str call and every outcome is asserted (accepted values via the
    // crate encoder only, refusals typed via err.0).
    const N: usize = 200;
    let mut rng = XorShift64Star::new(0x2164_F407_0BAD_BEEF);
    let mut pool = base58_alphabet();
    pool.extend(OUTSIDE_CHARS);
    for case in 0..N {
        let len = rng.below(49);
        let mut text = String::with_capacity(len);
        for _ in 0..len {
            text.push(*rng.pick(&pool));
        }
        let input = text;
        let diag = input_hex(input.as_bytes());
        let valid = is_valid_alphabet(&input);
        let over_cap = input.len() > MAX_TEXT_LEN;
        let name = format!("from_str_pseudo_random_case_{case}_len_{}", input.len());
        run_case(&name, diag, move || {
            match RecordId::from_str(&input) {
                Ok(id) => {
                    assert_eq!(
                        id.to_string(),
                        input,
                        "accepted text is not its own canonical print-back"
                    );
                }
                Err(err) => match err.0 {
                    Base58Error::DecodeError(_) => {
                        assert!(!valid, "valid-alphabet input must never yield DecodeError")
                    }
                    Base58Error::InvalidLength { expected: 16, .. } => assert!(
                        valid && !over_cap,
                        "in-cap valid-alphabet input must yield InvalidLength, got InvalidLength for valid={valid} over_cap={over_cap}"
                    ),
                    Base58Error::InputTooLong { max, actual } => {
                        assert!(
                            valid && over_cap,
                            "InputTooLong requires valid alphabet and input over the cap (valid={valid}, over_cap={over_cap})"
                        );
                        // Over-cap input: refused BEFORE decoding with the
                        // exact cap and character count, typed by alphabet.
                        assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                        assert_eq!(actual, input.chars().count(), "exact character count");
                    }
                    unexpected => panic!(
                        "unexpected typed refusal for pseudo-random input (valid={valid}): {:?}",
                        unexpected
                    ),
                },
            }
            Ok(())
        });
    }
}

#[test]
fn from_str_typed_refusals_over_hostile_corpus() {
    // Fixed-seed hostile corpus ('0', NUL, '/' mix): each watchdog case is
    // ONE from_str call asserting the exact typed refusal (all generated
    // inputs are invalid-alphabet, so DecodeError is the only admissible
    // variant; a length refusal there would be a mis-classification).
    let mut rng = XorShift64Star::new(0xB1D5_E5E5_2164_0300);
    for index in 0..200 {
        // At least one char: the empty string is the typed InvalidLength refusal.
        let len = 1 + rng.below(63);
        let mut text = String::with_capacity(len);
        for _ in 0..len {
            text.push(match rng.below(3) {
                0 => '0',
                1 => '\0',
                _ => '/',
            });
        }
        let input = text;
        let diag = input_hex(input.as_bytes());
        let name = format!("from_str_hostile_refusal_case_{index}_len_{}", input.len());
        run_case(&name, diag, move || {
            match RecordId::from_str(&input) {
                Ok(id) => panic!("generated hostile string accepted, got Ok {id}"),
                Err(err) => assert!(
                    matches!(err.0, Base58Error::DecodeError(_)),
                    "invalid-alphabet input must be a typed DecodeError refusal, got {:?}",
                    err.0
                ),
            }
            Ok(())
        });
    }
}

#[test]
fn from_str_green_accepted_max_22_char_seed_id() {
    // GREEN control at the exact accepted boundary: the deterministic corpus
    // provably contains a REAL 22-char id (see `corpus_items`). One parse.
    // Parser success, bytes equal the fixed seed, canonical encoding equals
    // the exact input.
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
        &format!("from_str_green_accepted_22_char_seed_index_{index}_len_22"),
        diag,
        move || {
            let parsed = RecordId::from_str(&input)
                .unwrap_or_else(|e| panic!("22-char corpus seed must parse, got {:?}", e.0));
            assert_eq!(
                parsed.as_bytes(),
                &seed_bytes,
                "parsed bytes must equal the fixed seed bytes"
            );
            assert_eq!(
                crate::types::base::encode(parsed.as_bytes()),
                input,
                "canonical encoding must equal the exact 22-char input"
            );
            Ok(())
        },
    );
}

#[test]
fn from_str_green_boundary_typed_length_refusals() {
    // 23, 2_000 and 10_000 valid-alphabet chars: each length is its own
    // individually named watchdog case with exactly ONE `from_str` call,
    // refused BEFORE decoding with the exact typed
    // `InputTooLong { max: MAX_TEXT_LEN, actual: len }` variant (matched
    // via the private tuple field, no Display text).
    // The lengths are all over the 22-char cap, so each refusal completes
    // inside the 2 s watchdog without any decoding work.
    for len in [23usize, 2_000usize, 10_000usize] {
        let text = "z".repeat(len);
        let diag = input_hex(text.as_bytes());
        run_case(
            &format!("from_str_green_typed_refusal_len_{len}"),
            diag,
            move || {
                match RecordId::from_str(&text) {
                    Ok(id) => panic!("{len}-char valid-alphabet id accepted: {id}"),
                    Err(err) => match err.0 {
                        Base58Error::InputTooLong { max, actual } => {
                            assert_eq!(max, MAX_TEXT_LEN, "refusal carries the cap");
                            assert_eq!(actual, len, "refusal carries the exact input length");
                        }
                        other => panic!(
                        "{len}-char valid-alphabet id must be a typed InputTooLong refusal, got {:?}",
                        other
                    ),
                    },
                }
                Ok(())
            },
        );
    }
}
