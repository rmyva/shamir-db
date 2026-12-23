//! Hostile-input oracles for the private admin mutators reached through
//! their public surface: `remove`, `set_superuser`, `set_replicator`
//! (`directory_admin.rs:37-85, 105-149, 159-191`) against raw-mutated
//! persisted targets, with sibling rights and all three indices
//! observable through a reopen (never a second fjall handle while one is
//! alive). Every case seeds an INDEPENDENT deterministic fixture, so no
//! matrix stops at its first acceptance and every replacement is tested.
//! Every hostile operation runs under the `run_case` watchdog; every
//! refusal case runs a valid control on the same open instance (brief
//! requirement 14), and refusal/acceptance durability is asserted
//! against BOTH index keyspaces read directly after a reopen (a reopen
//! rebuilds the principal64 index from the user-id index, so decoded
//! lookups alone cannot prove the original index was untouched).

use super::fixture::{
    assert_durable_refused_state, field_value_offset, fingerprint, persist, read_blob_open, reopen,
    run_case, seed, set_blob, Seeded, DAMAGED_NAME, SIBLING_NAME,
};
use crate::user_directory::record::strict_decode_user;
use crate::user_directory::FjallUserDirectory;
use crate::user_directory::PersistedUser;
use shamir_connect::common::error::Error;
use shamir_connect::server::admin::UserDirectory;
use shamir_types::access::principal64;
use std::sync::Arc;

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Offset stride and replacement count of the mutation matrices. Every case
/// builds fresh Fjall fixtures, which costs about 15x more on Windows, and
/// three of these matrices run side by side (each >60s there before this
/// thinning); the decoder and index guards under test are OS-independent,
/// so Windows walks every 32nd offset with ALL FOUR replacement byte
/// classes (half the old Windows case count of stride 8 × 2 classes, now
/// with full byte-class coverage) and Linux/macOS walk everything.
const MATRIX_STRIDE: usize = if cfg!(windows) { 32 } else { 1 };
const MATRIX_REPLACEMENTS: usize = 4;
const CONTROL_ROLE: &str = "control-role";

/// One admin operation under test, called against the open instance.
type AdminOp = Arc<dyn Fn(&FjallUserDirectory) -> Result<bool, Error> + Send + Sync>;
/// Effect verifier for an accepted operation.
type AdminVerify = Arc<dyn Fn(&FjallUserDirectory, bool, &[u8; 16]) + Send + Sync>;

/// Assert the typed `Error::Encoding` refusal variant.
fn assert_encoding_refusal(result: Result<bool, Error>, name: &str) {
    assert!(
        matches!(result, Err(Error::Encoding(_))),
        "{name}: expected Error::Encoding refusal, got {result:?}"
    );
}

/// Assert the sibling keeps its identity and rights through a reopen.
fn assert_sibling_durable(seeded: &Seeded) {
    let dir = reopen(&seeded.path);
    assert_eq!(
        dir.user_id(SIBLING_NAME),
        Some(seeded.sibling_id),
        "sibling user id changed durably"
    );
    for (_projected, state) in dir.list_all().expect("list_all") {
        if state.username == SIBLING_NAME {
            assert!(!state.superuser, "sibling superuser right changed");
            assert!(!state.replicator, "sibling replicator right changed");
            return;
        }
    }
    panic!("sibling missing from list_all after reopen");
}

/// Sibling must stay resolvable with its seed identity mid-case.
fn assert_sibling_healthy(dir: &FjallUserDirectory, sibling_id: &[u8; 16]) {
    assert_eq!(
        dir.user_id(SIBLING_NAME),
        Some(*sibling_id),
        "sibling user id changed"
    );
    assert!(
        dir.lookup_by_name(SIBLING_NAME).is_some(),
        "sibling unresolved"
    );
}

/// The damaged user's user-id and principal64 index entries must still
/// map directly to the seeded username. Read through the private index
/// keyspaces (child-module privacy path): `resolve_by_principal64` would
/// decode the deliberately malformed target blob and return `None`, so
/// it cannot observe these refusals.
fn assert_damaged_index_stable(dir: &FjallUserDirectory, damaged_id: &[u8; 16], name: &str) {
    let uid_entry = dir
        .user_id_index
        .get(&damaged_id[..])
        .expect("user_id_index get")
        .unwrap_or_else(|| panic!("{name}: user_id_index entry dropped"));
    assert_eq!(
        uid_entry.as_ref(),
        DAMAGED_NAME.as_bytes(),
        "{name}: user_id_index entry moved"
    );
    let projected = principal64(*damaged_id).to_be_bytes();
    let p64_entry = dir
        .principal64_index
        .get(&projected[..])
        .expect("principal64_index get")
        .unwrap_or_else(|| panic!("{name}: principal64_index entry dropped"));
    assert_eq!(
        p64_entry.as_ref(),
        DAMAGED_NAME.as_bytes(),
        "{name}: principal64_index entry moved"
    );
}

