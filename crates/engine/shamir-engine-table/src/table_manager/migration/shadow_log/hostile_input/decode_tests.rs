//! Hostile decode tests for the migration shadow-log entry decoder
//! `decode_entry` (inventory row I:264, task #2191 lane 5).
//!
//! Consumer: the migration shadow log's `decode_entry` (private; this module
//! is its child, visibility is NOT widened). Producer: the same file's
//! `#[cfg(test)] encode_entry`, which is the exact
//! `[VERSION_BYTE 0x02 | postcard(entry)]` writer shape; every seed byte
//! comes from it. Oracle: a damaged shadow entry must end in the typed
//! `DbError::Codec` refusal — never a panic, a silent misparse, or replay
//! advance; the crash-recovery contract requires failing closed on an
//! unrecognized version byte, including the retired `0x01` bincode
//! generation (unsupported old format, refused rather than mis-decoded).

use shamir_types::types::record_id::RecordId;

use super::alloc::armed_bytes;
use super::prng::{hex_head, Xorshift};
use super::watchdog::run_case;
// `decode_entry` is private to the parent production module; this module
// is its grandchild, so the parent is `super::super` (no widening).
// `encode_entry` is `#[cfg(test)]` in the same parent module.
use super::super::{decode_entry, encode_entry};
use crate::table_manager::migration::shadow_log::{ShadowEntry, ShadowOp};

fn fail(case: &str, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{case}': {why}; len={}; hex(head)={}",
        input.len(),
        hex_head(input)
    )
}

fn seed_entry() -> ShadowEntry {
    ShadowEntry {
        lsn: 42,
        op: ShadowOp::Put {
            record_id: RecordId([7u8; 16]),
            value: vec![3u8; 8],
        },
    }
}

fn seed_bytes() -> Vec<u8> {
    encode_entry(&seed_entry())
        .map(|bytes| bytes.to_vec())
        .unwrap_or_else(|error| panic!("seed encode failed: {error}"))
}

fn codec(error: shamir_storage::error::DbError) -> Result<(), String> {
    match error {
        shamir_storage::error::DbError::Codec(_) => Ok(()),
        other => Err(format!("wrong error variant {other}")),
    }
}

/// Full-field value equality: lsn AND the entire op (record id and value),
/// not just the lsn.
fn assert_same_value(case: &str, decoded: &ShadowEntry, seed: &ShadowEntry, input: &[u8]) {
    assert_eq!(decoded.lsn, seed.lsn, "{case}: lsn must equal the seed");
    match (&decoded.op, &seed.op) {
        (
            ShadowOp::Put {
                record_id: a,
                value: va,
            },
            ShadowOp::Put {
                record_id: b,
                value: vb,
            },
        ) => {
            assert_eq!(a.0, b.0, "{case}: record id must equal the seed");
            assert_eq!(va, vb, "{case}: value must equal the seed");
        }
        _ => fail(case, input, "decoded op variant must equal the seed"),
    }
}

/// Full-field value equality (boolean form for differs-from-seed checks).
fn values_equal(a: &ShadowEntry, b: &ShadowEntry) -> bool {
    if a.lsn != b.lsn {
        return false;
    }
    match (&a.op, &b.op) {
        (
            ShadowOp::Put {
                record_id: a_id,
                value: a_value,
            },
            ShadowOp::Put {
                record_id: b_id,
                value: b_value,
            },
        ) => a_id.0 == b_id.0 && a_value == b_value,
        _ => false,
    }
}

/// Accepted-mutation stability: producer re-encode -> decode gives the
/// same value.
fn assert_stable(case: &str, decoded: &ShadowEntry, input: &[u8]) {
    let reencoded = encode_entry(decoded)
        .map(|bytes| bytes.to_vec())
        .unwrap_or_else(|error| panic!("{case}: producer re-encode failed: {error}"));
    let again = decode_entry(&reencoded)
        .unwrap_or_else(|error| panic!("{case}: re-decode failed: {error}"));
    assert_same_value(case, &again, decoded, input);
}

