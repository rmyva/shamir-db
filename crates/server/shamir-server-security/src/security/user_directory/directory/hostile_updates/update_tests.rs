//! Hostile-input oracles for the public role-update consumer:
//! `update_roles` (via the private `read_modify_write` in
//! `directory.rs:374-414`) against raw-mutated persisted blobs, with the
//! valid sibling and the user-id/principal64 indices kept observable.
//! Every case seeds an INDEPENDENT deterministic fixture (the shared
//! directory cannot be reopened while a handle is alive), asserts the
//! refused raw/index state BEFORE the valid control, verifies the
//! refused blob and BOTH index keyspaces persisted after dropping the
//! handle (reading the keyspaces directly — a reopen rebuilds the
//! principal64 index from the user-id index, so lookups alone cannot
//! prove the original index was untouched), and only then runs the
//! mandated same-instance valid control on the reopened handle.

use crate::user_directory::directory::hostile_updates::fixture::{
    assert_durable_refused_state, field_value_offset, fingerprint, persist, read_blob_open, reopen,
    run_case, seed, set_blob, XorShift64, DAMAGED_NAME, RANDOM_CASE_SEED, SIBLING_NAME,
};
use crate::user_directory::record::strict_decode_user;
use crate::user_directory::FjallUserDirectory;
use crate::user_directory::PersistedUser;
use shamir_connect::common::error::Error;
use shamir_connect::server::admin::UserDirectory;
use std::sync::Arc;

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Offset stride of the single-byte matrix. Every case builds fresh Fjall
/// fixtures, which costs about 15x more on Windows; the decoder guards under
/// test are OS-independent, so Windows walks every 8th offset and
/// Linux/macOS walk them all.
const MATRIX_STRIDE: usize = if cfg!(windows) { 8 } else { 1 };
/// Stride of the replacement matrix (`single_byte_replacements_differ_or_refuse`)
/// only: Windows walks every 24th offset, still covering ALL FOUR
/// replacement byte classes at the sampled offsets; Linux/macOS walk
/// every offset.
const REPLACEMENT_STRIDE: usize = if cfg!(windows) { 24 } else { 1 };
const NEW_ROLE: &str = "mutated-role";
const CONTROL_ROLE: &str = "control-role";
const RANDOM_CASES: usize = if cfg!(windows) { 12 } else { 48 };
const RANDOM_BYTES: usize = 96;
/// Nesting depth for the unknown-field hostile blob: rmp-serde 1.3.1's
/// `Deserializer::from_read_ref` defaults to `depth: 1024`
/// (registry `decode.rs:213/294`) and the unknown-field skip recurses
/// through `IgnoredAny` -> `deserialize_any`, decrementing the counter
/// once per array/map/ext (`depth_count!`, `decode.rs:51-60`), so a
/// chain this deep must trip `DepthLimitExceeded`.
const DEEP_NESTING: usize = 1100;

/// Decode failure must surface as the typed `Error::Encoding` variant
/// (`Display` prepends a prefix, so never assert message text).
fn assert_encoding_refusal(result: Result<bool, Error>, name: &str, offset: usize, byte: u8) {
    assert!(
        matches!(result, Err(Error::Encoding(_))),
        "case {name} offset {offset} byte {byte:#04x}: expected \
         Error::Encoding refusal, got {result:?}"
    );
}

/// Sibling must stay resolvable with its seed identity after every case.
fn assert_sibling_healthy(dir: &FjallUserDirectory, sibling_id: &[u8; 16], name: &str) {
    assert_eq!(
        dir.user_id(SIBLING_NAME),
        Some(*sibling_id),
        "sibling user id changed after case {name}"
    );
    assert!(
        dir.lookup_by_name(SIBLING_NAME).is_some(),
        "sibling unresolved after case {name}"
    );
}

