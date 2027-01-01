//! Hostile reopen tests for the sealed-segment sidecar decoder
//! `segment_meta::decode` (inventory row I:221, task #2191 lane 5).
//!
//! Consumer: `crates/storage/shamir-wal/src/entry/segment_meta.rs:142`
//! `decode` (pub(crate), reached directly).
//! Producer (seed): the same file's `encode` at `segment_meta.rs:79`; no
//! hand-typed bytes: every seed byte comes from `encode`.
//! Oracle: a damaged sidecar must decode to `None` (fall back to replay)
//! or to a value that is stable under re-encode; a corrupt `.meta` must
//! never authorize truncation differently than an absent one.

use super::alloc::armed_bytes;
use super::prng::Xorshift;
use super::watchdog::run_case;
// `decode`/`encode` and the length constants are `pub(crate)` on the
// production module; this module is its grandchild, so the crate path is
// used (no widening).
use crate::entry::segment_meta::{decode, encode, META_BODY_LEN, META_TOTAL_LEN};

/// Seed value with every bit pattern exercised.
const SEED_MAX_VERSION: u64 = 0x0102_0304_0506_0708;

/// Control: decode(encode(x)) == x as DECODED VALUES.
#[test]
fn seed_control_roundtrip() {
    let seed = encode(SEED_MAX_VERSION, true);
    // Separate diagnostic clone: `run_case` borrows its `input` argument
    // for the watchdog panic message, so the closure must capture a
    // DIFFERENT value than the borrowed one (E0505). Same pattern below.
    let diag = seed;
    run_case("seed_control", &diag, move || {
        let bytes = seed;
        let decoded = decode(&bytes).expect("encoded WMT4 seed must decode");
        assert_eq!(
            decoded.max_version, SEED_MAX_VERSION,
            "accepted-seed control must decode to the seed value"
        );
        // Canonical encoder: re-encode of the decoded value is byte-equal.
        assert_eq!(
            crate::entry::segment_meta::encode_with_min(
                decoded.max_version,
                decoded.min_version,
                decoded.pinned.expect("pin present"),
            )
            .as_slice(),
            &bytes[..]
        );
    });
}

/// CRC-consistent value mutation: the sidecar is integrity-checked but not
/// value-authenticated, so a mutation whose CRC is recomputed decodes to a
/// DIFFERENT valid value (inherent, checksum-free semantics). Oracle:
/// the decoded value differs from the seed and is stable under re-encode.
#[test]
fn consistent_crc_mutation_decodes_to_stable_different_value() {
    let seed = encode(SEED_MAX_VERSION, false);
    let diag = seed; // diagnostic copy, see `seed_control`
    run_case("crc_consistent_flip", &diag, move || {
        let mut bytes = seed;
        bytes[5] = 0xff;
        bytes[13] = 0xff;
        let crc = u32::from_le_bytes(bytes[META_BODY_LEN..].try_into().expect("crc slice"));
        let recomputed = crc32fast::hash(&bytes[..META_BODY_LEN]);
        assert_ne!(crc, recomputed, "fixture must really change the body");
        bytes[META_BODY_LEN..].copy_from_slice(&recomputed.to_le_bytes());
        let decoded = decode(&bytes).expect("crc-consistent mutation must decode");
        assert_ne!(
            decoded.max_version, SEED_MAX_VERSION,
            "changed body byte must change the decoded value (byte must not be ignored)"
        );
        let reencoded = crate::entry::segment_meta::encode_with_min(
            decoded.max_version,
            decoded.min_version,
            decoded.pinned.expect("pin present"),
        );
        assert_eq!(
            decode(&reencoded),
            Some(decoded),
            "stability under re-encode"
        );
    });
}

/// Empty input, every proper prefix, and one-past-end trailing bytes.
#[test]
fn prefixes_and_trailing_bytes_refuse_or_match_layout() {
    let seed = encode(SEED_MAX_VERSION, true);
    for cut in 0..seed.len() {
        let input = seed[..cut].to_vec();
        let diag = input.clone(); // diagnostic clone, see `seed_control`
        run_case("prefix", &diag, move || {
            assert_eq!(
                decode(&input),
                None,
                "short sidecar of len {cut} must decode to None"
            );
        });
    }
    // Documented read cap: read_blocking reads at most META_TOTAL_LEN + 1
    // bytes (segment_meta.rs:132-136, Vec::with_capacity(META_TOTAL_LEN+1))
    // BEFORE decoding, and decode requires exactly META_TOTAL_LEN, so a
    // trailing byte is refused without an allocation proportional to it.
    let mut trailing = seed.to_vec();
    trailing.push(0x00);
    let snapshot = trailing.clone();
    run_case("trailing_one", &trailing, move || {
        assert_eq!(decode(&snapshot), None, "trailing byte must refuse");
    });
    let mut padded = Vec::new();
    padded.extend_from_slice(&seed);
    padded.extend_from_slice(&[0x41u8; 4096]);
    let snapshot = padded.clone();
    run_case("trailing_many", &padded, move || {
        assert_eq!(decode(&snapshot), None, "trailing padding must refuse");
    });
}