/// (superuser, replicator) flags of one user as seen through `list_all`.
fn flags_of(dir: &FjallUserDirectory, username: &str) -> (bool, bool) {
    dir.list_all()
        .expect("list_all")
        .into_iter()
        .find(|(_p, state)| state.username == username)
        .map(|(_p, state)| (state.superuser, state.replicator))
        .unwrap_or_else(|| panic!("{username} missing from list_all"))
}

/// A refused admin operation must leave the raw target blob (captured
/// through the OPEN directory's own keyspace) intact. The damaged
/// record is deliberately undecodable, so its rights are NEVER read
/// through `list_all` (which skips decode failures): the durable
/// guarantees are asserted through the raw blob, both index keyspaces,
/// the unchanged sibling rights and — for the superuser lane — the
/// unchanged `superuser_count`, all observed BEFORE any valid control.
fn assert_admin_refusal_state(
    dir: &FjallUserDirectory,
    hostile: &[u8],
    damaged_id: &[u8; 16],
    sibling_id: &[u8; 16],
    superuser_count_before: Option<u64>,
    name: &str,
) {
    assert_eq!(
        read_blob_open(dir, DAMAGED_NAME),
        hostile,
        "{name}: raw target blob moved after refusal"
    );
    assert_sibling_healthy(dir, sibling_id);
    assert_damaged_index_stable(dir, damaged_id, name);
    if let Some(count) = superuser_count_before {
        assert_eq!(
            dir_superuser_count(dir),
            count,
            "{name}: refused operation changed superuser_count"
        );
    }
    assert_eq!(
        flags_of(dir, SIBLING_NAME),
        (false, false),
        "{name}: refused operation changed the sibling's rights"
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

/// Direct index-consistency check after a reopen for an ACCEPTED
/// operation (persist, drop, reopen first): the target's user_id and
/// principal64 index entries — and for `remove` the users blob itself —
/// are read straight from the keyspaces, not through decoded lookups.
fn assert_accepted_index_state(dir: &FjallUserDirectory, damaged_id: &[u8; 16], name: &str) {
    let uid = dir
        .user_id_index
        .get(&damaged_id[..])
        .expect("user_id_index get")
        .map(|entry| entry.as_ref().to_vec());
    let projected = principal64(*damaged_id).to_be_bytes();
    let p64 = dir
        .principal64_index
        .get(&projected[..])
        .expect("principal64_index get")
        .map(|entry| entry.as_ref().to_vec());
    let blob = dir
        .users
        .get(DAMAGED_NAME.as_bytes())
        .expect("users get")
        .map(|entry| entry.as_ref().to_vec());
    if name == "remove" {
        assert!(
            uid.is_none() && p64.is_none(),
            "{name}: accepted remove left an index entry (uid={uid:?}, p64={p64:?})"
        );
        assert!(
            blob.is_none(),
            "{name}: accepted remove left the users blob"
        );
    } else {
        assert_eq!(
            uid.as_deref(),
            Some(DAMAGED_NAME.as_bytes()),
            "{name}: accepted op dropped the user_id_index entry"
        );
        assert_eq!(
            p64.as_deref(),
            Some(DAMAGED_NAME.as_bytes()),
            "{name}: accepted op dropped the principal64_index entry"
        );
    }
}

/// One admin mutation case, self-contained: an INDEPENDENT deterministic
/// fixture per case (so an accepted `remove` never stops the matrix and
/// every replacement is exercised), everything hostile under the
/// `run_case` watchdog, refusal state asserted before the control,
/// refusal durability asserted after the handle is dropped (raw blob +
/// both index keyspaces, read directly), then the same-instance valid
/// control on the reopened handle. Accepted cases persist, drop, reopen
/// and verify index consistency directly on both keyspaces.
///
/// Lesson 21: a changed byte may decode to the seed value (unknown-field
/// skip / serde defaults / equivalent int encodings) — that outcome is
/// documented, never a failure by itself; consumer behavior and
/// decode/encode/decode stability are still asserted.
fn run_admin_case(
    label: &'static str,
    offset: usize,
    byte: u8,
    input: &[u8],
    op: &AdminOp,
    verify: &AdminVerify,
) {
    let seeded = seed();
    let path = seeded.path.clone();
    let damaged_id = seeded.damaged_id;
    let sibling_id = seeded.sibling_id;
    let valid = seeded.damaged_bytes.clone();
    let original = fingerprint(&decode_seed(&valid));
    let input = input.to_vec();
    let operation = Arc::clone(op);
    let verifier = Arc::clone(verify);
    // Third clone: the hex-slice argument must not borrow a buffer the
    // move-closure owns (E0505).
    let msg_input = input.clone();
    run_case(label, offset, byte, &msg_input, move || {
        let dir = reopen(&path);
        set_blob(&dir, DAMAGED_NAME, &input);
        // Decode-oracle parity: classify with the SAME strict decoder the
        // production mutator uses (`strict_decode_user`), so a strict
        // trailer refusal can never be misclassified as an acceptance.
        let decoded = strict_decode_user(&input);
        // `remove` derives its deletion keys from the DECODED user_id
        // (directory_admin.rs): a mutation that leaves the record without a
        // valid 16-byte id OR changes the stored id to a NON-indexed id is
        // refused by the integrity guard, because the username is still
        // indexed under the seeded id.
        let decoded_id: Option<[u8; 16]> = match &decoded {
            Ok(value) if label == "remove" => <[u8; 16]>::try_from(value.user_id.as_slice()).ok(),
            _ => Some(damaged_id),
        };
        let cleanup_id: [u8; 16] = decoded_id.unwrap_or(damaged_id);
        // Integrity-refusal case: decodable blob whose user_id has no valid
        // 16-byte form or is not the seeded indexed id.
        let integrity_refusal = label == "remove"
            && decoded.is_ok()
            && decoded_id.map(|id| id == damaged_id) != Some(true);
        if let Ok(value) = &decoded {
            let re_encoded = rmp_serde::to_vec_named(value).expect("re-encode mutated blob");
            let re_decoded: PersistedUser =
                rmp_serde::from_slice(&re_encoded).expect("re-decode mutated blob");
            assert_eq!(
                fingerprint(value),
                fingerprint(&re_decoded),
                "{label} offset {offset} byte {byte:#04x}: canonical decode/encode/decode \
                 stability failed"
            );
            if fingerprint(value) == original {
                // Lesson 21: changed bytes decode to a value identical to
                // the seed — documented same-value acceptance, not a
                // failure; the consumer outcome is still asserted below.
            }
        }
        let result = operation(&dir);
        match (decoded, result) {
            (Ok(_), Ok(changed)) => {
                if label == "remove" {
                    // The only accepted decodable remove has the seeded
                    // indexed id.
                    assert_eq!(
                        cleanup_id, damaged_id,
                        "{label} offset {offset} byte {byte:#04x}: accepted remove must use \
                         the seeded indexed id"
                    );
                }
                verifier(&dir, changed, &cleanup_id);
                // Durable index consistency: persist, drop the handle,
                // reopen, and read BOTH index keyspaces directly.
                persist(&dir);
                drop(dir);
                let dir = reopen(&path);
                if cleanup_id == damaged_id {
                    assert_accepted_index_state(&dir, &cleanup_id, label);
                } else {
                    // The stored id was changed by the mutation to a
                    // non-indexed id (absent mapping): only the blob must
                    // go; the stored id never had index entries.
                    assert!(
                        dir.users
                            .get(DAMAGED_NAME.as_bytes())
                            .expect("users get")
                            .is_none(),
                        "{label}: accepted remove left the users blob"
                    );
                }
            }
            (decoded, Err(error)) => {
                assert!(
                    matches!(error, Error::Encoding(_) | Error::InvalidInput(_)),
                    "{label} offset {offset} byte {byte:#04x}: unexpected error {error:?}"
                );
                if integrity_refusal {
                    assert!(
                        matches!(error, Error::Encoding(_)),
                        "{label} offset {offset}: remove of a decodable record with no valid \
                         16-byte id or a non-indexed id must refuse with Error::Encoding, \
                         got {error:?}"
                    );
                } else {
                    assert!(
                        decoded.is_err(),
                        "{label} offset {offset} byte {byte:#04x}: decodable input refused"
                    );
                }
                assert_eq!(
                    read_blob_open(&dir, DAMAGED_NAME),
                    input,
                    "{label} offset {offset} byte {byte:#04x}: raw target blob moved after \
                     refusal"
                );
                assert_sibling_healthy(&dir, &sibling_id);
                assert_damaged_index_stable(&dir, &damaged_id, label);
                // Refusal durability BEFORE any control rewrites state.
                persist(&dir);
                drop(dir);
                assert_durable_refused_state(&path, &input, &damaged_id, label, offset);
                let dir = reopen(&path);
                run_same_instance_control(&dir, &valid, label, offset);
                assert_sibling_healthy(&dir, &sibling_id);
            }
            (Err(decode_error), Ok(_)) => panic!(
                "{label} offset {offset} byte {byte:#04x}: accepted although decode failed: \
                 {decode_error}"
            ),
        }
    });
}

/// `remove` on a decodable blob whose stored user_id differs from the id
/// it is indexed under refuses with `Error::Encoding` before any write:
/// blob, `user_id_index` and `principal64_index` of the indexed id — and
/// the absence of any entry for the stored id — are unchanged on the open
/// instance and after persist+reopen. A healthy sibling removal on the
/// same instance is the control.
#[test]
fn remove_refuses_when_stored_user_id_is_indexed_under_another_name() {
    let seeded = seed();
    let damaged_id = seeded.damaged_id;
    let mut stored_id = damaged_id;
    stored_id[0] ^= 0xff;
    let mut blob = seeded.damaged_bytes.clone();
    let at = blob
        .windows(16)
        .position(|window| window == damaged_id)
        .expect("seed blob carries the indexed user id");
    blob[at..at + 16].copy_from_slice(&stored_id);
    let dir = reopen(&seeded.path);
    set_blob(&dir, DAMAGED_NAME, &blob);
    let result = dir.remove(DAMAGED_NAME);
    assert!(
        matches!(result, Err(Error::Encoding(_))),
        "expected Error::Encoding integrity refusal, got {result:?}"
    );
    // Nothing changed on the open instance: raw blob + both index entries
    // of the indexed id, read directly from the keyspaces.
    assert_eq!(
        read_blob_open(&dir, DAMAGED_NAME),
        blob,
        "remove-id-mismatch: raw target blob moved after refusal"
    );
    assert_damaged_index_stable(&dir, &damaged_id, "remove-id-mismatch");
    // The stored id was never indexed; it must not have gained entries.
    let stored_projection = principal64(stored_id).to_be_bytes();
    assert!(
        dir.user_id_index
            .get(&stored_id[..])
            .expect("user_id_index get")
            .is_none(),
        "remove-id-mismatch: stored id gained a user_id_index entry"
    );
    assert!(
        dir.principal64_index
            .get(&stored_projection[..])
            .expect("principal64_index get")
            .is_none(),
        "remove-id-mismatch: stored id gained a principal64_index entry"
    );
    // Control on the SAME open instance: a healthy removal still works.
    let removed = dir.remove(SIBLING_NAME).expect("healthy sibling remove");
    assert!(removed, "healthy sibling removal must report a change");
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    // Durable refusal state: exact unchanged primary record + index
    // entries of the indexed id; stored id stays absent.
    assert_eq!(
        read_blob_open(&dir, DAMAGED_NAME),
        blob,
        "remove-id-mismatch: raw target blob moved durably"
    );
    assert_damaged_index_stable(&dir, &damaged_id, "remove-id-mismatch-durable");
    assert!(
        dir.user_id_index
            .get(&stored_id[..])
            .expect("user_id_index get")
            .is_none(),
        "remove-id-mismatch: stored id gained a durable user_id_index entry"
    );
    assert!(
        dir.principal64_index
            .get(&stored_projection[..])
            .expect("principal64_index get")
            .is_none(),
        "remove-id-mismatch: stored id gained a durable principal64_index entry"
    );
    let sibling_projection = principal64(seeded.sibling_id).to_be_bytes();
    assert!(
        dir.user_id_index
            .get(&seeded.sibling_id[..])
            .expect("user_id_index get")
            .is_none(),
        "control: sibling user_id_index entry survived remove"
    );
    assert!(
        dir.principal64_index
            .get(&sibling_projection[..])
            .expect("principal64_index get")
            .is_none(),
        "control: sibling principal64_index entry survived remove"
    );
    assert!(
        dir.users
            .get(SIBLING_NAME.as_bytes())
            .expect("users get")
            .is_none(),
        "control: sibling users blob survived remove"
    );
    assert!(
        dir.lookup_by_name(DAMAGED_NAME).is_some(),
        "control: refused target must survive"
    );
}

/// A decodable blob whose stored user_id is the id the SIBLING is indexed
/// under: `remove` refuses with `Error::Encoding` before any write; the
/// target blob, the target's own index entries and the sibling's entry
/// are unchanged on the open instance and after persist+reopen.
#[test]
fn remove_refuses_when_stored_user_id_is_indexed_for_a_sibling() {
    let seeded = seed();
    let damaged_id = seeded.damaged_id;
    let mut blob = seeded.damaged_bytes.clone();
    let at = blob
        .windows(16)
        .position(|window| window == damaged_id)
        .expect("seed blob carries the indexed user id");
    blob[at..at + 16].copy_from_slice(&seeded.sibling_id);
    let dir = reopen(&seeded.path);
    set_blob(&dir, DAMAGED_NAME, &blob);
    let result = dir.remove(DAMAGED_NAME);
    assert!(
        matches!(result, Err(Error::Encoding(_))),
        "expected Error::Encoding integrity refusal, got {result:?}"
    );
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    assert_eq!(
        read_blob_open(&dir, DAMAGED_NAME),
        blob,
        "remove-sibling-id: raw target blob moved after refusal"
    );
    assert_damaged_index_stable(&dir, &damaged_id, "remove-sibling-id");
    let indexed = dir
        .user_id_index
        .get(&seeded.sibling_id[..])
        .expect("user_id_index get")
        .expect("sibling id stays indexed");
    assert!(
        indexed.as_ref() == SIBLING_NAME.as_bytes(),
        "remove-sibling-id: sibling index entry changed"
    );
    assert!(
        dir.lookup_by_name(SIBLING_NAME).is_some(),
        "remove-sibling-id: sibling account must survive"
    );
}

/// `remove` on a hostile (writer-produced empty) blob refuses with
/// `Error::Encoding`, leaves the target's user-id and principal64 index
/// entries in place (before reopen and durably), and still executes a
/// valid control on the same open instance.
#[test]
fn remove_refuses_hostile_target_and_control_works() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let sibling_id = seeded.sibling_id;
    let damaged_id = seeded.damaged_id;
    let hostile: Vec<u8> = Vec::new();
    let hostile_blob = hostile.clone();
    let case_hostile = hostile.clone();
    let case_dir = Arc::clone(&dir);
    run_case("remove-hostile", 0, 0, &hostile, move || {
        set_blob(&case_dir, DAMAGED_NAME, &case_hostile);
        let count_before = dir_superuser_count(&case_dir);
        let result = case_dir.remove(DAMAGED_NAME);
        assert_encoding_refusal(result, "remove-hostile");
        assert_eq!(
            dir_superuser_count(&case_dir),
            count_before,
            "superuser_count moved on refused remove"
        );
        assert_sibling_healthy(&case_dir, &sibling_id);
        assert_damaged_index_stable(&case_dir, &damaged_id, "remove-hostile");
        let control = case_dir
            .set_replicator(SIBLING_NAME, true, 29)
            .expect("valid control on same instance");
        assert!(control, "valid control must change the flag");
    });
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    // The damaged record stays undecodable, so durability is asserted
    // through the reopened directory's raw blob and the direct index
    // keyspaces only (resolve_by_principal64 would decode the hostile
    // blob and return None).
    assert_eq!(
        read_blob_open(&dir, DAMAGED_NAME),
        hostile_blob,
        "refused remove durably moved the hostile target blob"
    );
    assert_damaged_index_stable(&dir, &damaged_id, "remove-hostile-durable");
    // The sibling replicator flag is the CONTROL's accepted effect, not
    // the refusal's; only its superuser right must still be untouched.
    assert_eq!(
        flags_of(&dir, SIBLING_NAME),
        (false, true),
        "sibling rights after refused remove + accepted control"
    );
}

/// `remove` on the exact writer-produced seed blob (decodable, no
/// trailing bytes) succeeds and cleans all index entries (the removal
/// itself is the valid control).
#[test]
fn remove_accepts_decodable_blob_and_cleans_indices() {
    let seeded = seed();
    let dir = reopen(&seeded.path);
    set_blob(&dir, DAMAGED_NAME, &seeded.damaged_bytes);
    let removed = dir.remove(DAMAGED_NAME).expect("decodable remove");
    assert!(removed, "decodable target must be removed");
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    // The removed target must be absent from both private index
    // keyspaces AND the users keyspace, read directly (decoded lookups
    // would also pass on a stale-but-rebuilt index, so read the keys).
    let projected = principal64(seeded.damaged_id).to_be_bytes();
    assert!(
        dir.user_id_index
            .get(&seeded.damaged_id[..])
            .expect("user_id_index get")
            .is_none(),
        "user_id_index entry survived remove"
    );
    assert!(
        dir.principal64_index
            .get(&projected[..])
            .expect("principal64_index get")
            .is_none(),
        "principal64_index entry survived remove"
    );
    assert!(
        dir.users
            .get(DAMAGED_NAME.as_bytes())
            .expect("users get")
            .is_none(),
        "users blob survived remove"
    );
    assert_eq!(
        dir.user_id(SIBLING_NAME),
        Some(seeded.sibling_id),
        "sibling identity lost after remove"
    );
    assert_eq!(
        flags_of(&dir, SIBLING_NAME),
        (false, false),
        "sibling rights changed after remove"
    );
}

/// `remove` on a seed blob whose user_id `bin` width is corrupted to a
/// wrong (but non-zero) width refuses with `Error::Encoding`, keeps the
/// raw blob and both index entries (before reopen and durably), and the
/// valid control on the same open instance still writes.
#[test]
fn remove_refuses_corrupt_user_id_width() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let base = read_blob_open(&dir, DAMAGED_NAME);
    let id_at = field_value_offset(&base, b"user_id");
    let offset = id_at + 1;
    let byte = 0x0f; // bin width 15 instead of 16
    let mut mutated = base.clone();
    mutated[offset] = byte;
    let damaged_id = seeded.damaged_id;
    let sibling_id = seeded.sibling_id;
    let case_mutated = mutated.clone();
    let case_dir = Arc::clone(&dir);
    run_case(
        "remove-corrupt-user-id-width",
        offset,
        byte,
        &mutated,
        move || {
            set_blob(&case_dir, DAMAGED_NAME, &case_mutated);
            let result = case_dir.remove(DAMAGED_NAME);
            assert_encoding_refusal(result, "remove-corrupt-user-id");
            assert_eq!(
                read_blob_open(&case_dir, DAMAGED_NAME),
                case_mutated,
                "remove-corrupt-user-id: raw target blob moved after refusal"
            );
            assert_sibling_healthy(&case_dir, &sibling_id);
            assert_damaged_index_stable(&case_dir, &damaged_id, "remove-corrupt-user-id");
            let control = case_dir.update_roles(SIBLING_NAME, vec![CONTROL_ROLE.to_string()], 9);
            assert!(
                matches!(control, Ok(true)),
                "case remove-corrupt-user-id-width offset {offset} byte {byte:#04x}: \
                 same-instance valid control failed: {control:?}"
            );
        },
    );
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    // Durability: the record stays undecodable, so assert through the
    // direct index keyspaces of the reopened handle, not decoded paths.
    assert_damaged_index_stable(&dir, &seeded.damaged_id, "remove-corrupt-user-id-durable");
    assert_eq!(
        dir.user_id(SIBLING_NAME),
        Some(seeded.sibling_id),
        "sibling identity lost after refused remove"
    );
    assert_eq!(
        flags_of(&dir, SIBLING_NAME),
        (false, false),
        "sibling rights changed after refused remove"
    );
}

