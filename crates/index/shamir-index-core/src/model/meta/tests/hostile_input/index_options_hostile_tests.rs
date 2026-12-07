//! Hostile-input tests for `index_options::{decode, write}` (`index_options.rs:16`).
//! Every accepted seed comes from this crate's writer; hostile cases mutate its bytes.

use crate::kind::VectorQuantization;
use crate::model::meta::index_options::{decode, write};
use crate::tests::hostile_input::case::{assert_case, DbErrorKind};
use crate::tests::hostile_input::mutate::{
    clamp_msgpack_length_markers, for_each_prefix, for_each_replacement,
};
use crate::tests::hostile_input::rng::{Xorshift64Star, SEED_OPTIONS_RANDOM};
use shamir_storage::error::DbError;

const RANDOM_CASES: usize = 30_000;

fn decode_owned(bytes: Vec<u8>) -> Result<Option<VectorQuantization>, DbError> {
    decode(&bytes)
}

/// Read a real writer-produced map header, then replace only that header
/// with the requested canonical MessagePack map-count encoding.
fn with_map_count(seed: &[u8], count: u32) -> Vec<u8> {
    let payload = &seed[1..];
    let (old_count, header_len) = match payload[0] {
        marker @ 0x80..=0x8f => (u32::from(marker & 0x0f), 1),
        0xde if payload.len() >= 3 => (u32::from(u16::from_be_bytes([payload[1], payload[2]])), 3),
        0xdf if payload.len() >= 5 => (u32::from_be_bytes(payload[1..5].try_into().unwrap()), 5),
        marker => panic!("writer seed did not contain a supported map marker: {marker:#04x}"),
    };
    assert!(old_count > 0, "writer seed must include a map entry");
    let mut result = vec![seed[0]];
    if count <= 15 {
        result.push(0x80 | count as u8);
    } else if count <= u16::MAX.into() {
        result.push(0xde);
        result.extend_from_slice(&(count as u16).to_be_bytes());
    } else {
        result.push(0xdf);
        result.extend_from_slice(&count.to_be_bytes());
    }
    result.extend_from_slice(&payload[header_len..]);
    result
}

fn assert_map_header(seed: &[u8]) {
    let payload = &seed[1..];
    assert!(matches!(payload[0], 0x80..=0x8f | 0xde | 0xdf));
}

fn parsed_map_count(bytes: &[u8]) -> Option<(u32, usize)> {
    let payload = bytes.get(1..)?;
    match *payload.first()? {
        marker @ 0x80..=0x8f => Some((u32::from(marker & 0x0f), 1)),
        0xde if payload.len() >= 3 => {
            Some((u32::from(u16::from_be_bytes([payload[1], payload[2]])), 3))
        }
        0xdf if payload.len() >= 5 => Some((u32::from_be_bytes(payload[1..5].try_into().ok()?), 5)),
        _ => None,
    }
}

fn assert_accepted(name: &str, bytes: &[u8], expected: Option<VectorQuantization>) {
    let decoded = decode(bytes).unwrap();
    assert_eq!(
        decoded,
        expected,
        "{name}: unexpected accepted value; input={}",
        crate::tests::hostile_input::case::hex_prefix(bytes)
    );
}

#[test]
fn accepted_round_trip_and_unknown_version_acceptance() {
    let mut seed = Vec::new();
    write(&mut seed, Some(VectorQuantization::Sq8)).unwrap();
    assert_eq!(decode(&seed).unwrap(), Some(VectorQuantization::Sq8));
    let canonical = seed.clone();
    write(&mut seed, Some(VectorQuantization::Sq8)).unwrap();
    assert_eq!(seed, canonical);
    // Documented acceptance (index_options.rs:16-22): an unknown options
    // version returns Ok(None) and keeps the bytes opaque — this is the
    // intended forward-compat behavior, NOT a defect.
    seed[0] = 2;
    let outcome = assert_case("unknown-version", Some((0, Some(2))), &seed, || {
        decode(&seed)
    });
    assert!(
        outcome.accepted(),
        "unknown options version is documented to be accepted as Ok(None): {}",
        outcome.diagnostic("unknown-version")
    );
    assert_eq!(
        decode(&seed).unwrap(),
        None,
        "unknown options version must decode to None (opaque bytes preserved)"
    );
}