/// Single-byte replacements by 00/ff/7f/80 at every offset. Seed is 26
/// bytes (<512), so the stride is 1 and every offset is covered.
/// Expected: typed `None` refusal, except the CRC-consistent value case
/// covered by its own test.
#[test]
fn single_byte_replacements_refuse() {
    let seed = encode(SEED_MAX_VERSION, true);
    for offset in 0..seed.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = seed;
            if input[offset] == byte {
                continue; // mutation changed nothing: skip (no no-op flips)
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            let snapshot = input;
            run_case(&case, &input, move || {
                let decoded = decode(&snapshot);
                if offset >= META_BODY_LEN {
                    // CRC field: almost certainly mismatched; max_version
                    // bytes 5..13 are inside the CRC-covered body too.
                    assert_eq!(
                        decoded, None,
                        "byte replacement at {offset} must not decode"
                    );
                } else {
                    assert_eq!(
                        decoded, None,
                        "body/header replacement at {offset} must break the CRC and refuse"
                    );
                }
            });
        }
    }
}

// Version and pin rewrites refuse before CRC; max/min mutations that keep
// a valid ordered range and recompute the checksum reach value decoding.
#[test]
fn inflated_field_values_refuse() {
    let seed = encode(SEED_MAX_VERSION, true);
    assert_eq!(seed[4], 4, "WMT4 version");
    let max = encode(u64::MAX, true);
    let min = encode(0, false);
    assert_eq!(&max[0..4], &min[0..4], "magic bytes must be encoder-fixed");
    assert_ne!(&max[5..13], &min[5..13], "max_version bytes must differ");
    assert_ne!(&max[13..21], &min[13..21], "min-positive bytes must differ");
    assert_ne!(max[21], min[21], "pin byte must differ");
    // Producer contract for the seed itself: located fields hold the
    // requested values and the stored CRC covers the body.
    assert_eq!(
        &seed[5..13],
        &SEED_MAX_VERSION.to_le_bytes(),
        "located [5..13] must hold the encoded max_version"
    );
    assert_eq!(seed[13..21], SEED_MAX_VERSION.to_le_bytes());
    assert_eq!(seed[21], u8::from(true), "pin byte follows the range");
    assert_eq!(
        u32::from_le_bytes(seed[META_BODY_LEN..].try_into().expect("crc slice")),
        crc32fast::hash(&seed[..META_BODY_LEN]),
        "located CRC covers body"
    );
    for &version in &[0u8, 2, 3, 0x7f, 0x80, 0xff] {
        let mut input = seed;
        input[4] = version;
        let case = format!("version={version}");
        let snapshot = input;
        run_case(&case, &input, move || {
            assert_eq!(
                decode(&snapshot),
                None,
                "unknown version must read as absent (pre-CRC refusal)"
            );
        });
    }
    for pin in [2u8, 0x7f, 0x80, 0xff] {
        let mut input = seed;
        input[21] = pin;
        let case = format!("pin={pin}");
        let snapshot = input;
        let diag = [pin];
        run_case(&case, &diag, move || {
            assert_eq!(
                decode(&snapshot),
                None,
                "invalid pin byte must refuse (pre-CRC refusal)"
            );
        });
    }
    // max_version inflation with a consistent CRC is the accepted-value
    // case; assert the decoded value tracks the rewritten bytes and is
    // stable under producer re-encode.
    for &value in &[u64::MAX, u32::MAX as u64, 1u64] {
        let mut input = seed;
        input[5..13].copy_from_slice(&value.to_le_bytes());
        input[13..21].copy_from_slice(&value.to_le_bytes());
        let crc = crc32fast::hash(&input[..META_BODY_LEN]);
        input[META_BODY_LEN..].copy_from_slice(&crc.to_le_bytes());
        let case = format!("max_version={value:#x}");
        let snapshot = input;
        run_case(&case, &input, move || {
            let decoded = decode(&snapshot).expect("valid ordered range must decode");
            assert_eq!(
                decoded.max_version, value,
                "crc-consistent max_version {value:#x} must decode verbatim"
            );
            let reencoded = encode(decoded.max_version, decoded.pinned.expect("pinned seed"));
            assert_eq!(
                decode(&reencoded),
                Some(decoded),
                "accepted mutation must be stable under producer re-encode"
            );
        });
    }
}

/// Pseudo-random byte strings from the fixed-seed xorshift. Every one must
/// end in the typed `None` refusal (fall back to replay), never a panic,
/// and the empty input is the empty prefix case.
#[test]
fn pseudo_random_inputs_refuse() {
    let mut rng = Xorshift::new(0x5EED_2211);
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % (META_TOTAL_LEN * 4)) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let snapshot = input.clone();
        run_case(&case, &input, move || {
            assert_eq!(decode(&snapshot), None, "random input must decode to None");
        });
    }
    run_case("empty", &[], || {
        assert_eq!(decode(&[]), None, "empty input must decode to None");
    });
}

/// Nesting/depth is not expressible in this fixed 26-byte layout: there is
/// no length or count field to inflate. Allocation oracle: `decode` is a
/// fixed-layout parse over a 26-byte buffer and constructs no heap values.
#[test]
fn decode_allocates_nothing() {
    let seed = encode(SEED_MAX_VERSION, true);
    let zero: Vec<u8> = Vec::new();
    let saturated = vec![0xffu8; META_TOTAL_LEN];
    let diag = seed; // diagnostic copy, see `seed_control`
    run_case("decode_allocates_nothing", &diag, move || {
        let (_, used) = armed_bytes(|| {
            assert_eq!(decode(&seed).unwrap().max_version, SEED_MAX_VERSION);
            assert_eq!(decode(&zero), None);
            assert_eq!(decode(&saturated), None);
        });
        assert_eq!(
            used, 0,
            "decode must not allocate (derived: fixed-layout parse)"
        );
    });
}