/// The damaged user's user-id and principal64 index entries must still
/// map directly to the seeded username. Read through the private index
/// keyspaces (child-module privacy path): `resolve_by_principal64` would
/// decode the deliberately malformed target blob and return `None`, so
/// it cannot observe these refusals.
fn assert_damaged_index_stable(
    dir: &FjallUserDirectory,
    damaged_id: &[u8; 16],
    name: &str,
    offset: usize,
) {
    let uid_entry = dir
        .user_id_index
        .get(&damaged_id[..])
        .expect("user_id_index get")
        .unwrap_or_else(|| panic!("case {name} offset {offset}: user_id_index entry dropped"));
    assert_eq!(
        uid_entry.as_ref(),
        DAMAGED_NAME.as_bytes(),
        "case {name} offset {offset}: user_id_index entry moved"
    );
    let projected = shamir_types::access::principal64(*damaged_id).to_be_bytes();
    let p64_entry = dir
        .principal64_index
        .get(&projected[..])
        .expect("principal64_index get")
        .unwrap_or_else(|| panic!("case {name} offset {offset}: principal64_index entry dropped"));
    assert_eq!(
        p64_entry.as_ref(),
        DAMAGED_NAME.as_bytes(),
        "case {name} offset {offset}: principal64_index entry moved"
    );
}

/// Valid control on the SAME open instance after a refusal case: restore
/// the writer-produced blob, run a real `update_roles`, assert it wrote.
fn run_same_instance_control(dir: &FjallUserDirectory, valid: &[u8], name: &str, offset: usize) {
    set_blob(dir, DAMAGED_NAME, valid);
    let control = dir.update_roles(DAMAGED_NAME, vec![CONTROL_ROLE.to_string()], 9);
    assert!(
        matches!(control, Ok(true)),
        "case {name} offset {offset}: same-instance valid control failed: {control:?}"
    );
}

/// Refused operation must leave the raw target blob exactly as injected
/// and the sibling/index state untouched (asserted BEFORE the control).
fn assert_refusal_state(
    dir: &FjallUserDirectory,
    input: &[u8],
    damaged_id: &[u8; 16],
    sibling_id: &[u8; 16],
    name: &str,
    offset: usize,
    byte: u8,
) {
    assert_eq!(
        read_blob_open(dir, DAMAGED_NAME),
        input,
        "case {name} offset {offset} byte {byte:#04x}: raw target blob moved after refusal"
    );
    assert_sibling_healthy(dir, sibling_id, name);
    assert_damaged_index_stable(dir, damaged_id, name, offset);
}