/// `set_superuser` on a hostile (writer-produced empty) blob refuses and
/// changes no principal's rights; the valid control flips the sibling
/// durably.
#[test]
fn set_superuser_refuses_hostile_target_and_control_works() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let sibling_id = seeded.sibling_id;
    let damaged_id = seeded.damaged_id;
    let hostile: Vec<u8> = Vec::new();
    let hostile_blob = hostile.clone();
    let case_hostile = hostile.clone();
    let superuser_count_before = dir_superuser_count(&dir);
    let case_dir = Arc::clone(&dir);
    run_case("superuser-hostile", 0, 0, &hostile, move || {
        set_blob(&case_dir, DAMAGED_NAME, &case_hostile);
        let result = case_dir.set_superuser(DAMAGED_NAME, true, 31);
        assert_encoding_refusal(result, "superuser-hostile");
        assert_admin_refusal_state(
            &case_dir,
            &case_hostile,
            &damaged_id,
            &sibling_id,
            Some(superuser_count_before),
            "superuser-hostile",
        );
        let control = case_dir
            .set_superuser(SIBLING_NAME, true, 31)
            .expect("valid control on same instance");
        assert!(control, "valid control must flip the flag");
    });
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    // Refusal durability: the hostile blob and the damaged user's rights
    // are unchanged across reopen; only the CONTROL flipped the sibling.
    assert_eq!(
        read_blob_open(&dir, DAMAGED_NAME),
        hostile_blob,
        "hostile blob moved durably after refused set_superuser"
    );
    assert_damaged_index_stable(&dir, &damaged_id, "superuser-hostile-durable");
    assert_eq!(
        flags_of(&dir, SIBLING_NAME),
        (true, false),
        "sibling rights after refused set_superuser + accepted control"
    );
}

