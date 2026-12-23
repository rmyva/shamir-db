//! Hostile inputs for the stamp byte decoder (`codec::decode`).
//!
//! Seeds come only from `codec::encode` / the fixture model. Case counts:
//! accepted control 2 assertions; prefixes ~118 + ~1100 (both seeds);
//! single-byte replacements
//! 4 values at every offset of two seeds (~1900); inflated lengths 3; newer
//! layout 1; trailing bytes 8; nesting 2; pseudo-random 200.

use sha2::{Digest, Sha256};

use crate::format_stamp::codec::{
    decode, encode, HEADER_LEN, MAGIC, MAX_BODY_LEN, STAMP_LAYOUT_VERSION, TRAILER_LEN,
};
use crate::format_stamp::model::{CorruptKind, FormatStamp, StampError};
use crate::format_stamp::tests::codec::hostile_input::{frame_util, rng, rng::XorShift64, watch};
use crate::format_stamp::tests::support::stamp_fixture::{
    stamp_with_epoch, valid_frame, FIXTURE_UNIX_MS,
};

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const RANDOM_INPUTS: usize = 200;

/// What a single-byte replacement must produce, computed by parsing the real
/// header of the seed (never by hand-pinned offsets beyond the constants of
/// codec/header.rs:13-18).
enum Want {
    Corrupt(CorruptKind),
    NewerLayout { layout: u16, epoch: u64 },
}

fn replaced_want(seed: &[u8], offset: usize, byte: u8) -> Want {
    if offset < frame_util::LAYOUT_RANGE.start {
        return Want::Corrupt(CorruptKind::BadMagic);
    }
    let epoch: [u8; 8] = seed[frame_util::EPOCH_RANGE.clone()] // within HEADER_LEN
        .try_into()
        .expect("epoch field is 8 bytes");
    let epoch = u64::from_le_bytes(epoch);
    if frame_util::LAYOUT_RANGE.contains(&offset) {
        let mut bytes = [0u8; 2];
        bytes.copy_from_slice(&seed[frame_util::LAYOUT_RANGE.clone()]);
        bytes[offset - frame_util::LAYOUT_RANGE.start] = byte;
        let layout = u16::from_le_bytes(bytes);
        if layout > STAMP_LAYOUT_VERSION {
            return Want::NewerLayout { layout, epoch };
        }
        return Want::Corrupt(CorruptKind::BadChecksum);
    }
    if frame_util::BODY_LEN_RANGE.contains(&offset) {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(&seed[frame_util::BODY_LEN_RANGE.clone()]);
        bytes[offset - frame_util::BODY_LEN_RANGE.start] = byte;
        let declared = usize::try_from(u64::from(u32::from_le_bytes(bytes)))
            .expect("declared length fits usize");
        if seed.len() < HEADER_LEN + declared + TRAILER_LEN {
            return Want::Corrupt(CorruptKind::Truncated);
        }
    }
    Want::Corrupt(CorruptKind::BadChecksum)
}

fn expect_want(frame: &[u8], want: &Want, label: &str) {
    match want {
        Want::Corrupt(kind) => frame_util::expect_corrupt(frame, *kind, label),
        Want::NewerLayout { layout, epoch } => match decode(frame, frame_util::fixture_dir()) {
            Err(StampError::NewerLayout {
                layout: got_layout,
                epoch: got_epoch,
                ..
            }) => assert_eq!(
                (got_layout, got_epoch),
                (*layout, *epoch),
                "case {label}: NewerLayout field mismatch; input {}",
                frame_util::hex_brief(frame)
            ),
            other => panic!(
                "case {label}: want NewerLayout, got {other:?}; input {}",
                frame_util::hex_brief(frame)
            ),
        },
    }
}

/// Second seed: a frame produced by the real encoder for a stamp whose
/// version string is unusually long, so the frame body is far larger than
/// one stride and the replacement walk covers header, body interior and
/// trailer. No synthetic padding: the seed is `codec::encode` output.
fn padded_valid_frame() -> Vec<u8> {
    const LONG_VERSION_LEN: usize = 600; // keeps the body well above 512 bytes
    let stamp = FormatStamp::with_epoch(7, "V".repeat(LONG_VERSION_LEN), FIXTURE_UNIX_MS);
    encode(&stamp).expect("encode long-version seed")
}