/// Control: decode(encode(x)) == x as DECODED VALUES.
#[test]
fn seed_control_roundtrip() {
    let seed = seed_bytes();
    let diag = seed.clone(); // diagnostic clone: run_case borrows, closure moves
    run_case("seed_control", &diag, move || {
        let decoded = decode_entry(&seed)
            .unwrap_or_else(|error| panic!("accepted seed must decode: {error}"));
        let seed_value = seed_entry();
        assert_eq!(
            decoded.lsn, seed_value.lsn,
            "decoded lsn must equal the seed"
        );
        match (&decoded.op, &seed_value.op) {
            (
                ShadowOp::Put {
                    record_id: a,
                    value: va,
                },
                ShadowOp::Put {
                    record_id: b,
                    value: vb,
                },
            ) => {
                assert_eq!(a, b, "record id must round-trip");
                assert_eq!(va, vb, "value must round-trip");
            }
            _ => panic!("decoded op must equal the seed op"),
        }
    });
}

/// Empty input and every proper prefix: typed `DbError::Codec` refusal
/// (empty input is the documented "missing version byte" case; a prefix
/// truncates the Postcard body).
#[test]
fn empty_and_prefixes_refuse() {
    let seed = seed_bytes();
    for cut in 0..seed.len() {
        let input = seed[..cut].to_vec();
        let diag = input.clone(); // diagnostic clone, see `seed_control`
        run_case("prefix", &diag, move || {
            if let Err(error) = decode_entry(&input) {
                if let Err(why) = codec(error) {
                    fail("prefix", &input, &why);
                }
            } else {
                fail("prefix", &input, "truncated entry accepted");
            }
        });
    }
    run_case("empty", &[], || match decode_entry(&[]) {
        Err(error) => {
            if let Err(why) = codec(error) {
                fail("empty", &[], &why);
            }
        }
        Ok(_) => fail("empty", &[], "empty input accepted"),
    });
}

/// Single-byte replacements by 00/ff/7f/80 at every offset (seed is well
/// under 512 bytes, stride 1). Oracle: typed refusal OR a decoded value
/// that DIFFERS from the seed; Postcard's strict helper refuses an
/// unconsumed suffix, so trailing damage inside the body cannot be ignored.
#[test]
fn single_byte_replacements_refuse_or_differ() {
    let seed = seed_bytes();
    for offset in 0..seed.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = seed.clone();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            let snapshot = input.clone();
            // Separate diagnostic clones: run_case borrows both arguments,
            // the closure moves its own copies (E0505).
            let case_arg = case.clone();
            let diag = snapshot.clone();
            run_case(&case_arg, &diag, move || match decode_entry(&snapshot) {
                Err(error) => {
                    if let Err(why) = codec(error) {
                        fail("single_byte_replacement", &snapshot, &why);
                    }
                }
                Ok(decoded) => {
                    let seed_value = seed_entry();
                    assert!(
                        !values_equal(&decoded, &seed_value),
                        "replaced byte at {offset} decoded to the seed value: the byte was ignored"
                    );
                    assert_stable("single_byte_replacement", &decoded, &snapshot);
                }
            });
        }
    }
}

/// The version byte is parsed from the real layout (`[VERSION_BYTE |
/// postcard]`) and rewritten to values the decoder must not accept. Every
/// version other than the current `0x02` must fail closed with the coded
/// refusal — including `0x01`, the retired bincode generation (unsupported
/// old format: refused, never decoded as Postcard), and `0x00`, `0x03`,
/// `0x7f`, `0x80` and `0xff`.
#[test]
fn unknown_version_bytes_fail_closed() {
    let seed = seed_bytes();
    assert_eq!(
        seed[0], 0x02,
        "the producer must stamp the current layout version byte"
    );
    for &version in &[0u8, 0x01, 0x03, 0x7f, 0x80, 0xff] {
        let mut input = seed.clone();
        input[0] = version;
        let case = format!("version={version:#04x}");
        let snapshot = input.clone();
        run_case(&case, &input, move || {
            if let Err(error) = decode_entry(&snapshot) {
                if let Err(why) = codec(error) {
                    fail("unknown_version", &snapshot, &why);
                }
            } else {
                fail("unknown_version", &snapshot, "unknown version accepted");
            }
        });
    }
}