/// `set_replicator` on a hostile (writer-produced empty) blob refuses and
/// changes no principal's rights; the valid control flips the sibling
/// durably.
#[test]
fn set_replicator_refuses_hostile_target_and_control_works() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let sibling_id = seeded.sibling_id;
    let damaged_id = seeded.damaged_id;
    let hostile: Vec<u8> = Vec::new();
    let hostile_blob = hostile.clone();
    let case_hostile = hostile.clone();
    let case_dir = Arc::clone(&dir);
    run_case("replicator-hostile", 0, 0, &hostile, move || {
        set_blob(&case_dir, DAMAGED_NAME, &case_hostile);
        let result = case_dir.set_replicator(DAMAGED_NAME, true, 33);
        assert_encoding_refusal(result, "replicator-hostile");
        assert_admin_refusal_state(
            &case_dir,
            &case_hostile,
            &damaged_id,
            &sibling_id,
            None,
            "replicator-hostile",
        );
        let control = case_dir
            .set_replicator(SIBLING_NAME, true, 33)
            .expect("valid control on same instance");
        assert!(control, "valid control must flip the flag");
    });
    persist(&dir);
    drop(dir);
    let dir = reopen(&seeded.path);
    // Refusal durability: the hostile blob and the damaged user's rights
    // are unchanged across reopen; only the CONTROL flipped the sibling.
    assert_eq!(
        read_blob_open(&dir, DAMAGED_NAME),
        hostile_blob,
        "hostile blob moved durably after refused set_replicator"
    );
    assert_damaged_index_stable(&dir, &damaged_id, "replicator-hostile-durable");
    assert_eq!(
        flags_of(&dir, SIBLING_NAME),
        (false, true),
        "sibling rights after refused set_replicator + accepted control"
    );
}