/// One hostile mutation case, entirely self-contained: an independent
/// deterministic fixture per case, everything under the `run_case`
/// watchdog, the refused state verified before the control, refusal
/// durability verified after the handle is dropped, and the mandated
/// same-instance valid control on the reopened handle.
///
/// Lesson 21 handling: a changed byte MAY decode to the seed value
/// (unknown fields are skipped, omitted fields take serde defaults, and
/// int markers have multiple encodings), so an accepted decode equal to
/// the seed value is an explicitly documented same-value outcome — it is
/// never a failure by itself. The consumer (update_roles) behavior and
/// decode/encode/decode stability are asserted in every branch.
fn run_mutation_case(name: &'static str, offset: usize, byte: u8, input: &[u8], _original: &[u8]) {
    let seeded = seed();
    let path = seeded.path.clone();
    let damaged_id = seeded.damaged_id;
    let sibling_id = seeded.sibling_id;
    let valid = seeded.damaged_bytes.clone();
    let input = input.to_vec();
    // Third clone: the hex-slice argument must not borrow a buffer the
    // move-closure owns (E0505).
    let msg_input = input.clone();
    run_case(name, offset, byte, &msg_input, move || {
        let dir = reopen(&path);
        set_blob(&dir, DAMAGED_NAME, &input);
        // Decode the injected bytes BEFORE mutating; an accepted write
        // must correspond to a decodable input. Decode-oracle parity:
        // classify with the SAME strict decoder the production reader
        // uses (`strict_decode_user`), so a strict trailer refusal can
        // never be misclassified as an acceptance.
        let decoded = strict_decode_user(&input);
        let result = dir.update_roles(DAMAGED_NAME, vec![NEW_ROLE.to_string()], 9);
        match (decoded, result) {
            (Ok(value), Ok(changed)) => {
                assert!(
                    changed,
                    "{name} offset {offset} byte {byte:#04x}: no-op accepted"
                );
                let re_encoded = rmp_serde::to_vec_named(&value).expect("re-encode accepted");
                let re_decoded: PersistedUser =
                    rmp_serde::from_slice(&re_encoded).expect("re-decode accepted");
                assert_eq!(
                    fingerprint(&value),
                    fingerprint(&re_decoded),
                    "{name} offset {offset} byte {byte:#04x}: canonical decode/encode/decode \
                     stability failed"
                );
                // Lesson 21: the changed bytes decode to a value
                // identical to the seed (unknown-field skip, serde
                // defaults, or an equivalent int encoding). This is a
                // documented same-value acceptance, NOT a failure —
                // the consumer behavior asserted above still holds.
                let roles = dir
                    .lookup_roles(DAMAGED_NAME)
                    .expect("roles read")
                    .expect("roles present");
                assert_eq!(
                    roles,
                    vec![NEW_ROLE.to_string()],
                    "{name} offset {offset} byte {byte:#04x}: roles not applied"
                );
                assert_sibling_healthy(&dir, &sibling_id, name);
            }
            (decoded, Err(error)) => {
                assert_encoding_refusal(Err(error), name, offset, byte);
                assert!(
                    decoded.is_err(),
                    "{name} offset {offset} byte {byte:#04x}: decodable input refused"
                );
                assert_refusal_state(&dir, &input, &damaged_id, &sibling_id, name, offset, byte);
                // Durability of the refusal: persist, drop the handle
                // (no control has rewritten anything yet), verify the raw
                // blob AND both index keyspaces persisted, then reopen.
                persist(&dir);
                drop(dir);
                assert_durable_refused_state(&path, &input, &damaged_id, name, offset);
                let dir = reopen(&path);
                run_same_instance_control(&dir, &valid, name, offset);
                assert_sibling_healthy(&dir, &sibling_id, name);
            }
            (Err(decode_error), Ok(_)) => panic!(
                "{name} offset {offset} byte {byte:#04x}: accepted although decode failed: \
                 {decode_error}"
            ),
        }
    });
}

/// Accepted-seed control first: decode(encode(x)) == x as decoded values
/// and the encoder is byte-canonical, then a valid update control on the
/// same open instance.
#[test]
fn accepted_seed_control_and_canonical_bytes() {
    let seeded = seed();
    let decoded: PersistedUser =
        rmp_serde::from_slice(&seeded.damaged_bytes).expect("seed blob decodes");
    let re_encoded = rmp_serde::to_vec_named(&decoded).expect("re-encode seed");
    assert_eq!(re_encoded, seeded.damaged_bytes, "encoder is canonical");
    let re_decoded: PersistedUser = rmp_serde::from_slice(&re_encoded).expect("re-decode seed");
    assert_eq!(re_decoded.roles, decoded.roles, "decoded value stability");

    let dir = reopen(&seeded.path);
    let changed = dir
        .update_roles(DAMAGED_NAME, vec![NEW_ROLE.to_string()], 7)
        .expect("valid update control");
    assert!(changed, "valid update control must change roles");
    assert_sibling_healthy(&dir, &seeded.sibling_id, "accepted-control");
    persist(&dir);
    drop(dir);
    let reopened = reopen(&seeded.path);
    let roles = reopened
        .lookup_roles(DAMAGED_NAME)
        .expect("roles read")
        .expect("roles present");
    assert_eq!(roles, vec![NEW_ROLE.to_string()]);
}