#[test]
fn hostile_stamp_accepted_seed_control_round_trips() {
    let stamp = stamp_with_epoch(7);
    let frame = encode(&stamp).expect("encode seed");
    let label = "accepted control";
    let case_frame = frame.clone();
    watch::run_case(label, &frame, move || {
        let decoded = decode(&case_frame, frame_util::fixture_dir()).expect("decode seed");
        assert_eq!(
            decoded, stamp,
            "decoded value must equal the seed model exactly"
        );
        assert_eq!(
            encode(&decoded).expect("re-encode seed"),
            case_frame,
            "encoder must be canonical on its own output"
        );
    });
}

/// Every proper prefix of EVERY accepted seed: short header, truncated
/// declared body, and digest-bearing-but-unsealed prefixes for both
/// `valid_frame(7)` and `padded_valid_frame()`. Declared lengths are parsed
/// from the real header, never hand-pinned.
#[test]
fn hostile_stamp_proper_prefixes_are_typed_refusals() {
    let seeds = [valid_frame(7), padded_valid_frame()];
    for (seed_index, seed) in seeds.iter().enumerate() {
        let declared = usize::try_from(u64::from(frame_util::declared_body_len(seed)))
            .expect("declared body length fits usize");
        let full_len = HEADER_LEN + declared + TRAILER_LEN;
        for len in 0..seed.len() {
            let prefix = seed[..len].to_vec();
            let want = if len < HEADER_LEN {
                CorruptKind::ShortFile
            } else if len < full_len {
                CorruptKind::Truncated
            } else {
                CorruptKind::BadChecksum
            };
            let label = format!("seed{seed_index} prefix len {len}");
            let case_label = label.clone();
            let case_prefix = prefix.clone();
            watch::run_case(&label, &prefix, move || {
                frame_util::expect_corrupt(&case_prefix, want, &case_label);
            });
        }
    }
}

#[test]
fn hostile_stamp_single_byte_replacements_are_typed_refusals() {
    let seeds = [valid_frame(7), padded_valid_frame()];
    for (seed_index, seed) in seeds.iter().enumerate() {
        let step = if seed.len() > 512 { 513 } else { 1 }; // documented sampling stride
        for offset in (0..seed.len()).step_by(step) {
            for byte in REPLACEMENTS {
                if seed[offset] == byte {
                    continue; // a flip that does not change the byte is skipped
                }
                let mut mutated = seed.clone();
                mutated[offset] = byte;
                let want = replaced_want(seed, offset, byte);
                let label = format!("seed{seed_index} offset {offset} byte {byte:#04x}");
                let case_label = label.clone();
                let case_mutated = mutated.clone();
                watch::run_case(&label, &mutated, move || {
                    expect_want(&case_mutated, &want, &case_label);
                });
            }
        }
    }
}