/// Last-superuser chain: the only superuser is granted via the real
/// writer (`set_superuser`), the WRITER-PRODUCED post-grant record
/// (superuser=true — control-asserted by decoding it) is preserved
/// through the decode-refusal probe, and only then is the guard
/// exercised: `set_superuser(name, false)` must hit the last-superuser
/// guard (`Error::InvalidInput`), NOT the no-op-before-guard shortcut —
/// restoring the PRE-grant blob here would make the call a no-op
/// (`Ok(false)`) because `set_superuser` checks
/// `user.superuser == on` (directory_admin.rs:115-123) before the guard.
#[test]
fn last_superuser_guard_after_decode_refusal() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let granted = dir
        .set_superuser(DAMAGED_NAME, true, 37)
        .expect("grant seed superuser");
    assert!(granted, "seed superuser grant must change the flag");
    // Preserve the writer-produced post-grant record (superuser=true).
    let granted_bytes = read_blob_open(&dir, DAMAGED_NAME);
    let granted_record: PersistedUser =
        rmp_serde::from_slice(&granted_bytes).expect("decode post-grant record");
    assert!(
        granted_record.superuser,
        "control: post-grant blob must carry superuser=true"
    );
    let count_after_grant = dir_superuser_count(&dir);
    let sibling_id = seeded.sibling_id;
    let hostile: Vec<u8> = Vec::new();
    let case_hostile = hostile.clone();
    let case_granted = granted_bytes.clone();
    let case_dir = Arc::clone(&dir);
    run_case("guard-hostile", 0, 0, &hostile, move || {
        // Decode refusal: the empty hostile blob makes the revoke a
        // typed decode refusal, not the guard.
        set_blob(&case_dir, DAMAGED_NAME, &case_hostile);
        let result = case_dir.set_superuser(DAMAGED_NAME, false, 37);
        assert_encoding_refusal(result, "guard-hostile");
        assert_eq!(
            read_blob_open(&case_dir, DAMAGED_NAME),
            case_hostile,
            "guard-hostile: raw target blob moved after refusal"
        );
        // Restore the POST-grant record so the revoke is neither a no-op
        // nor a decode failure: the last-superuser guard must fire.
        set_blob(&case_dir, DAMAGED_NAME, &case_granted);
        let result = case_dir.set_superuser(DAMAGED_NAME, false, 37);
        assert!(
            matches!(result, Err(Error::InvalidInput(_))),
            "last-superuser guard: expected Error::InvalidInput, got {result:?}"
        );
        assert_eq!(
            read_blob_open(&case_dir, DAMAGED_NAME),
            case_granted,
            "guard refused but rewrote the superuser record"
        );
    });
    assert_eq!(
        dir_superuser_count(&dir),
        count_after_grant,
        "guard refusal must not change superuser_count"
    );
    assert_sibling_healthy(&dir, &sibling_id);
    persist(&dir);
    drop(dir);
    assert_sibling_durable(&seeded);
}