/// Declared-length inflation derived from the encoder. Postcard writes the
/// trailing `value` (a `serde_bytes` byte buffer) as a LEB128 length prefix
/// plus the payload, so for an 8-byte value the length field sits exactly
/// `value_len + 1` bytes before the end of the buffer (one-byte varint,
/// asserted). Rewriting it to a claim larger than the buffer holds must end
/// in the typed refusal. VERIFIED against the pinned Postcard slice flavor
/// (`de/flavors.rs` `Slice::try_take_n`, `~197-209` in 1.1.3/1.2.0): the
/// claim is compared with the remaining byte count BEFORE a slice is taken,
/// so `deserialize_byte_buf` never allocates or copies anything proportional
/// to it — asserted via the armed counter staying under a small derived bound
/// for BOTH the +1 and the 16 MiB claim.
#[test]
fn inflated_declared_value_length() {
    let seed = seed_bytes();
    let value_len = 8usize;
    // One-byte varint length immediately before the 8 payload bytes.
    let length_field = seed.len() - value_len - 1;
    assert_eq!(
        seed[length_field], value_len as u8,
        "located region must hold the declared value length (encoder-derived offset)"
    );
    // One above what the buffer holds.
    let mut input = seed.clone();
    input[length_field] = value_len as u8 + 1;
    let snapshot = input.clone();
    let diag = snapshot.clone(); // diagnostic clone, see `seed_control`
    run_case("declared_len_plus_one", &diag, move || {
        match decode_entry(&snapshot) {
            Err(error) => {
                if let Err(why) = codec(error) {
                    fail("declared_len_plus_one", &snapshot, &why);
                }
            }
            Ok(_) => fail(
                "declared_len_plus_one",
                &snapshot,
                "inflated declared length accepted",
            ),
        }
    });
    // 16 MiB claim (LEB128 0x80 0x80 0x80 0x08): refused, and — derived from
    // Postcard's check-before-take slice flavor — the armed allocation must
    // stay BOUNDED (no reservation proportional to the claim).
    let mut big = seed.clone();
    big[length_field] = 0x80;
    big[length_field + 1] = 0x80;
    big[length_field + 2] = 0x80;
    big[length_field + 3] = 0x08;
    let snapshot = big.clone();
    let diag = snapshot.clone(); // diagnostic clone, see `seed_control`
    run_case("declared_len_16mib", &diag, move || {
        let (decoded, used) = armed_bytes(|| decode_entry(&snapshot));
        match decoded {
            Err(error) => {
                if let Err(why) = codec(error) {
                    fail("declared_len_16mib", &snapshot, &why);
                }
            }
            Ok(_) => panic!("16 MiB declared length accepted"),
        }
        // Bound derived from the code: nothing proportional to the claim is
        // reserved before the length check (Postcard `Slice::try_take_n`);
        // allow only the small fixed bookkeeping of a <100-byte body decode.
        assert!(
            used <= 4096,
            "allocation {used} must stay bounded: the slice flavor checks the \
             remaining length BEFORE taking the slice (no proportional reservation)"
        );
    });
}

/// Repeated enum-discriminant bytes derived from the PRODUCER seed: the
/// discriminant location comes from encoding a `Delete` twin with the same
/// `lsn` and locating the first differing byte after the version byte
/// (asserted); the seed is then mutated by repeating that located byte 10k
/// times before its remainder. Must end in the typed refusal rather than
/// recurse or misparse.
#[test]
fn repeated_variant_bytes_refuse() {
    let seed = seed_bytes();
    let twin_entry = ShadowEntry {
        lsn: 42,
        op: ShadowOp::Delete {
            record_id: RecordId([7u8; 16]),
        },
    };
    let twin = encode_entry(&twin_entry)
        .map(|bytes| bytes.to_vec())
        .unwrap_or_else(|error| panic!("twin encode failed: {error}"));
    assert_eq!(seed[0], twin[0], "version byte must be encoder-fixed");
    let disc = seed
        .iter()
        .zip(twin.iter())
        .position(|(a, b)| a != b)
        .expect("Put and Delete encodings must differ");
    assert!(disc >= 1, "discriminant must sit after the version byte");
    assert_ne!(seed[disc], twin[disc], "located discriminant must differ");
    let tag = seed[disc];
    let mut input = Vec::with_capacity(seed.len() + 10_000);
    input.extend_from_slice(&seed[..disc + 1]);
    input.extend(std::iter::repeat_n(tag, 10_000));
    input.extend_from_slice(&seed[disc + 1..]);
    let snapshot = input.clone();
    run_case("variant_repeat_10k", &input, move || {
        match decode_entry(&snapshot) {
            Err(error) => {
                if let Err(why) = codec(error) {
                    fail("variant_repeat_10k", &snapshot, &why);
                }
            }
            Ok(_) => fail(
                "variant_repeat_10k",
                &snapshot,
                "repeated variant tags accepted",
            ),
        }
    });
}

