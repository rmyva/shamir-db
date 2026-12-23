//! Hostile decode tests for the cold-journal event decoder `decode_event`
//! (inventory row I:222, task #2191 lane 5).
//!
//! Consumer: `crates/storage/shamir-tx/src/changefeed/cold/journal.rs:35`
//! `decode_event` (private; this module is its child, visibility is NOT
//! widened). Producer: the same file's `encode_event` (`journal.rs:27`,
//! `rmp_serde::to_vec`) — the real journal-writer encoder; every seed byte
//! comes from it. Oracle: every mutation ends in the typed
//! `DbError::Storage` refusal or decodes to a value that is stable under
//! re-encode; a damaged journal event must not be handed to replay.

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_types::access::Actor;

use super::alloc::armed_bytes;
// `decode_event` is private to the parent production module; this module
// is its grandchild, so the parent is `super::super` (no widening).
use super::super::{decode_event, encode_event};
use super::prng::{hex_head, Xorshift};
use super::watchdog::run_case;
use crate::changefeed::{ChangeOp, ChangelogEvent, RecordChange};

/// Allocation bound, derived from the code: `rmp_serde::from_slice`
/// reserves at most `MAX_PREALLOC_BYTES` = 1 MiB via serde's
/// `size_hint::cautious` for the hinted `Vec<RecordChange>` before
/// reading, plus the owned `String`/`Bytes` payloads of the seed itself.
const DECODE_ALLOC_BOUND: u64 = (1 << 20) + 4096;

fn fail(case: &str, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{case}': {why}; len={}; hex(head)={}",
        input.len(),
        hex_head(input)
    )
}

fn seed_event() -> ChangelogEvent {
    ChangelogEvent {
        repo: "main".into(),
        commit_version: 7,
        tx_id: 7,
        actor: Actor::System,
        timestamp_ns: 42,
        changes: vec![RecordChange {
            table: "t".into(),
            key: Bytes::from(vec![1u8; 16]),
            op: ChangeOp::Put,
            value: Some(Bytes::from(vec![7u8; 3])),
        }],
        table_incarnations: Vec::new(),
    }
}

fn seed_bytes() -> Vec<u8> {
    encode_event(&seed_event())
        .map(|bytes| bytes.to_vec())
        .unwrap_or_else(|error| panic!("seed encode failed: {error}"))
}

/// Control: decode(encode(x)) == x as DECODED VALUES, and the encoder is
/// canonical for this value (re-encode is byte-equal).
#[test]
fn seed_control_roundtrip() {
    let seed = seed_bytes();
    let diag = seed.clone(); // diagnostic clone: run_case borrows, closure moves
    run_case("seed_control", &diag, move || {
        let decoded = decode_event(Bytes::from(seed.clone()))
            .unwrap_or_else(|error| panic!("accepted seed must decode: {error}"));
        assert_eq!(decoded, seed_event(), "decoded value must equal the seed");
        let reencoded = encode_event(&decoded)
            .map(|bytes| bytes.to_vec())
            .unwrap_or_else(|error| panic!("re-encode failed: {error}"));
        assert_eq!(reencoded, seed, "encoder must be canonical for the seed");
    });
}

/// Empty input and every proper prefix: typed `DbError::Storage` refusal.
#[test]
fn empty_and_prefixes_refuse() {
    let seed = seed_bytes();
    for cut in 0..seed.len() {
        let input = seed[..cut].to_vec();
        let case = "prefix".to_owned();
        let snapshot = input.clone();
        run_case(&case, &input, move || {
            match decode_event(Bytes::from(snapshot.clone())) {
                Err(DbError::Storage(_)) => {}
                Err(other) => fail("prefix", &snapshot, &format!("wrong error {other}")),
                Ok(event) => fail(
                    "prefix",
                    &snapshot,
                    &format!("prefix of len {} accepted as {event:?}", snapshot.len()),
                ),
            }
        });
    }
    run_case("empty", &[], || {
        match decode_event(Bytes::from(Vec::new())) {
            Err(DbError::Storage(_)) => {}
            other => panic!(
                "case 'empty': empty input must be refused, got {other:?}; hex(head)={}",
                hex_head(&[])
            ),
        }
    });
}