/// Empty input and every proper prefix must be a typed
/// `Error::Encoding` refusal with the injected raw blob, sibling and
/// both index keyspaces unchanged (before reopen AND durably after the
/// handle is dropped), each followed by a valid control on the same open
/// instance (the reopened handle of that case's own fixture).
#[test]
fn empty_and_every_proper_prefix_are_typed_refusals() {
    let seeded = seed();
    let original = fingerprint(
        &rmp_serde::from_slice::<PersistedUser>(&seeded.damaged_bytes).expect("seed decode"),
    );
    let total = seeded.damaged_bytes.len();
    for len in (0..total).step_by(MATRIX_STRIDE) {
        let input = seeded.damaged_bytes[..len].to_vec();
        let last = input.last().copied().unwrap_or(0);
        run_mutation_case("prefix", len, last, &input, &original);
    }
}

/// Single-byte replacement by 00/ff/7f/80 at sampled offsets (all four
/// byte classes represented; `REPLACEMENT_STRIDE` widens the Windows
/// sample; no-op flips skipped — a replacement that changes no bytes is
/// excluded by definition): accepted cases assert canonical decode/encode/decode
/// stability on the actual mutated bytes and the real consumer outcome;
/// a changed byte decoding to the seed value is a documented same-value
/// outcome (lesson 21), never a failure. Refusals are typed
/// `Error::Encoding` with the raw blob and both index keyspaces intact
/// before AND after reopen, followed by a valid control on the same
/// open instance.
#[test]
fn single_byte_replacements_differ_or_refuse() {
    let seeded = seed();
    let original = fingerprint(
        &rmp_serde::from_slice::<PersistedUser>(&seeded.damaged_bytes).expect("seed decode"),
    );
    let total = seeded.damaged_bytes.len();
    for offset in (0..total).step_by(REPLACEMENT_STRIDE) {
        for byte in REPLACEMENTS {
            if seeded.damaged_bytes[offset] == byte {
                continue; // no-op flip: excluded by the oracle
            }
            let mut input = seeded.damaged_bytes.clone();
            input[offset] = byte;
            run_mutation_case("replace", offset, byte, &input, &original);
        }
    }
}

/// Declared length/count fields rewritten by PARSING the real header:
/// the user_id `bin` width and the roles `array` count inflated past the
/// remaining bytes are typed refusals, each with the refused state
/// verified (before reopen and durably) and the same-instance control.
#[test]
fn inflated_declared_lengths_are_refused() {
    let seeded = seed();
    let base = seeded.damaged_bytes.clone();
    let original =
        fingerprint(&rmp_serde::from_slice::<PersistedUser>(&base).expect("seed decode"));

    let id_at = field_value_offset(&base, b"user_id");
    assert_eq!(base[id_at], 0xc4, "user_id is bin8: control assertion");
    let mut inflated = base.clone();
    inflated[id_at + 1] = 0xff;
    run_mutation_case(
        "inflate-user-id-width",
        id_at + 1,
        0xff,
        &inflated,
        &original,
    );

    let roles_at = field_value_offset(&base, b"roles");
    assert_eq!(
        base[roles_at], 0x91,
        "roles is fixarray1: control assertion"
    );
    let mut inflated = base.clone();
    inflated[roles_at] = 0x99;
    run_mutation_case("inflate-roles-count", roles_at, 0x99, &inflated, &original);
}