#[test]
fn hostile_stamp_inflated_declared_lengths_are_typed_refusals() {
    let frame = valid_frame(7);
    let declared = frame_util::declared_body_len(&frame);
    let inflated = [
        u32::MAX,
        frame_util::u32_len(frame.len()), // one above what the buffer holds for the body
        declared + 1,
    ];
    for want_declared in inflated {
        let mut mutated = frame.clone();
        mutated[frame_util::BODY_LEN_RANGE.clone()].copy_from_slice(&want_declared.to_le_bytes());
        let label = format!("inflated declared body_len {want_declared}");
        let case_label = label.clone();
        let case_mutated = mutated.clone();
        watch::run_case(&label, &mutated, move || {
            frame_util::expect_corrupt(&case_mutated, CorruptKind::Truncated, &case_label);
        });
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose):
/// `codec::decode` never enforces `MAX_BODY_LEN`. codec/decode.rs:31-34
/// slices and parses the body; codec/header.rs:23-36 checks only that the
/// file is long enough; codec/encode.rs:18 caps only its own output. A frame
/// declaring (and carrying) a body above MAX_BODY_LEN is accepted, so the
/// documented body cap protects nothing on read. This test fails in CI until
/// the decoder enforces the cap BEFORE allocating the body: the body carries
/// a large unique string value whose parse would need at least MAX_BODY_LEN
/// bytes, and the allocation probe (tests only, see hostile_input::watch)
/// must stay under a conservative budget well below MAX_BODY_LEN.
const DECODE_ALLOC_BUDGET: usize = MAX_BODY_LEN / 4;

#[test]
fn hostile_stamp_body_cap_is_enforced_before_use() {
    let body = frame_util::oversized_valid_stamp_body(1);
    assert!(
        body.len() > MAX_BODY_LEN,
        "oracle body must exceed MAX_BODY_LEN"
    );
    let frame = frame_util::frame_with(
        &body,
        STAMP_LAYOUT_VERSION,
        1,
        frame_util::u32_len(body.len()),
    );
    let label = "declared body_len above MAX_BODY_LEN";
    let case_frame = frame.clone();
    watch::run_case(label, &frame, move || {
        let guard = watch::alloc_arm(); // counting starts after all setup
        let outcome = decode(&case_frame, frame_util::fixture_dir());
        let used = usize::try_from(watch::alloc_bytes_armed()).expect("armed bytes fit usize");
        drop(guard); // stop counting before asserting
        match outcome {
            Err(StampError::Corrupt {
                kind: CorruptKind::BadBody,
                ..
            }) => {}
            other => panic!(
                "case {label}: want Corrupt(BadBody), got {other:?}; input {}",
                frame_util::hex_brief(&case_frame)
            ),
        }
        assert!(
            used < DECODE_ALLOC_BUDGET,
            "case {label}: decode allocated {used} bytes around a body above the cap; \
             a cap enforced before allocation must stay under {DECODE_ALLOC_BUDGET}"
        );
    });
}

#[test]
fn hostile_stamp_newer_layout_reports_header_epoch() {
    let frame = valid_frame(9);
    let epoch: [u8; 8] = frame[frame_util::EPOCH_RANGE.clone()] // within HEADER_LEN
        .try_into()
        .expect("epoch field is 8 bytes");
    let epoch = u64::from_le_bytes(epoch);
    let mut upgraded = frame.clone();
    upgraded[frame_util::LAYOUT_RANGE.clone()]
        .copy_from_slice(&(STAMP_LAYOUT_VERSION + 1).to_le_bytes());
    let upgraded = frame_util::reseal(upgraded);
    let label = "layout above supported";
    let case_frame = upgraded.clone();
    watch::run_case(label, &upgraded, move || {
        match decode(&case_frame, frame_util::fixture_dir()) {
            Err(StampError::NewerLayout {
                layout: got_layout,
                epoch: got_epoch,
                ..
            }) => assert_eq!(
                (got_layout, got_epoch),
                (STAMP_LAYOUT_VERSION + 1, epoch),
                "case {label}: wrong NewerLayout fields; input {}",
                frame_util::hex_brief(&case_frame)
            ),
            other => panic!(
                "case {label}: want NewerLayout, got {other:?}; input {}",
                frame_util::hex_brief(&case_frame)
            ),
        }
    });
}

#[test]
fn hostile_stamp_trailing_bytes_are_refused() {
    for extra in 1..=8usize {
        let mut frame = valid_frame(7);
        let junk = XorShift64::new(rng::STAMP_SEED + extra as u64).take(extra);
        frame.extend_from_slice(&junk);
        let label = format!("trailing bytes {extra}");
        let case_label = label.clone();
        let case_frame = frame.clone();
        watch::run_case(&label, &frame, move || {
            frame_util::expect_corrupt(&case_frame, CorruptKind::BadChecksum, &case_label);
        });
    }
}

/// Nesting built by repetition, not by hand-typed bytes. serde_json's own
/// recursion limit (128) is the decoder's only depth bound.
#[test]
fn hostile_stamp_body_nesting_is_bounded_by_the_decoder() {
    for (depth, accepted) in [(90usize, true), (500usize, false)] {
        let base = String::from_utf8(frame_util::stamp_body(1)).expect("fixture body is utf8");
        let mut json = base[..base.len() - 1].to_string();
        json.push_str(",\"future_key\":");
        json.push_str(&"[".repeat(depth));
        json.push_str(&"]".repeat(depth));
        json.push('}');
        let body = json.into_bytes();
        let frame = frame_util::frame_with(
            &body,
            STAMP_LAYOUT_VERSION,
            1,
            frame_util::u32_len(body.len()),
        );
        let stamp = stamp_with_epoch(1);
        // The decoder preserves unknown body keys via `extra`, so the
        // accepted case must expect `future_key` to survive the round trip
        // instead of comparing against the bare fixture model.
        let label = format!("body nesting depth {depth}");
        let case_label = label.clone();
        let case_frame = frame.clone();
        watch::run_case(&label, &frame, move || {
            if accepted {
                let decoded =
                    decode(&case_frame, frame_util::fixture_dir()).expect("decode within depth");
                assert_eq!(
                    decoded.format_epoch(),
                    stamp.format_epoch(),
                    "case {case_label}: epoch must survive"
                );
                let value = decoded
                    .extra()
                    .get("future_key")
                    .unwrap_or_else(|| panic!("case {case_label}: future_key must be preserved"));
                assert_eq!(
                    nesting_depth(value),
                    depth,
                    "case {case_label}: preserved nesting depth must match"
                );
            } else {
                frame_util::expect_corrupt(&case_frame, CorruptKind::BadBody, &case_label);
            }
        });
    }
}

/// Counts array nesting levels of a parsed JSON value.
fn nesting_depth(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Array(items) => 1 + items.iter().map(nesting_depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Typed oracle for a fixed-PRNG random input, computed from the real bytes
/// (never a wildcard): the kind follows the documented decode order —
/// `ShortFile` below a full header, `BadMagic` on a magic mismatch,
/// `Truncated` when the declared body does not fit (checked before the
/// layout test, mirroring `read_header`), `NewerLayout` for an unsupported
/// layout, then the recomputed digest decides between
/// `BadChecksum` and (digest collision) `BadBody`.
fn random_want(input: &[u8]) -> Want {
    if input.len() < HEADER_LEN {
        return Want::Corrupt(CorruptKind::ShortFile);
    }
    if input[..MAGIC.len()] != MAGIC {
        return Want::Corrupt(CorruptKind::BadMagic);
    }
    // read_header (checked by decode before the layout test) first verifies
    // that the declared body fits the buffer; mirror that order.
    let field: [u8; 4] = input[frame_util::BODY_LEN_RANGE.clone()]
        .try_into()
        .expect("body_len field is 4 bytes");
    let declared = usize::try_from(u64::from(u32::from_le_bytes(field)))
        .expect("declared body length fits usize");
    if input.len() < HEADER_LEN + declared + TRAILER_LEN {
        return Want::Corrupt(CorruptKind::Truncated);
    }
    let layout = u16::from_le_bytes(
        input[frame_util::LAYOUT_RANGE.clone()] // 2 bytes by construction
            .try_into()
            .expect("layout field is 2 bytes"),
    );
    if layout > STAMP_LAYOUT_VERSION {
        let epoch: [u8; 8] = input[frame_util::EPOCH_RANGE.clone()] // within HEADER_LEN
            .try_into()
            .expect("epoch field is 8 bytes");
        return Want::NewerLayout {
            layout,
            epoch: u64::from_le_bytes(epoch),
        };
    }
    let body_end = input.len() - TRAILER_LEN;
    let digest = Sha256::digest(&input[..body_end]);
    if input[body_end..] == digest[..] {
        Want::Corrupt(CorruptKind::BadBody) // random JSON never parses as a stamp
    } else {
        Want::Corrupt(CorruptKind::BadChecksum)
    }
}

#[test]
fn hostile_stamp_random_inputs_never_decode() {
    let mut random = XorShift64::new(rng::STAMP_SEED);
    for index in 0..RANDOM_INPUTS {
        let len = 1 + (random.next_u64() as usize) % 600;
        let input = random.take(len);
        let want = random_want(&input);
        let label = format!("random input {index}");
        let case_label = label.clone();
        let case_input = input.clone();
        watch::run_case(&label, &input, move || {
            expect_want(&case_input, &want, &case_label);
        });
    }
}