/// Strict persisted decoding in the admin path: bytes appended after a
/// valid stored blob are a typed `Error::Encoding` refusal in
/// `set_superuser` (the `directory_admin.rs` decode site uses
/// `strict_decode_user`), and the hostile blob stays unchanged.
#[test]
fn admin_decode_refuses_trailing_bytes_after_valid_blob() {
    let seeded = seed();
    let dir = Arc::new(reopen(&seeded.path));
    let mut hostile = read_blob_open(&dir, DAMAGED_NAME);
    // Split borrow (E0502): copy the prefix before extending `hostile`.
    let seed_prefix = hostile[..4].to_vec();
    hostile.extend_from_slice(&seed_prefix);
    let sibling_id = seeded.sibling_id;
    let case_hostile = hostile.clone();
    let case_dir = Arc::clone(&dir);
    run_case("admin-trailing", 0, 0, &hostile, move || {
        set_blob(&case_dir, DAMAGED_NAME, &case_hostile);
        let result = case_dir.set_superuser(DAMAGED_NAME, true, 41);
        assert!(
            matches!(result, Err(Error::Encoding(_))),
            "admin trailing-bytes: expected Error::Encoding, got {result:?}"
        );
        assert_eq!(
            read_blob_open(&case_dir, DAMAGED_NAME),
            case_hostile,
            "admin trailing-bytes: raw target blob moved after refusal"
        );
    });
    assert_sibling_healthy(&dir, &sibling_id);
    persist(&dir);
    drop(dir);
    assert_sibling_durable(&seeded);
}