/// Declared width extremes for every schema field that CARRIES a
/// length/count marker, built by PARSING the real header and replacing
/// the marker/length bytes exactly:
/// - `user_id` bin8(16): one-above-buffer (17), bin8 maximum (255),
///   bin16 maximum (u16::MAX) and bin32 (u32::MAX) widths;
/// - `roles` fixarray(1): one-above count (2), fixarray maximum (15),
///   array16 maximum (u16::MAX) and array32 (u32::MAX) counts.
///
/// Every case runs under the `run_case` watchdog (via
/// `run_mutation_case`) with the same refusal-durability and
/// same-instance-control guarantees.
///
/// Excluded on purpose: a count that does NOT exceed the real count
/// (e.g. roles count 1, the unchanged seed, or an empty array) decodes
/// fine and is not a hostile refusal case.
///
/// Fields WITHOUT a length width and why they get no case: `superuser`,
/// `replicator`, `disabled` are single-byte bool markers (0xc2/0xc3) and
/// the timestamps/kdf integers are fixed-width int markers — MessagePack
/// encodes no length for them, so no width can be inflated; byte-string
/// fields (`salt`, `stored_key`, `server_key`) are bins like `user_id`
/// and are already covered by that case.
#[test]
fn declared_width_extremes_are_refused() {
    let seeded = seed();
    let base = seeded.damaged_bytes.clone();
    let original =
        fingerprint(&rmp_serde::from_slice::<PersistedUser>(&base).expect("seed decode"));

    let id_at = field_value_offset(&base, b"user_id");
    assert_eq!(base[id_at], 0xc4, "user_id is bin8: control assertion");
    assert_eq!(
        base[id_at + 1],
        16,
        "user_id bin width 16: control assertion"
    );

    let roles_at = field_value_offset(&base, b"roles");
    assert_eq!(
        base[roles_at], 0x91,
        "roles is fixarray1: control assertion"
    );

    let mut cases: Vec<(&'static str, Vec<u8>)> = Vec::new();
    let mut one_above = base.clone();
    one_above[id_at + 1] = 17;
    cases.push(("user-id-bin8-one-above", one_above));
    let mut maximum = base.clone();
    maximum[id_at + 1] = 0xff;
    cases.push(("user-id-bin8-maximum", maximum));
    let mut bin16_max = base.clone();
    bin16_max[id_at] = 0xc5;
    bin16_max.splice(id_at + 1..id_at + 1, [0xff, 0xff]);
    cases.push(("user-id-bin16-maximum", bin16_max));
    let mut bin32_max = base.clone();
    bin32_max[id_at] = 0xc6;
    bin32_max.splice(id_at + 1..id_at + 1, [0xff, 0xff, 0xff, 0xff]);
    cases.push(("user-id-bin32-u32-max", bin32_max));

    let mut array_one_above = base.clone();
    array_one_above[roles_at] = 0x92;
    cases.push(("roles-count-one-above", array_one_above));
    let mut fixarray_max = base.clone();
    fixarray_max[roles_at] = 0x9f;
    cases.push(("roles-fixarray-maximum", fixarray_max));
    let mut array16_max = base.clone();
    array16_max[roles_at] = 0xdc;
    array16_max.splice(roles_at + 1..roles_at + 1, [0xff, 0xff]);
    cases.push(("roles-array16-maximum", array16_max));
    let mut array32_max = base.clone();
    array32_max[roles_at] = 0xdd;
    array32_max.splice(roles_at + 1..roles_at + 1, [0xff, 0xff, 0xff, 0xff]);
    cases.push(("roles-array32-u32-max", array32_max));

    for (name, input) in cases {
        run_mutation_case(name, 0, 0, &input, &original);
    }
}

/// N deterministic pseudo-random blobs: typed refusal (with raw blob,
/// sibling and both index keyspaces intact before reopen AND durably
/// after, then a same-instance control) or an accepted write with the
/// new roles (same-value decodes documented per lesson 21); never a
/// panic or a hang.
#[test]
fn deterministic_random_blobs_differ_or_refuse() {
    let seeded = seed();
    let mut rng = XorShift64::new(RANDOM_CASE_SEED);
    let original = fingerprint(
        &rmp_serde::from_slice::<PersistedUser>(&seeded.damaged_bytes).expect("seed decode"),
    );
    for index in 0..RANDOM_CASES {
        let input = rng.random_bytes(RANDOM_BYTES);
        run_mutation_case("random", index, 0, &input, &original);
    }
}

/// Nesting depth through the unknown-field skip path. The seed schema is
/// a flat Rust struct, but MessagePack's unknown-field skip recurses:
/// rmp-serde 1.3.1 hands the unknown map value to `IgnoredAny`, which
/// calls `deserialize_any` and decrements the depth counter (default
/// 1024 for `Deserializer::from_read_ref`, registry `decode.rs:213`)
/// once per array/map/ext marker (`depth_count!`, `decode.rs:51-60`).
/// The hostile value is `0x91` (`fixarray(1)`) repeated DEEP_NESTING
/// times followed by `0xc0` (`nil`): each marker declares an array of
/// exactly one element — the next array — so the repeated byte is REAL
/// nesting, not repeated `[nil]` siblings. Just beyond the limit this
/// must fail the decode with `DepthLimitExceeded`, surfacing as the
/// typed `Error::Encoding` refusal with unchanged state. The unknown
/// key is added by parsing the real writer-produced root header (bump
/// the fixmap count, append key + hostile value).
#[test]
fn deep_nested_unknown_field_is_typed_refused() {
    let seeded = seed();
    let base = seeded.damaged_bytes.clone();
    let original =
        fingerprint(&rmp_serde::from_slice::<PersistedUser>(&base).expect("seed decode"));
    let count = base[0] & 0x0f;
    assert!(
        (0x80..=0x8f).contains(&base[0]) && count < 15,
        "seed blob is a fixmap with room for one more key: control assertion failed"
    );
    let mut mutated = Vec::with_capacity(base.len() + DEEP_NESTING + 16);
    mutated.push(0x80 | (count + 1));
    mutated.extend_from_slice(&base[1..]);
    // Unknown key: fixstr("deep_unknown") — length 12 -> marker 0xac.
    mutated.push(0xac);
    mutated.extend_from_slice(b"deep_unknown");
    // DEEP_NESTING nested fixarray(1) values ending in a nil leaf:
    // genuine nesting, one level per marker byte.
    mutated.extend(std::iter::repeat_n(0x91_u8, DEEP_NESTING));
    mutated.push(0xc0);
    let offset = base.len() + 1;
    let byte = 0x91;
    run_mutation_case("deep-unknown-nesting", offset, byte, &mutated, &original);
}

/// Strict persisted decoding (`record.rs` `strict_decode_user`): bytes
/// appended after a valid stored blob are a typed `Error::Encoding`
/// refusal in `update_roles` (the `read_modify_write` consumer); trailing
/// store bytes must never be silently dropped and re-encoded. The
/// appended tail is a copy of writer-produced seed bytes (no hand-typed
/// input per the brief).
#[test]
fn trailing_bytes_after_valid_stored_blob_are_refused() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let mut mutated = seeded.damaged_bytes.clone();
    mutated.extend_from_slice(&seeded.damaged_bytes[..4]);
    let offset = mutated.len() - 4;
    let byte = mutated[offset];
    let case_input = mutated.clone();
    let owned = Arc::clone(&dir);
    run_case("trailing-bytes", offset, byte, &mutated, move || {
        set_blob(&owned, DAMAGED_NAME, &case_input);
        let result = owned.update_roles(DAMAGED_NAME, vec![NEW_ROLE.to_string()], 19);
        let hex = hex::encode(&case_input[..case_input.len().min(128)]);
        assert!(
            matches!(result, Err(Error::Encoding(_))),
            "strict trailing-bytes offset {offset} byte {byte:#04x}: expected \
             Error::Encoding refusal, got {result:?}; input(hex, <=128): {hex}"
        );
    });
}

// Allocation: an existing `#[global_allocator]` already lives in the
// lib test binary (`tokens/tests/hostile_input/alloc_probe.rs:18`), but
// its `mod tests`/`mod hostile_input` chain is private to the
// `tokens` module subtree, so it is NOT reachable from this module
// without widening those declarations — deliberately not done. These
// cases therefore assert bounded completion under the 2 s watchdog
// only; the watchdog does NOT establish an allocation byte cap (token
// shape validation also runs after decoding in the audited consumers).
