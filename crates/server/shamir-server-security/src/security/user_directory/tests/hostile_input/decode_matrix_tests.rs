//! In-memory mutation matrix over the crate-produced `PersistedUser` blob
//! (the exact bytes `rmp_serde::from_slice` sees at all ten production call
//! payload bytes). Oracles: no panic or hang, plus either a typed decode
//! refusal or an accepted value that is stable under the crate encoder
//! (`decode` → `rmp_serde::to_vec_named` → `decode` → equal canonical bytes).
use super::case_runner::{hex_prefix, run_case};
use super::prng::{XorShift64, RANDOM_CASE_SEED};
use super::seed::{decode, reopen, seeded_directory, write_blob, SeededDirectory, DAMAGED_NAME};
use crate::user_directory::PersistedUser;
use shamir_types::access::principal64;

/// Replacement byte alphabet for the single-byte mutation matrix.
const REPLACE_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// Number of pseudo-random byte-string cases.
const RANDOM_CASES: usize = 64;
/// Length of each pseudo-random input.
const RANDOM_INPUT_BYTES: usize = 96;

/// Decode `mutated` under the watchdog and assert the outcome: `strict`
/// cases must be typed refusals; non-strict cases may decode, but the
/// accepted value must be stable under `encode`/`decode`: re-encoding the
/// decoded value and decoding those canonical bytes again must reproduce
/// the same canonical bytes (no checksum exists on the body, so a valid
/// body mutation is never rejected merely for lacking one).
fn decode_case(
    _seeded: &SeededDirectory,
    mutated: Vec<u8>,
    name: &str,
    offset: usize,
    byte: u8,
    strict: bool,
) {
    let label = name.to_string();
    run_case(name, offset, byte, &mutated.clone(), move || {
        match decode(&mutated) {
            Err(_) => {}
            Ok(value) => {
                assert!(
                    !strict,
                    "expected typed PersistedUser decode refusal: case {label} \
                     off {offset} byte {byte:#04x} input(hex, <=128): {}",
                    hex_prefix(&mutated)
                );
                let canonical = rmp_serde::to_vec_named(&value).expect("re-encode mutated decode");
                let redecoded: PersistedUser =
                    decode(&canonical).expect("decode canonical re-encode");
                let recanonical =
                    rmp_serde::to_vec_named(&redecoded).expect("re-encode re-decoded value");
                assert_eq!(
                    recanonical,
                    canonical,
                    "accepted mutation is not stable under encode/decode: case {label} \
                     off {offset} byte {byte:#04x} input(hex, <=128): {}",
                    hex_prefix(&mutated)
                );
            }
        }
    });
}

/// Accepted-seed control: decode(encode(x)) == x as DECODED VALUES and the
/// crate encoder is canonical (re-encode reproduces the stored bytes) for
/// both seeded records.
#[test]
fn accepted_seed_control_decodes_and_is_canonical() {
    let seeded = seeded_directory();
    let damaged: PersistedUser = decode(&seeded.damaged_bytes).expect("seed decodes");
    assert_eq!(
        seeded.damaged_user_id,
        damaged.user_id_array().expect("16-byte user id")
    );
    assert_eq!(damaged.roles, vec!["reader".to_string()]);
    assert_eq!(
        rmp_serde::to_vec_named(&damaged).expect("re-encode damaged"),
        seeded.damaged_bytes,
        "encoder not canonical for the damaged seed"
    );
    let sibling: PersistedUser = decode(&seeded.sibling_bytes).expect("sibling decodes");
    assert_eq!(
        seeded.sibling_user_id,
        sibling.user_id_array().expect("16-byte user id")
    );
    assert_eq!(
        rmp_serde::to_vec_named(&sibling).expect("re-encode sibling"),
        seeded.sibling_bytes,
        "encoder not canonical for the sibling seed"
    );
}

/// The EMPTY prefix and every proper prefix of the stored bytes are typed
/// refusals: a truncated record is never accepted.
#[test]
fn prefixes_of_stored_bytes_are_typed_refusals() {
    let seeded = seeded_directory();
    decode_case(&seeded, Vec::new(), "empty-prefix", 0, 0, true);
    let length = seeded.damaged_bytes.len();
    for prefix in 1..length {
        decode_case(
            &seeded,
            seeded.damaged_bytes[..prefix].to_vec(),
            "prefix",
            prefix,
            0,
            true,
        );
    }
}