/// Single-byte replacements by 00/ff/7f/80 at every offset. The seed is
/// well under 512 bytes, so the stride is 1 and every offset is covered.
/// Oracle: typed refusal OR a decoded value that DIFFERS from the seed
/// (a decode equal to the seed after a real byte change means an ignored
/// byte and is a finding). Trailing-byte leniency of `rmp_serde`
/// `from_slice` is asserted by its own RED test below.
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
            run_case(&case, &input, move || {
                match decode_event(Bytes::from(snapshot.clone())) {
                    Err(DbError::Storage(_)) => {}
                    Err(other) => fail(
                        "single_byte_replacement",
                        &snapshot,
                        &format!("wrong error variant {other}"),
                    ),
                    Ok(decoded) => {
                        assert_ne!(
                            decoded,
                            seed_event(),
                            "replaced byte at {offset} decoded to the seed value: the byte was ignored"
                        );
                        // Stability: re-encode -> decode gives same value.
                        let reencoded = encode_event(&decoded)
                            .map(|bytes| bytes.to_vec())
                            .unwrap_or_else(|error| panic!("re-encode failed: {error}"));
                        let again = decode_event(Bytes::from(reencoded))
                            .unwrap_or_else(|error| panic!("re-decode failed: {error}"));
                        assert_eq!(again, decoded, "unstable decode under re-encode");
                    }
                }
            });
        }
    }
}

/// Header-parsed inflation derived from the PRODUCER bytes: `rmp_serde
/// ::to_vec` on the plain `ChangelogEvent` struct (no container attribute,
/// feed/events.rs:44-59) encodes it as a SEQUENCE, not a map — the outer
/// marker is a fixarray whose low nibble is the declared element count,
/// and this is asserted from the captured seed rather than assumed. The
/// declared count is rewritten to the maximum the marker encoding allows
/// plus headers beyond what the buffer holds. The outer target is a
/// struct (serde seq), so an inflated declared length must end in the
/// typed refusal — never an allocation proportional to the claim before
/// the buffer end is checked (bound asserted in `allocation_bound`).
#[test]
fn inflated_declared_seq_length_refuses() {
    let seed = seed_bytes();
    // Parse the real outer marker from the producer bytes: rmp_serde::to_vec
    // on a struct emits a seq header first; the low nibble of a fixarray
    // marker is the count (6 fields -> 0x96).
    let marker = seed[0];
    assert!(
        (marker & 0xf0) == 0x90,
        "seed must start with a fixarray marker, got {marker:#04x}"
    );
    let declared = (marker & 0x0f) as usize;
    // Fixarray maximum: 15 elements declared, above the producer count.
    // (0x90 | 0x10.. would be a fixMAP marker — not a valid seq-count
    // mutation.)
    assert!(declared < 15, "fixture requires a fixarray count below 15");
    let mut input = seed.clone();
    input[0] = 0x9f;
    let snapshot = input.clone();
    run_case(
        "inflated_fixarray_max",
        &input,
        move || match decode_event(Bytes::from(snapshot.clone())) {
            Err(DbError::Storage(_)) => {}
            Err(other) => fail(
                "inflated_fixarray_max",
                &snapshot,
                &format!("wrong error variant {other}"),
            ),
            Ok(decoded) => fail(
                "inflated_fixarray_max",
                &snapshot,
                &format!("inflated seq length accepted as {decoded:?}"),
            ),
        },
    );
    // array16 with u16::MAX elements (full three-byte header rewrite).
    let mut input = Vec::with_capacity(seed.len() + 2);
    input.push(0xdc);
    input.extend_from_slice(&u16::MAX.to_be_bytes());
    input.extend_from_slice(&seed[1..]);
    let snapshot = input.clone();
    run_case("array16_u16_max", &input, move || {
        match decode_event(Bytes::from(snapshot.clone())) {
            Err(DbError::Storage(_)) => {}
            Err(other) => fail(
                "array16_u16_max",
                &snapshot,
                &format!("wrong error variant {other}"),
            ),
            Ok(decoded) => fail(
                "array16_u16_max",
                &snapshot,
                &format!("accepted {decoded:?}"),
            ),
        }
    });
    // array32 with u32::MAX elements (full five-byte header rewrite).
    let mut input = Vec::with_capacity(seed.len() + 4);
    input.push(0xdd);
    input.extend_from_slice(&u32::MAX.to_be_bytes());
    input.extend_from_slice(&seed[1..]);
    let snapshot = input.clone();
    run_case("array32_u32_max", &input, move || {
        match decode_event(Bytes::from(snapshot.clone())) {
            Err(DbError::Storage(_)) => {}
            Err(other) => fail(
                "array32_u32_max",
                &snapshot,
                &format!("wrong error variant {other}"),
            ),
            Ok(decoded) => fail(
                "array32_u32_max",
                &snapshot,
                &format!("accepted {decoded:?}"),
            ),
        }
    });
}