/// The canonical entry plus one trailing byte must end in the typed
/// `DbError::Codec` refusal: the writer `encode_entry` writes exactly
/// `[VERSION_BYTE 0x02 | postcard(entry)]`, and the strict Postcard helper
/// refuses an unconsumed suffix that bare `postcard::from_bytes` ignores, so
/// a trailing byte is never a valid encoding of the same crash-recovery
/// entry.
#[test]
fn trailing_byte_must_refuse() {
    let seed = seed_bytes();
    let mut input = seed.clone();
    input.push(0xff); // one trailing byte
    let snapshot = input.clone();
    run_case("trailing", &input, move || {
        match decode_entry(&snapshot) {
            Err(error @ shamir_storage::error::DbError::Codec(_)) => {
                // Typed refusal observed; recorded so the variant is part of
                // the oracle's failure output if the case ever fails.
                let _ = error;
            }
            Err(other) => fail(
                "trailing",
                &snapshot,
                &format!("wrong error variant {other} (expected DbError::Codec)"),
            ),
            Ok(decoded) => fail(
                "trailing",
                &snapshot,
                &format!("trailing byte accepted by decode_entry, decoded {decoded:?}"),
            ),
        }
    });
}

/// 64 pseudo-random byte strings from the fixed-seed xorshift: typed
/// refusal only.
#[test]
fn pseudo_random_inputs_refuse() {
    let mut rng = Xorshift::new(0x5EED_0264);
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let snapshot = input.clone();
        run_case(&case, &input, move || {
            if let Err(error) = decode_entry(&snapshot) {
                if let Err(why) = codec(error) {
                    fail("pseudo_random", &snapshot, &why);
                }
            } else {
                panic!("random input accepted");
            }
        });
    }
}

/// Allocation bound derived from the ACTUAL production decoder:
/// `decode_entry` decodes with the strict Postcard helper over a slice, NOT a
/// serde-json/serde-cap reader — the Postcard slice flavor
/// (`de/flavors.rs` `Slice::try_take_n`) compares a declared length with the
/// remaining input BEFORE taking or copying a slice, and the helper's byte
/// cap refuses an oversize input before decoding at all. The refusal path
/// here (valid version byte, truncated body) therefore hits that length
/// check, so the armed requested-byte total must stay SMALL and bounded —
/// asserted as 4 KiB, not a serde 1 MiB cap. The 16 MiB declared-length case
/// above shows even that claim allocates nothing proportional.
#[test]
fn allocation_bound_on_small_refusals() {
    let seed = seed_bytes();
    let mut truncated = seed.clone();
    truncated.truncate(12); // current version byte intact, body cut
    let diag = truncated.clone(); // diagnostic clone, see `seed_control`
    run_case("allocation_bound", &diag, move || {
        let (_, used) = armed_bytes(|| match decode_entry(&truncated) {
            Err(error) => {
                if let Err(why) = codec(error) {
                    fail("allocation_bound", &truncated, &why);
                }
            }
            Ok(_) => fail("allocation_bound", &truncated, "truncated entry accepted"),
        });
        assert!(
            used <= 4096,
            "small refusal allocated {used} bytes; derived bound is 4 KiB \
             (the Postcard slice flavor checks the remaining length before \
             taking the slice)"
        );
    });
}