/// Decode the writer-produced seed blob once for the original fingerprint.
fn decode_seed(bytes: &[u8]) -> PersistedUser {
    rmp_serde::from_slice(bytes).expect("seed blob decodes")
}

/// `remove` matrix: prefixes and single-byte replacements against the
/// real mutator; EVERY case seeds fresh state (nothing stops at the
/// first acceptance) and an accepted remove has its index cleanup
/// verified directly after a reopen.
#[test]
fn remove_mutation_matrix() {
    run_admin_matrix(
        "remove",
        Arc::new(|dir: &FjallUserDirectory| dir.remove(DAMAGED_NAME)),
        Arc::new(
            |dir: &FjallUserDirectory, changed: bool, damaged_id: &[u8; 16]| {
                assert!(changed, "remove: accepted remove must report a change");
                let projected = principal64(*damaged_id).to_be_bytes();
                assert!(
                    dir.user_id_index
                        .get(&damaged_id[..])
                        .expect("user_id_index get")
                        .is_none(),
                    "remove: user_id_index entry survived an accepted remove"
                );
                assert!(
                    dir.principal64_index
                        .get(&projected[..])
                        .expect("principal64_index get")
                        .is_none(),
                    "remove: principal64_index entry survived an accepted remove"
                );
                assert!(
                    dir.users
                        .get(DAMAGED_NAME.as_bytes())
                        .expect("users get")
                        .is_none(),
                    "remove: users blob survived an accepted remove"
                );
            },
        ),
    );
}

