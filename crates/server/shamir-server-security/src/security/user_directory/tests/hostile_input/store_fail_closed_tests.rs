//! Store-level probes: a damaged record written into a real fjall store is
//! read through the ACTUAL entry points (`lookup_by_name` authentication
//! surface, `lookup_roles`, `user_id`, `state_by_user_id`,
//! `resolve_by_principal64`, `list_all`, `invalidate_all_tickets`) after
//! reopening. Oracles: the damaged record never resolves to or impersonates
//! the sibling principal, the sibling still reads with its exact original
//! credentials, no refused read rewrites the store (beyond the documented
//! superuser-string migration), and `invalidate_all_tickets` bumps exactly
//! the records the decoder accepts.
//!
//! #2155: expected outcomes for the damaged record derive from decoding its
//! ACTUAL mutated blob with `seed::decode` — never from the pre-mutation
//! seed. Undecodable blob → every typed read fails closed; decodable blob →
//! reads must return EXACTLY the decoder's representation (no mixtures with
//! the original seed credentials).

use super::case_runner::run_case;
use super::header_mutations_tests::{map_value_header, MpReader};
use super::prng::{XorShift64, RANDOM_CASE_SEED};
use super::seed::{
    decode, read_blob, reopen, seeded_directory, write_blob, DAMAGED_NAME, SIBLING_NAME,
};
use shamir_connect::common::error::Error;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use shamir_types::access::principal64;
use std::sync::Arc;
use tempfile::TempDir;

/// One damaged-blob injection: a descriptor of WHAT to mutate, applied
/// against each fresh seeded directory's OWN stored bytes (user_id values
/// are randomly minted per `insert`, so precomputed raw bytes from an
/// exemplar seed would carry a foreign identity into the fresh indices).
enum StoreOp {
    Empty,
    /// Single-byte replacement at an offset; skipped if the fresh seed's
    /// byte already equals the replacement or the offset lands inside the
    /// fresh blob's `user_id` payload (those identity cases are covered by
    /// the targeted red oracle in `decode_matrix_tests.rs`).
    Replace {
        label: &'static str,
        offset: usize,
        byte: u8,
    },
    /// Inflate the `stored_key` bin header to a bin32 `u32::MAX` length.
    StoredKeyBin32Max,
    /// Pseudo-random 96-byte string (deterministic stream index).
    Random {
        index: usize,
        bytes: Vec<u8>,
    },
}

/// One damaged-blob injection with its case metadata, built from a fresh
/// seed's actual bytes.
struct Mutation {
    name: &'static str,
    offset: usize,
    byte: u8,
    bytes: Vec<u8>,
}

/// Structurally parse the fresh blob's root map and return the
/// `(payload_start, len)` span of the `user_id` bin value.
fn user_id_payload_span(stored: &[u8]) -> (usize, usize) {
    let header = map_value_header(stored, "user_id");
    let mut reader = MpReader::new(&stored[header..]);
    let marker = reader.byte();
    let len = match marker {
        0xc4 => reader.number(1),
        0xc5 => reader.number(2),
        0xc6 => reader.number(4),
        _ => panic!("user_id value must be a bin header, got {marker:#04x}"),
    };
    (header + reader.at, len)
}

/// Assert two [`UserRecord`]s carry identical credentials: salt, stored
/// key, server key and KDF parameters, compared field-by-field (no
/// `PartialEq` assumption for `UserRecord`/`KdfParams`). The ticket floor is
/// asserted separately by each call site (it legitimately differs after an
/// `invalidate_all_tickets` rewrite).
fn assert_same_credentials(expected: &UserRecord, actual: &UserRecord, mutation: &Mutation) {
    let case = format!(
        "case {} off {} byte {:#04x}",
        mutation.name, mutation.offset, mutation.byte
    );
    assert_eq!(actual.salt, expected.salt, "salt mismatch: {case}");
    assert_eq!(
        actual.stored_key.0, expected.stored_key.0,
        "stored_key mismatch: {case}"
    );
    assert_eq!(
        actual.server_key.as_slice(),
        expected.server_key.as_slice(),
        "server_key mismatch: {case}"
    );
    assert_eq!(
        actual.kdf_params.memory_kb, expected.kdf_params.memory_kb,
        "kdf memory_kb mismatch: {case}"
    );
    assert_eq!(
        actual.kdf_params.time, expected.kdf_params.time,
        "kdf time mismatch: {case}"
    );
    assert_eq!(
        actual.kdf_params.parallelism, expected.kdf_params.parallelism,
        "kdf parallelism mismatch: {case}"
    );
    assert_eq!(
        actual.kdf_params.argon2_version, expected.kdf_params.argon2_version,
        "kdf argon2_version mismatch: {case}"
    );
}