/// Nesting depth 10,000 built by real repetition (one array-open marker
/// byte repeated N times and one leaf) replacing the first element slot.
/// The layout is DERIVED from the producer bytes: the outer marker is the
/// producer's own fixarray (asserted), and the first element target is
/// `repo: String`, so a 10k-deep array in that slot is a type mismatch —
/// serde refuses at the type check instead of recursing; the typed
/// refusal is asserted.
#[test]
fn nesting_depth_10k_refuses() {
    let seed = seed_bytes();
    let marker = seed[0];
    assert!(
        (marker & 0xf0) == 0x90,
        "seed must start with a fixarray marker, got {marker:#04x}"
    );
    let mut input = Vec::with_capacity(10_000 + seed.len());
    input.push(marker); // keep the producer's outer fixarray marker
                        // array of 1: real nesting, depth = 10_000
    input.extend(std::iter::repeat_n(0x91_u8, 10_000));
    input.push(0x01); // leaf
    let snapshot = input.clone();
    run_case("nest_10k", &input, move || {
        match decode_event(Bytes::from(snapshot.clone())) {
            Err(DbError::Storage(_)) => {}
            Err(other) => fail(
                "nest_10k",
                &snapshot,
                &format!("wrong error variant {other}"),
            ),
            Ok(decoded) => fail("nest_10k", &snapshot, &format!("accepted {decoded:?}")),
        }
    });
}

/// 64 pseudo-random byte strings from the fixed-seed xorshift: typed
/// refusal or differing stable value, never a panic.
#[test]
fn pseudo_random_inputs() {
    let mut rng = Xorshift::new(0x5EED_0222);
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let snapshot = input.clone();
        run_case(&case, &input, move || {
            match decode_event(Bytes::from(snapshot.clone())) {
                Err(DbError::Storage(_)) => {}
                Err(other) => fail(
                    "pseudo_random",
                    &snapshot,
                    &format!("wrong error variant {other}"),
                ),
                Ok(decoded) => {
                    assert_ne!(decoded, seed_event(), "random input decoded to the seed");
                }
            }
        });
    }
}

/// Allocation bound: derive from the code — serde's `size_hint::cautious`
/// caps the initial collection reservation at MAX_PREALLOC_BYTES (1 MiB);
/// the seed's owned payloads stay under 4 KiB. Assert the armed sum over a
/// refusal case stays under that derived bound.
#[test]
fn allocation_bound() {
    let seed = seed_bytes();
    let mut hostile = seed.clone();
    hostile[0] = 0xdd; // array32 header on a truncated body: refusal path
    let diag = hostile.clone(); // diagnostic clone: run_case borrows, closure moves
    run_case("allocation_bound", &diag, move || {
        let (_, used) = armed_bytes(|| match decode_event(Bytes::from(hostile.clone())) {
            Err(DbError::Storage(_)) => {}
            Err(other) => fail(
                "alloc_refusal_stage",
                &hostile,
                &format!("wrong variant {other}"),
            ),
            Ok(_) => fail("alloc_refusal_stage", &hostile, "corrupt event accepted"),
        });
        assert!(
            used <= DECODE_ALLOC_BOUND,
            "refusal allocated {used} bytes, derived bound is {DECODE_ALLOC_BOUND}"
        );
    });
}

/// The canonical journal event bytes plus one trailing nil byte must end
/// in the typed `DbError::Storage` refusal: stored journal event bytes
/// are canonical (enforced by `put_event_if_missing`,
/// journal.rs:56-80), so a trailing-byte mutation is never a valid
/// encoding of the same event.
#[test]
fn trailing_byte_must_refuse() {
    let seed = seed_bytes();
    let mut input = seed.clone();
    input.push(0xc0); // one trailing nil byte
    let snapshot = input.clone();
    run_case("trailing", &input, move || {
        match decode_event(Bytes::from(snapshot.clone())) {
            Err(DbError::Storage(_)) => {}
            Err(other) => fail(
                "trailing",
                &snapshot,
                &format!("wrong error variant {other} (expected DbError::Storage)"),
            ),
            Ok(decoded) => fail(
                "trailing",
                &snapshot,
                &format!(
                    "trailing byte accepted, decoded {decoded:?} \
                     (two byte strings accepted for one journal event)"
                ),
            ),
        }
    });
}