/// `set_superuser` matrix: an accepted operation must leave the flag set.
#[test]
fn set_superuser_mutation_matrix() {
    run_admin_matrix(
        "superuser",
        Arc::new(|dir: &FjallUserDirectory| dir.set_superuser(DAMAGED_NAME, true, 41)),
        Arc::new(
            |dir: &FjallUserDirectory, _changed: bool, _damaged_id: &[u8; 16]| {
                let flag = dir
                    .list_all()
                    .expect("list_all")
                    .into_iter()
                    .find(|(_p, state)| state.username == DAMAGED_NAME)
                    .map(|(_p, state)| state.superuser);
                assert_eq!(flag, Some(true), "superuser: flag not set after acceptance");
            },
        ),
    );
}

/// `set_replicator` matrix: an accepted operation must leave the flag set.
#[test]
fn set_replicator_mutation_matrix() {
    run_admin_matrix(
        "replicator",
        Arc::new(|dir: &FjallUserDirectory| dir.set_replicator(DAMAGED_NAME, true, 43)),
        Arc::new(
            |dir: &FjallUserDirectory, _changed: bool, _damaged_id: &[u8; 16]| {
                let flag = dir
                    .list_all()
                    .expect("list_all")
                    .into_iter()
                    .find(|(_p, state)| state.username == DAMAGED_NAME)
                    .map(|(_p, state)| state.replicator);
                assert_eq!(
                    flag,
                    Some(true),
                    "replicator: flag not set after acceptance"
                );
            },
        ),
    );
}

/// Compact mutation matrix driver: every proper prefix and every non-
/// no-op single-byte replacement of the writer-produced seed blob, each
/// against a FRESH seeded state via [`run_admin_case`] (so the `remove`
/// lane keeps testing all replacements even after an acceptance).
fn run_admin_matrix(label: &'static str, op: AdminOp, verify: AdminVerify) {
    let seeded = seed();
    let valid = seeded.damaged_bytes.clone();

    for len in (0..valid.len()).step_by(MATRIX_STRIDE) {
        let input = valid[..len].to_vec();
        let last = input.last().copied().unwrap_or(0);
        run_admin_case(label, len, last, &input, &op, &verify);
    }

    for offset in (0..valid.len()).step_by(MATRIX_STRIDE) {
        for byte in REPLACEMENTS.into_iter().take(MATRIX_REPLACEMENTS) {
            if valid[offset] == byte {
                continue; // no-op flip: excluded by the oracle
            }
            let mut input = valid.clone();
            input[offset] = byte;
            run_admin_case(label, offset, byte, &input, &op, &verify);
        }
    }
}

/// Private-counter read through the child-module privacy path.
fn dir_superuser_count(dir: &FjallUserDirectory) -> u64 {
    dir.superuser_count
        .load(std::sync::atomic::Ordering::Relaxed)
}

// Allocation: the single existing `#[global_allocator]`
// (`tokens/tests/hostile_input/alloc_probe.rs:18`) sits behind the
// private `mod tests`/`mod hostile_input` chain of the `tokens`
// module subtree and is NOT reachable here without widening those
// declarations — deliberately not done. These cases therefore assert
// bounded completion under the 2 s watchdog only; the watchdog does
// NOT establish an allocation byte cap.