/// A single-byte replacement by 00, ff, 7f, 80 at every offset (the stored
/// blob is below the 512-byte stride threshold, so every offset runs): each
/// case is a typed refusal or an accepted value stable under encode/decode.
#[test]
fn single_byte_replacements_refuse_or_preserve_seed_value() {
    let seeded = seeded_directory();
    let length = seeded.damaged_bytes.len();
    for offset in 0..length {
        for &byte in &REPLACE_BYTES {
            if seeded.damaged_bytes[offset] == byte {
                continue;
            }
            let mut mutated = seeded.damaged_bytes.clone();
            mutated[offset] = byte;
            decode_case(&seeded, mutated, "replace", offset, byte, false);
        }
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose).
/// Any bytes appended after the record must be a typed refusal: the reader
/// must not silently ignore trailing bytes. Production decodes with a bare
/// `rmp_serde::from_slice` at `directory.rs:260-261` with no explicit
/// full-consumption guard, and CI confirms `decode(&seed + 0xff)` is
/// currently ACCEPTED. This test asserts full consumption / refusal and is
/// therefore expected to fail CI by design; do not weaken it.
#[test]
fn trailing_bytes_after_stored_record_refuse() {
    let seeded = seeded_directory();
    let mut mutated = seeded.damaged_bytes.clone();
    mutated.push(0xff);
    decode_case(
        &seeded,
        mutated,
        "trailing",
        seeded.damaged_bytes.len(),
        0xff,
        true,
    );
}

/// N pseudo-random byte strings from the fixed-seed xorshift64 PRNG: each is
/// a typed refusal or an accepted value stable under encode/decode.
#[test]
fn random_byte_strings_refuse_or_preserve_seed_value() {
    let seeded = seeded_directory();
    let mut rng = XorShift64::new(RANDOM_CASE_SEED);
    for index in 0..RANDOM_CASES {
        let input = rng.random_bytes(RANDOM_INPUT_BYTES);
        decode_case(&seeded, input, "random", index, 0, false);
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose).
/// Targeted index-key/identity inconsistency probe: the `user_id` bin
/// payload — located with the structural `MpReader` parser, never a
/// hardcoded offset — is altered by one byte while the store key, the
/// reverse `user_id` index and the `principal64` index all still point at
/// the seeded record. Production `state_by_user_id`
/// (`crates/server/shamir-server-security/src/security/user_directory/
/// directory.rs:294-306`) returns `user_id: *user_id` from the index key
/// without comparing it to `user.user_id_array()`, and
/// `resolve_by_principal64` (same file, lines 422-437) never verifies
/// `principal64(user_id) == principal64_key`, so a decoded identity that
/// disagrees with the index key still resolves. The assertions below demand
/// that agreement and are therefore expected to fail CI by design.
#[test]
fn user_id_payload_mutation_resolves_through_index_keys_red_oracle() {
    let seeded = seeded_directory();
    let stored = seeded.damaged_bytes.clone();

    // Structurally locate the root map's `user_id` value header, then parse
    // the bin header at that offset; the reader starts at the value header,
    // so the payload offset is the header position plus the reader position.
    let header = super::header_mutations_tests::map_value_header(&stored, "user_id");
    let mut reader = super::header_mutations_tests::MpReader::new(&stored[header..]);
    let marker = reader.byte();
    assert!(
        matches!(marker, 0xc4..=0xc6),
        "user_id value must be a bin header, got {marker:#04x}"
    );
    let len = match marker {
        0xc4 => reader.number(1),
        0xc5 => reader.number(2),
        _ => reader.number(4),
    };
    let payload_at = header + reader.at;
    assert_eq!(len, 16, "user_id bin payload is a 16-byte id");
    let mut mutated = stored.clone();
    mutated[payload_at] ^= 0x01;
    assert_ne!(
        mutated, stored,
        "user_id payload mutation must change stored bytes"
    );

    let seeded_damaged_id = seeded.damaged_user_id;
    run_case(
        "user-id-payload-red-oracle",
        payload_at,
        0x01,
        &mutated.clone(),
        move || {
            let path = seeded.dir.path();
            write_blob(path, DAMAGED_NAME, &mutated);
            let directory = reopen(path);

            // Capture both observations WITHOUT panicking early, so one
            // failing CI run exercises both identity resolvers.
            let decoded = decode(&mutated);
            let decoded_id = decoded
                .ok()
                .and_then(|value| value.user_id_array())
                .expect("RED ORACLE setup: mutated blob decodes to a 16-byte id");
            assert_ne!(
                decoded_id, seeded_damaged_id,
                "RED ORACLE setup failed: decoded id must differ from index key"
            );

            // Capture both observations WITHOUT panicking early, so a single
            // expected red failure exercises both identity resolvers.
            let state = directory.state_by_user_id(&seeded_damaged_id);
            let resolved = directory.resolve_by_principal64(principal64(seeded_damaged_id));

            // Observation 1 — directory.rs:294-306: the reverse `user_id`
            // index still maps the seeded key to this record; production must
            // not return a state whose identity disagrees with the decoded
            // `user_id` (it must compare `user.user_id_array()` to the key).
            let state_agrees = state
                .as_ref()
                .is_none_or(|state| state.user_id == decoded_id);

            // Observation 2 — directory.rs:422-437: the principal64 index
            // still maps the seeded projection to this record; production
            // must verify `principal64(user_id) == principal64_key` before
            // resolving.
            let resolved_agrees = resolved
                .as_ref()
                .is_none_or(|state| principal64(state.user_id) == principal64(seeded_damaged_id));

            // ONE combined assertion so both resolvers are observed in a
            // single expected red CI failure; the two checks stay logically
            // distinct in the diagnostics below.
            assert!(
                state_agrees && resolved_agrees,
                "RED ORACLE: index-key resolvers accepted a record whose decoded \
                 identity disagrees with the index key; both must refuse or \
                 agree. \
                 [1] state_by_user_id({seeded_damaged_id:?}) = {state:?}; \
                 decoded body user_id = {decoded_id:?}; production at \
                 directory.rs:294-306 returns the index key without comparing \
                 it to the decoded user_id. \
                 [2] resolve_by_principal64({}) = {resolved:?}; production at \
                 directory.rs:422-437 never verifies \
                 principal64(user_id) == principal64_key.",
                principal64(seeded_damaged_id),
            );
        },
    );
}
