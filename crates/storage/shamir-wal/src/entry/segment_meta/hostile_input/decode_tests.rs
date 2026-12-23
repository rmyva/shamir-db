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
        let decoded = decode(&bytes);
        assert_eq!(
            decoded,
            Some((SEED_MAX_VERSION, Some(true))),
            "accepted-seed control must decode to the seed value"
        );
        // Canonical encoder: re-encode of the decoded value is byte-equal.
        assert_eq!(encode(SEED_MAX_VERSION, true).as_slice(), &bytes[..]);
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
        let crc = u32::from_le_bytes(bytes[14..18].try_into().expect("crc slice"));
        let recomputed = crc32fast::hash(&bytes[0..META_BODY_LEN]);
        assert_ne!(crc, recomputed, "fixture must really change the body");
        bytes[14..18].copy_from_slice(&recomputed.to_le_bytes());
        let decoded = decode(&bytes).expect("crc-consistent mutation must decode");
        assert_ne!(
            decoded.0, SEED_MAX_VERSION,
            "changed body byte must change the decoded value (byte must not be ignored)"
        );
        let reencoded = encode(decoded.0, decoded.1.expect("pinned seed"));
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

/// Single-byte replacements by 00/ff/7f/80 at every offset. Seed is 18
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

/// Header-parsed inflation. Field offsets are DERIVED from the encoder
/// contract first (control below), not pinned by arithmetic. Error-stage
/// accuracy: `decode` checks magic+version (segment_meta.rs:151-153) and
/// the pin byte (segment_meta.rs:154-158) BEFORE the CRC
/// (segment_meta.rs:159-162), so version/pin rewrites refuse at the
/// logical field check regardless of the checksum; the max_version
/// rewrites recomputed the checksum so they reach the value decode.
#[test]
fn inflated_field_values_refuse() {
    let seed = encode(SEED_MAX_VERSION, true);
    // Located-field control from the producer: encode(u64::MAX, true) vs
    // encode(0, false) differ exactly in max_version [5..13] and pin [13];
    // magic [0..4] is identical; index 4 is the only remaining body byte,
    // so it is the version field.
    let max = encode(u64::MAX, true);
    let min = encode(0, false);
    assert_eq!(&max[0..4], &min[0..4], "magic bytes must be encoder-fixed");
    assert_ne!(&max[5..13], &min[5..13], "max_version bytes must differ");
    assert_ne!(max[13], min[13], "pin byte must differ");
    // Producer contract for the seed itself: located fields hold the
    // requested values and the stored CRC covers the body.
    assert_eq!(
        &seed[5..13],
        &SEED_MAX_VERSION.to_le_bytes(),
        "located [5..13] must hold the encoded max_version"
    );
    assert_eq!(seed[13], u8::from(true), "located [13] must hold the pin");
    assert_eq!(
        u32::from_le_bytes(seed[14..18].try_into().expect("crc slice")),
        crc32fast::hash(&seed[0..META_BODY_LEN]),
        "located [14..18] must hold the body CRC"
    );
    for &version in &[0u8, 2, 4, 0x7f, 0x80, 0xff] {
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
        input[13] = pin;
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
        let crc = crc32fast::hash(&input[0..META_BODY_LEN]);
        input[14..18].copy_from_slice(&crc.to_le_bytes());
        let case = format!("max_version={value:#x}");
        let snapshot = input;
        run_case(&case, &input, move || {
            let decoded = decode(&snapshot);
            assert_eq!(
                decoded,
                Some((value, Some(true))),
                "crc-consistent max_version {value:#x} must decode verbatim"
            );
            let (decoded_version, decoded_pin) = decoded.expect("checked above");
            let reencoded = encode(decoded_version, decoded_pin.expect("pinned seed"));
            assert_eq!(
                decode(&reencoded),
                Some((decoded_version, decoded_pin)),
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

/// Nesting/depth is not expressible in this fixed 18-byte layout: there is
/// no length or count field to inflate beyond the ones covered in
/// `inflated_field_values_refuse` (the layout has no nested structure).
///
/// Allocation oracle: `decode` is a fixed-layout parse over an 18-byte
/// buffer; there is no heap path (try_into on stack arrays, crc32fast over
/// fixed slices), so the armed requested-byte total must be ZERO. This is
/// derived from the code, not guessed: no Vec/String is constructed inside
/// `decode` (segment_meta.rs:142-167).
#[test]
fn decode_allocates_nothing() {
    let seed = encode(SEED_MAX_VERSION, true);
    let zero: Vec<u8> = Vec::new();
    let saturated = vec![0xffu8; META_TOTAL_LEN];
    let diag = seed; // diagnostic copy, see `seed_control`
    run_case("decode_allocates_nothing", &diag, move || {
        let (_, used) = armed_bytes(|| {
            assert_eq!(decode(&seed), Some((SEED_MAX_VERSION, Some(true))));
            assert_eq!(decode(&zero), None);
            assert_eq!(decode(&saturated), None);
        });
        assert_eq!(
            used, 0,
            "decode must not allocate (derived: fixed-layout parse)"
        );
    });
}
