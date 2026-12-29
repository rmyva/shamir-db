//! Hostile-input probes of the `MetaEnvelope` header contract itself
//! (ported from the #2132 fuzz lane, task #2214 round 2). The broad
//! per-offset mutation / prefix / legacy-fallback / pseudo-random matrices
//! over `decode_persisted_indexes_with_version` already live in
//! `crate::tests::hostile_input::persistence_hostile_tests`; this file
//! keeps only the cases that file does not cover: the accepting-open
//! variants and the writer-reachable header/field extremes.
//!
//! Seeds are produced ONLY by `MetaEnvelope`'s own writer
//! (`MetaEnvelope::new(..).encode()`) on `persistence::PersistedIndexes`
//! payloads — no hand-typed serialized literals. Every decoder invocation
//! is `catch_unwind`-protected and reports the case / offset / byte / an
//! input prefix (<=128 bytes); per-case wall time is asserted AFTER the
//! case runs (post-run measurement only).
//!
//! Format facts exercised (source: `model/meta/meta_envelope.rs`):
//! * wire layout `[magic="SDP1": 4][version: u16 LE][written_at_nanos: u64
//!   LE][payload: Postcard]` (fixed-width header, varint payload, NO
//!   checksum).
//! * `MetaEnvelope::open` accepts only version 1; `open_accepting` accepts
//!   an explicit set. Trailing bytes are tolerated by the tolerant
//!   (payload-prefix) open; strictness lives only in `open_exact` /
//!   `open_accepting_exact`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use shamir_types::codecs::basic::postcard::to_bytes as postcard_bytes;

use crate::meta_envelope::{MetaEnvelope, MetaError, ENVELOPE_MAGIC, ENVELOPE_VERSION};
use crate::model::meta::persistence::{decode_persisted_indexes_with_version, PersistedIndexes};

/// Envelope overhead: magic(4) + version u16 LE(2) + written_at_nanos u64 LE(8).
const ENVELOPE_HEADER_LEN: usize = 4 + 2 + 8;

/// Hex prefix of the hostile input, capped at 128 bytes.
fn input_prefix(input: &[u8]) -> String {
    let take = input.len().min(128);
    let mut text = String::with_capacity(take * 2 + 3);
    text.push('[');
    for byte in &input[..take] {
        text.push_str(&format!("{byte:02x}"));
    }
    if input.len() > take {
        text.push_str("...");
    }
    text.push(']');
    text
}

/// Run one hostile case: no panic may escape; wall time is asserted after
/// the case completes.
fn run_case(case: &str, input: &[u8], f: impl FnOnce()) {
    let started = Instant::now();
    let outcome = catch_unwind(AssertUnwindSafe(f));
    let elapsed = started.elapsed();
    assert!(
        outcome.is_ok(),
        "decoder panicked: case={case} input_prefix={}",
        input_prefix(input)
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "case {case} took {elapsed:?} — exceeded the 30s hostile-input hang bound"
    );
}

/// Writer-derived seed: the envelope writer itself, over a `PersistedIndexes`
/// payload (empty descriptor set).
fn seed_bytes() -> Vec<u8> {
    let persisted = PersistedIndexes {
        next_id: 7,
        descriptors: Vec::new(),
    };
    MetaEnvelope::new(persisted).encode().unwrap()
}

#[test]
fn writer_seed_round_trips_through_accepting_open() {
    let seed = seed_bytes();
    // Length and payload region come from the shared Postcard encoder applied
    // to the same payload — never from hand arithmetic over the payload shape.
    let expected_payload = postcard_bytes(&PersistedIndexes {
        next_id: 7,
        descriptors: Vec::new(),
    })
    .expect("payload encode")
    .to_vec();
    assert_eq!(
        seed.len(),
        ENVELOPE_HEADER_LEN + expected_payload.len(),
        "seed layout changed: actual {} byte(s), expected {} header + {} payload; actual={}",
        seed.len(),
        ENVELOPE_HEADER_LEN,
        expected_payload.len(),
        input_prefix(&seed)
    );
    assert_eq!(
        seed[ENVELOPE_HEADER_LEN..].to_vec(),
        expected_payload,
        "payload region is not the shared encoder's bytes: actual={} expected={}",
        input_prefix(&seed[ENVELOPE_HEADER_LEN..]),
        input_prefix(&expected_payload)
    );
    run_case("writer_seed", &seed, || {
        let (version, persisted) = decode_persisted_indexes_with_version(&seed).unwrap();
        assert_eq!(version, ENVELOPE_VERSION);
        assert_eq!(persisted.next_id, 7);
        assert!(persisted.descriptors.is_empty());

        let reopened: PersistedIndexes = MetaEnvelope::open(&seed).unwrap();
        assert_eq!(reopened.next_id, 7);
        // The loader path accepts envelope versions [1, 2]; a v1 seed must
        // decode through the accepting open as well.
        let (accepted, accepted_payload) =
            MetaEnvelope::<PersistedIndexes>::open_accepting(&seed, &[1, 2]).unwrap();
        assert_eq!(accepted, ENVELOPE_VERSION);
        assert_eq!(accepted_payload.next_id, 7);
    });
}

/// Envelope-version extremes: the writer allows any u16; the tolerant open
/// must reject every version except 1 with `UnsupportedVersion`, and
/// `open_accepting([1])` must refuse them too.
#[test]
fn envelope_version_extremes_are_rejected() {
    for version in [0u16, 2, 3, 0x00ff, 0xff00, u16::MAX] {
        let persisted = PersistedIndexes {
            next_id: 1,
            descriptors: Vec::new(),
        };
        let bytes = MetaEnvelope::new_with_version(version, persisted)
            .encode()
            .unwrap();
        run_case("envelope_version", &bytes, || {
            match MetaEnvelope::<PersistedIndexes>::open(&bytes) {
                Err(MetaError::UnsupportedVersion(got)) => assert_eq!(got, version),
                other => {
                    panic!("version {version} gave {other:?}, expected UnsupportedVersion")
                }
            }
            let strict = MetaEnvelope::<PersistedIndexes>::open_accepting(&bytes, &[1]);
            assert!(
                strict.is_err(),
                "open_accepting([1]) accepted version {version}"
            );
        });
    }
}

/// Extreme field values the format actually exposes: `written_at_nanos`
/// carries no range cap and `next_id` no count cap — both must round-trip
/// verbatim through the writer and the decoders without a panic.
#[test]
fn extreme_envelope_fields_round_trip() {
    for nanos in [0u64, u64::MAX, u64::MAX - 1] {
        let persisted = PersistedIndexes {
            next_id: 1,
            descriptors: Vec::new(),
        };
        let envelope = MetaEnvelope {
            magic: ENVELOPE_MAGIC,
            version: ENVELOPE_VERSION,
            written_at_nanos: nanos,
            payload: persisted,
        };
        let bytes = envelope.encode().unwrap();
        run_case("nanos", &bytes, || {
            let reopened: PersistedIndexes = MetaEnvelope::open(&bytes).unwrap();
            assert_eq!(reopened.next_id, 1);
        });
    }
    let persisted = PersistedIndexes {
        next_id: u32::MAX,
        descriptors: Vec::new(),
    };
    let bytes = MetaEnvelope::new(persisted).encode().unwrap();
    run_case("count_extreme", &bytes, || {
        let (version, reopened) = decode_persisted_indexes_with_version(&bytes).unwrap();
        assert_eq!(version, ENVELOPE_VERSION);
        assert_eq!(reopened.next_id, u32::MAX);
    });
}