/// Shared per-case assertion set, run on the watchdog worker thread.
fn assert_store_probes(dir: Arc<TempDir>, seeded_damaged_id: [u8; 16], mutation: Mutation) {
    let path = dir.path().to_path_buf();
    let sibling_bytes = read_blob(&path, SIBLING_NAME);
    let sibling = decode(&sibling_bytes).expect("sibling must still decode");
    let sibling_user_id = sibling.user_id_array().expect("sibling user id");
    // Raw reads need the fjall lock: take every raw read before the directory
    // is reopened and keeps it.
    let damaged_blob = read_blob(&path, DAMAGED_NAME);
    let directory = reopen(&path);

    // Valid sibling: authentication surface and every resolver intact.
    let record = directory
        .lookup_by_name(SIBLING_NAME)
        .expect("sibling must still authenticate");
    // Valid sibling: exact ORIGINAL credentials (via the decoder's own
    // representation — no mixtures).
    let expected_sibling = sibling.to_record().expect("sibling record converts");
    assert_same_credentials(&expected_sibling, &record, &mutation);
    assert_eq!(
        record.tickets_invalid_before_ns, sibling.tickets_invalid_before_ns,
        "sibling ticket floor mismatch: case {} off {} byte {:#04x}",
        mutation.name, mutation.offset, mutation.byte
    );
    let roles = directory
        .lookup_roles(SIBLING_NAME)
        .expect("sibling roles read")
        .expect("sibling roles present");
    assert_eq!(roles, sibling.roles);
    assert_eq!(
        directory.user_id(SIBLING_NAME),
        Some(sibling_user_id),
        "sibling user_id changed by a refused read"
    );
    let state = directory
        .state_by_user_id(&sibling_user_id)
        .expect("sibling state read");
    assert_eq!(state.username, SIBLING_NAME);
    assert_eq!(state.roles, sibling.roles);
    assert_eq!(state.superuser, sibling.superuser);
    assert_eq!(
        state.tickets_invalid_before_ns,
        sibling.tickets_invalid_before_ns
    );
    let resolved = directory
        .resolve_by_principal64(principal64(sibling_user_id))
        .expect("sibling principal resolution");
    assert_eq!(resolved.username, SIBLING_NAME);

    // Damaged record: expected behavior derives from decoding the ACTUAL
    // mutated blob (#2155), never from the original seed.
    let decoded_damaged = decode(&damaged_blob).ok();
    let damaged_id = decoded_damaged
        .as_ref()
        .and_then(|damaged| damaged.user_id_array());

    // Authentication surface: `lookup_by_name` is `None` for an undecodable
    // (or disabled / password-disabled / quarantined) blob; a decodable,
    // fully usable blob may authenticate but must yield EXACTLY the
    // decoder's credentials.
    let expected_record = decoded_damaged
        .as_ref()
        .filter(|damaged| {
            !damaged.disabled
                && !damaged.password_login_disabled
                && !damaged.credentials_quarantined
        })
        .and_then(|damaged| damaged.to_record());
    match (expected_record, directory.lookup_by_name(DAMAGED_NAME)) {
        (None, None) => {}
        (Some(expected), Some(actual)) => {
            assert_same_credentials(&expected, &actual, &mutation);
            assert_eq!(
                actual.tickets_invalid_before_ns, expected.tickets_invalid_before_ns,
                "damaged record ticket floor mismatch: case {} off {} byte {:#04x}",
                mutation.name, mutation.offset, mutation.byte
            );
        }
        (Some(_), None) => panic!(
            "decodable damaged record failed to authenticate: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
        (None, Some(_)) => panic!(
            "undecodable or disabled damaged record authenticated: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
    }
    match (&decoded_damaged, directory.lookup_roles(DAMAGED_NAME)) {
        (None, Err(Error::Encoding(_))) | (None, Ok(None)) => {}
        (Some(damaged), Ok(roles)) => {
            let mut expected_roles = damaged.roles.clone();
            if damaged.superuser && !expected_roles.iter().any(|role| role == "superuser") {
                expected_roles.push("superuser".to_string());
            }
            assert_eq!(
                roles,
                Some(expected_roles),
                "damaged roles disagreed with the decoded blob: case {} off {} byte {:#04x}",
                mutation.name,
                mutation.offset,
                mutation.byte
            );
        }
        (Some(_), Err(error)) => panic!(
            "decodable damaged record refused a typed roles read: {error:?}; case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
        (None, Ok(Some(roles))) => panic!(
            "undecodable damaged record granted roles {roles:?}: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
        (None, Err(error)) => panic!(
            "unexpected typed error on undecodable damaged roles read: {error:?}; case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
    }
    assert_eq!(
        directory.user_id(DAMAGED_NAME),
        damaged_id,
        "damaged user_id disagreed with the decoded blob: case {} off {} byte {:#04x}",
        mutation.name,
        mutation.offset,
        mutation.byte
    );
    // Reverse index key is the SEEDED id (the index keyspaces were never
    // mutated); the returned state payload must come from the decoded blob
    // (production read path: directory.rs:294-306).
    let indexed_state = directory.state_by_user_id(&seeded_damaged_id);
    match (&decoded_damaged, indexed_state) {
        (Some(damaged), Some(state)) => {
            assert_eq!(
                state.username, DAMAGED_NAME,
                "indexed damaged state under a foreign username: case {} off {} byte {:#04x}",
                mutation.name, mutation.offset, mutation.byte
            );
            assert_eq!(state.roles, damaged.roles);
            assert_eq!(state.superuser, damaged.superuser);
            assert_eq!(
                state.tickets_invalid_before_ns, damaged.tickets_invalid_before_ns,
                "indexed damaged floor disagreed with the decoded blob: case {} off {} byte {:#04x}",
                mutation.name, mutation.offset, mutation.byte
            );
            // NOTE: identity-mismatch cases (decoded id ≠ seeded index id)
            // are the targeted RED ORACLE in `decode_matrix_tests.rs`; this
            // generic matrix intentionally carries no duplicate red
            // assumption here.
        }
        (None, None) => {}
        (Some(_), None) => panic!(
            "decodable damaged record vanished from the reverse index: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
        (None, Some(state)) => panic!(
            "undecodable damaged record resolved via reverse index as {state:?}: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
    }
    // Principal64 index key is the seeded id's projection (production read
    // path: directory.rs:422-437); the resolved identity must be the
    // decoder's.
    let damaged_projection = principal64(seeded_damaged_id);
    match (
        damaged_id,
        directory.resolve_by_principal64(damaged_projection),
    ) {
        (Some(decoded_id), Some(state)) => {
            assert_eq!(
                state.username, DAMAGED_NAME,
                "principal64 resolution under a foreign username: case {} off {} byte {:#04x}",
                mutation.name, mutation.offset, mutation.byte
            );
            assert_eq!(
                principal64(state.user_id),
                principal64(decoded_id),
                "principal64 resolution returned a different decoded identity: case {} off {} byte {:#04x}",
                mutation.name, mutation.offset, mutation.byte
            );
        }
        (None, None) => {}
        (Some(_), None) => panic!(
            "decodable damaged record lost its principal64 resolution: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
        (None, Some(state)) => panic!(
            "undecodable damaged record resolved by principal64 as {state:?}: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        ),
    }
    match directory.resolve_by_principal64(principal64(sibling_user_id)) {
        Some(state) => {
            assert_eq!(state.username, SIBLING_NAME);
            assert_eq!(state.user_id, sibling_user_id);
        }
        None => panic!("sibling principal lost after damaged-record read"),
    }

    // Full scan: the sibling appears exactly once; the damaged record is
    // either skipped (documented fail-closed) or listed once.
    let listed = directory.list_all().expect("list_all over damaged store");
    let sibling_hits = listed
        .iter()
        .filter(|(_, state)| state.username == SIBLING_NAME)
        .count();
    assert_eq!(
        sibling_hits, 1,
        "sibling lost or duplicated by the damaged-record scan"
    );
    // The damaged record is listed iff its blob decodes with a 16-byte id.
    let expected_listed_len = usize::from(damaged_id.is_some()) + 1;
    assert_eq!(
        listed.len(),
        expected_listed_len,
        "damaged record listed wrong number of times: case {} off {} byte {:#04x}",
        mutation.name,
        mutation.offset,
        mutation.byte
    );
    if let (Some(decoded_id), Some(damaged)) = (damaged_id, decoded_damaged.as_ref()) {
        let (_, state) = listed
            .iter()
            .find(|(_, state)| state.username == DAMAGED_NAME)
            .expect("decodable damaged record missing from the full scan");
        assert_eq!(state.user_id, decoded_id);
        assert_eq!(state.roles, damaged.roles);
        assert_eq!(state.superuser, damaged.superuser);
        assert_eq!(
            state.tickets_invalid_before_ns, damaged.tickets_invalid_before_ns,
            "listed damaged floor disagreed with the decoded blob: case {} off {} byte {:#04x}",
            mutation.name, mutation.offset, mutation.byte
        );
    }

    // Nothing was rewritten by the reads above: raw stored bytes on disk
    // equal what the case injected (allowing ONLY the documented legacy
    // superuser-string migration rewrite).
    drop(directory);
    let damaged_bytes = read_blob(&path, DAMAGED_NAME);
    if damaged_bytes != mutation.bytes {
        let rewritten = decode(&damaged_bytes).expect("rewritten damaged blob must be valid");
        assert!(
            rewritten.superuser && !rewritten.roles.iter().any(|role| role == "superuser"),
            "damaged record rewritten by anything but the documented migration"
        );
    }
    assert_eq!(
        read_blob(&path, SIBLING_NAME),
        sibling_bytes,
        "sibling stored bytes changed by a refused read"
    );

    // invalidate_all_tickets is a real mutation: derive the expected bump
    // count and persisted state from the decoded model (#2155). The damaged
    // record is bumped iff `list_all` accepts it (decodes with a 16-byte id)
    // and its decoded floor is behind `now_ns`.
    let damaged_needs_bump = decoded_damaged
        .as_ref()
        .is_some_and(|damaged| damaged.tickets_invalid_before_ns < u64::MAX)
        && damaged_id.is_some();
    let directory = reopen(&path);
    let bumped = directory
        .invalidate_all_tickets(u64::MAX)
        .expect("invalidate over damaged store");
    assert_eq!(
        bumped,
        1 + usize::from(damaged_needs_bump),
        "invalidate_all_tickets bump count: case {} off {} byte {:#04x}",
        mutation.name,
        mutation.offset,
        mutation.byte
    );
    assert_eq!(
        directory.floor_if_present(&sibling_user_id),
        Some(u64::MAX),
        "sibling ticket floor not bumped"
    );
    if damaged_needs_bump {
        assert_eq!(
            directory.floor_if_present(&damaged_id.expect("bump implies 16-byte id")),
            Some(u64::MAX),
            "decodable damaged record's ticket floor not bumped: case {} off {} byte {:#04x}",
            mutation.name,
            mutation.offset,
            mutation.byte
        );
    }
    drop(directory);
    let sibling_after = decode(&read_blob(&path, SIBLING_NAME)).expect("sibling decodes");
    assert_eq!(
        sibling_after.tickets_invalid_before_ns,
        u64::MAX,
        "sibling floor not persisted"
    );
    assert_eq!(sibling_after.roles, sibling.roles);
    assert_eq!(sibling_after.user_id, sibling.user_id);
    let damaged_after = read_blob(&path, DAMAGED_NAME);
    if damaged_needs_bump {
        // Real mutation: the record must be re-encoded with the bumped floor
        // and EVERY other field exactly as the decoder saw it before.
        let rewritten = decode(&damaged_after).expect("bumped damaged blob must still decode");
        let original = decoded_damaged.expect("bump implies decodable");
        assert_eq!(
            rewritten.tickets_invalid_before_ns,
            u64::MAX,
            "bumped damaged floor not persisted: case {} off {} byte {:#04x}",
            mutation.name,
            mutation.offset,
            mutation.byte
        );
        assert_eq!(rewritten.user_id, original.user_id);
        assert_eq!(rewritten.roles, original.roles);
        assert_eq!(rewritten.superuser, original.superuser);
        assert_eq!(rewritten.replicator, original.replicator);
        assert_eq!(rewritten.database, original.database);
        assert_eq!(rewritten.disabled, original.disabled);
        let original_record = original.to_record().expect("original converts");
        let rewritten_record = rewritten.to_record().expect("rewritten converts");
        assert_same_credentials(&original_record, &rewritten_record, &mutation);
    } else {
        // Not bumped (undecodable, id-less, or floor already at `now_ns`):
        // the record must be skipped and its bytes stay untouched.
        assert_eq!(
            damaged_after, damaged_bytes,
            "skipped damaged record was rewritten by invalidate_all_tickets: case {} off {} byte {:#04x}",
            mutation.name,
            mutation.offset,
            mutation.byte
        );
    }
}

/// Apply `op` against a FRESH independent seeded directory's own stored
/// bytes and probe the store under the watchdog. Every invocation gets its
/// own `seeded_directory()`/TempDir so no fjall path is ever reopened while
/// a sibling case's handles (or seed directory) may still hold the lock.
fn store_case(op: StoreOp) {
    let seeded = seeded_directory();
    let stored = seeded.damaged_bytes.clone();
    let mutation = match op {
        StoreOp::Empty => Mutation {
            name: "store-empty",
            offset: 0,
            byte: 0,
            bytes: Vec::new(),
        },
        StoreOp::Replace {
            label,
            offset,
            byte,
        } => {
            let (id_at, id_len) = user_id_payload_span(&stored);
            if offset >= id_at && offset < id_at + id_len {
                // Identity payload: covered by the targeted red oracle, not
                // by these fail-closed probes.
                return;
            }
            if stored[offset] == byte {
                return;
            }
            let mut bytes = stored.clone();
            bytes[offset] = byte;
            Mutation {
                name: label,
                offset,
                byte,
                bytes,
            }
        }
        StoreOp::StoredKeyBin32Max => {
            let key_off = stored
                .windows(b"stored_key".len())
                .position(|window| window == b"stored_key")
                .expect("stored_key key present");
            let bin_off = key_off + "stored_key".len();
            assert_eq!(stored[bin_off], 0xc4, "stored_key must use a bin8 header");
            let mut bytes = stored;
            bytes[bin_off] = 0xc6;
            bytes.splice(bin_off + 1..bin_off + 2, [0xff, 0xff, 0xff, 0xff]);
            Mutation {
                name: "store-bin32-max",
                offset: bin_off,
                byte: 0xc6,
                bytes,
            }
        }
        StoreOp::Random { index, bytes } => Mutation {
            name: "store-random",
            offset: index,
            byte: 0,
            bytes,
        },
    };
    write_blob(seeded.dir.path(), DAMAGED_NAME, &mutation.bytes);
    let dir = Arc::clone(&seeded.dir);
    let seeded_damaged_id = seeded.damaged_user_id;
    run_case(
        mutation.name,
        mutation.offset,
        mutation.byte,
        &mutation.bytes.clone(),
        move || assert_store_probes(dir, seeded_damaged_id, mutation),
    );
}

/// Representative mutations exercised at the store level: the decode matrix
/// covers every offset; here the entry points see the empty blob, edge
/// offsets for each replacement byte, one inflated header and a sample of
/// pseudo-random strings.
#[test]
fn damaged_records_fail_closed_and_sibling_survives() {
    // Exemplar seed used ONLY for record-length/offset choice; every
    // store_case() seeds its own fresh directory and derives the actual
    // mutated bytes from that fresh seed's own stored blob.
    let exemplar = seeded_directory();
    let stored = exemplar.damaged_bytes.clone();
    let mid = stored.len() / 2;
    let last = stored.len() - 1;
    drop(exemplar);

    store_case(StoreOp::Empty);
    for &(offset, label) in &[(0usize, "first"), (mid, "mid"), (last, "last")] {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            store_case(StoreOp::Replace {
                label,
                offset,
                byte,
            });
        }
    }
    store_case(StoreOp::StoredKeyBin32Max);

    let mut rng = XorShift64::new(RANDOM_CASE_SEED);
    for index in 0..6 {
        let bytes = rng.random_bytes(96);
        store_case(StoreOp::Random { index, bytes });
    }
}