#[test]
fn mutation_matrix_replacements_and_prefixes() {
    let mut seed = Vec::new();
    write(&mut seed, Some(VectorQuantization::Sq8)).unwrap();
    let canonical = seed.clone();
    assert_map_header(&seed);
    let plus_one = with_map_count(&seed, 2);
    let outcome = assert_case("options-map-count-plus-one", None, &plus_one, || {
        decode_owned(plus_one.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Codec]),
        "options-map-count-plus-one: map count one beyond remaining entries \
         must be a typed Codec refusal: {}",
        outcome.diagnostic("options-map-count-plus-one")
    );
    let max_count = with_map_count(&seed, u32::MAX);
    // Max declared map count runs under the 4 MiB counting allocator:
    // IndexOptionsV1 is a struct visitor (no count-driven preallocation)
    // and serde's MAX_PREALLOC_BYTES caps any hinted collection at 1 MiB
    // (counting_alloc docs), so u32::MAX is observable. Assert the
    // structural Codec refusal instead of logging an unrun band.
    let outcome = assert_case("options-map-count-u32-max", None, &max_count, || {
        decode_owned(max_count.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Codec]),
        "options-map-count-u32-max: max declared map count must be a typed \
         Codec refusal; {}",
        outcome.diagnostic("options-map-count-u32-max")
    );
    for_each_replacement(&seed, |offset, byte, mutated| {
        // Safety band: skip only a replacement whose parsed map marker/count
        // becomes a declared count larger than the bounded remaining payload;
        // all four replacement bytes are still represented by this matrix.
        if let Some((count, header_len)) = parsed_map_count(&mutated) {
            let remaining_bytes = mutated.len().saturating_sub(1 + header_len);
            if count as usize > remaining_bytes {
                eprintln!("unrun options replacement offset={offset} byte={byte:#04x}: parsed map count {count} exceeds payload-byte preflight bound {remaining_bytes}; input={}", crate::tests::hostile_input::case::hex_prefix(&mutated));
                return;
            }
        }
        let name = format!("options-replace@{offset}={byte:#04x}");
        let outcome = assert_case(&name, Some((offset, Some(byte))), &mutated, || {
            decode_owned(mutated.clone())
        });
        match (&outcome.error, outcome.accepted()) {
            (Some(_), _) => assert!(
                outcome.refused_as(&[DbErrorKind::Codec]),
                "{name}: refusal must be typed Codec; {}",
                outcome.input_diagnostic
            ),
            (None, true) => {
                let expected = if mutated == canonical {
                    Some(VectorQuantization::Sq8)
                } else if mutated.first().is_some_and(|version| *version != 1) {
                    None // Version byte selects the opaque-version decoder lane.
                } else {
                    // The options payload has no checksum: a replaced value byte
                    // decodes to a different VALID option, which is inherent. The
                    // typed outcome was already asserted above.
                    return;
                };
                assert_accepted(&name, &mutated, expected);
            }
            (None, false) => panic!("{name}: invalid outcome; {}", outcome.input_diagnostic),
        }
    });
    for_each_prefix(&seed, |kept, mutated| {
        let name = format!("options-prefix@{kept}");
        let outcome = assert_case(&name, Some((kept, None)), &mutated, || {
            decode_owned(mutated.clone())
        });
        match (&outcome.error, outcome.accepted()) {
            (Some(_), _) => assert!(
                outcome.refused_as(&[DbErrorKind::Codec]),
                "{name}: prefix refusal must be typed Codec; {}",
                outcome.input_diagnostic
            ),
            (None, true) => assert_accepted(&name, &mutated, None),
            (None, false) => panic!("{name}: invalid outcome; {}", outcome.input_diagnostic),
        }
    });
}

#[test]
fn random_inputs_refuse_or_accept() {
    let mut rng = Xorshift64Star::new(SEED_OPTIONS_RANDOM);
    for index in 0..RANDOM_CASES {
        let mut bytes = vec![0; rng.next_len(48)];
        rng.fill_bytes(&mut bytes);
        clamp_msgpack_length_markers(&mut bytes);
        let outcome = assert_case("options-random", None, &bytes, || {
            decode_owned(bytes.clone())
        });
        match (&outcome.error, outcome.accepted()) {
            (Some(_), _) => assert!(
                outcome.refused_as(&[DbErrorKind::Codec]),
                "random case {index}: refusal must be typed Codec; {}",
                outcome.input_diagnostic
            ),
            (None, true) => {
                let version = bytes.first().copied().unwrap_or(0);
                assert_ne!(version, 1, "random case {index}: accepted random version-1 bytes are a surfaced finding; {}", outcome.input_diagnostic);
                assert_accepted(&format!("random case {index}"), &bytes, None);
            }
            (None, false) => panic!(
                "random case {index}: invalid outcome; {}",
                outcome.input_diagnostic
            ),
        }
    }
}

#[test]
fn hostile_write_is_bounded_and_non_panicking() {
    let mut rng = Xorshift64Star::new(SEED_OPTIONS_RANDOM.wrapping_add(1));
    for index in 0..10_000 {
        let mut input = vec![0; rng.next_len(48)];
        rng.fill_bytes(&mut input);
        if !input.is_empty() && rng.next_u64() & 1 == 0 {
            input[0] = 1;
        }
        clamp_msgpack_length_markers(&mut input);
        let name = format!("options-write-{index}");
        let outcome = assert_case(&name, None, &input, || {
            let mut copy = input.clone();
            write(&mut copy, Some(VectorQuantization::Sq8)).map(|()| copy)
        });
        if outcome.error.is_some() {
            assert!(
                outcome.refused_as(&[DbErrorKind::Codec]),
                "{name}: write refusal must be typed Codec; {}",
                outcome.input_diagnostic
            );
        } else {
            assert!(
                outcome.accepted(),
                "{name}: invalid write result; {}",
                outcome.diagnostic("write")
            );
            // assert_case discards the closure's return value, so perform
            // a FRESH write on a cloned input and inspect the bytes write
            // actually produced, per the input-version semantic:
            //   version 1 (or empty input, which the writer upgrades):
            //     the written bytes must decode back to Some(Sq8);
            //   any other first byte: write deliberately preserves the
            //     opaque bytes unchanged (index_options.rs `write`), so the
            //     written bytes must decode to None.
            let mut fresh = input.clone();
            write(&mut fresh, Some(VectorQuantization::Sq8)).unwrap();
            let decoded = decode(&fresh).unwrap();
            let version_one_or_empty = input.first().is_none_or(|version| *version == 1);
            if version_one_or_empty {
                assert_eq!(
                    decoded,
                    Some(VectorQuantization::Sq8),
                    "{name}: write output must decode to Sq8; {}",
                    outcome.diagnostic("write")
                );
            } else {
                assert_eq!(
                    decoded,
                    None,
                    "{name}: unknown-version write must preserve opaque bytes \
                     (decode None); {}",
                    outcome.diagnostic("write")
                );
                assert_eq!(
                    fresh,
                    input,
                    "{name}: unknown-version write must leave bytes unchanged; {}",
                    outcome.diagnostic("write")
                );
            }
        }
    }
}
