//! Shared fixture for the directory hostile-update suites: seeds a
//! two-user directory through a CONTROLLED test-only producer (the
//! crate's own `PersistedUser::from_record` encoder + one atomic fjall
//! batch across all three keyspaces) with DETERMINISTIC fixed user ids,
//! captures the raw `users_v1` blobs after dropping the directory handle
//! (fjall handles cannot coexist with a second open), and provides the
//! per-case watchdog, the deterministic PRNG, and direct raw-index
//! durability oracles.

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::user_record::UserRecord;
use shamir_types::access::principal64;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::user_directory::record::{
    PersistedUser, PRINCIPAL64_INDEX_KEYSPACE, USERS_KEYSPACE, USER_ID_INDEX_KEYSPACE,
};
use crate::user_directory::FjallUserDirectory;

/// Username whose persisted blob the mutations damage.
pub(crate) const DAMAGED_NAME: &str = "update-hostile-user";
/// Valid sibling that must survive every refusal unchanged.
pub(crate) const SIBLING_NAME: &str = "update-sibling-user";
/// Watchdog budget per case: a hang detector, not a speed bound. A Windows
/// case opens Fjall stores several times (about 1.2 s on a loaded runner), so
/// it gets a wide budget there.
pub(crate) const WATCHDOG: Duration = Duration::from_secs(if cfg!(windows) { 20 } else { 2 });
/// Hex prefix length in failure messages.
const MAX_HEX_IN_MESSAGE: usize = 128;
/// Decode workers get a large stack for hostile input.
const CASE_THREAD_STACK: usize = 32 * 1024 * 1024;

/// NOTE: a CPU loop that never awaits cannot be preempted by this
/// watchdog; on expiry the coordinating thread fails the test and the
/// stuck worker thread leaks by design.
pub(crate) fn run_case<T, F>(name: &str, offset: usize, byte: u8, input: &[u8], case: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let label = name.to_string();
    let mut hex = hex::encode(&input[..input.len().min(MAX_HEX_IN_MESSAGE)]);
    if input.len() > MAX_HEX_IN_MESSAGE {
        hex.push_str("...(truncated)");
    }
    let (send, receive) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .stack_size(CASE_THREAD_STACK)
        .spawn(move || {
            let _ = send.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)));
        })
        .expect("spawn case thread");
    let outcome = match receive.recv_timeout(WATCHDOG) {
        Ok(Ok(value)) => value,
        Ok(Err(payload)) => panic!(
            "case {label} panicked: {payload:?}; offset {offset} byte {byte:#04x}; \
             input(hex, <=128): {hex}"
        ),
        Err(_) => panic!(
            "watchdog expired after {WATCHDOG:?}: case {label} offset {offset} \
             byte {byte:#04x}; input(hex, <=128): {hex}; a CPU loop that never \
             awaits cannot be preempted by this watchdog"
        ),
    };
    worker.join().expect("case thread finished");
    outcome
}

/// Deterministic xorshift64 PRNG (test-only, fixed seed).
pub(crate) struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    pub(crate) const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub(crate) fn random_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for chunk in out.chunks_mut(8) {
            let value = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&value[..chunk.len()]);
        }
        out
    }
}

/// Fixed-seed stream for the pseudo-random blob cases.
pub(crate) const RANDOM_CASE_SEED: u64 = 0x2192_9E37_79B9_7F4A;

/// Seeded directory plus the raw blobs captured before any mutation.
pub(crate) struct Seeded {
    /// Retained temp directory: keeps the store alive until the case
    /// returns (named `_dir` because nothing reads it directly).
    pub(crate) _dir: TempDir,
    pub(crate) path: PathBuf,
    pub(crate) damaged_bytes: Vec<u8>,
    pub(crate) damaged_id: [u8; 16],
    pub(crate) sibling_id: [u8; 16],
}

/// Fixed non-secret SCRAM fixture; the identity is minted by the
/// directory's own producer path.
fn seed_record() -> UserRecord {
    let mut server_key = Zeroizing::new([0u8; 32]);
    for (i, b) in server_key.iter_mut().enumerate() {
        *b = i as u8;
    }
    UserRecord {
        salt: [0xa1u8; 16],
        stored_key: StoredKey([0xc3u8; 32]),
        server_key,
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

/// Fixed user id for the damaged target (deterministic corpus: the
/// production mint path is OS-random, so the fixture writes its own
/// records through a controlled test-only producer with these ids).
/// High bits set in the first byte keep the principal64 projection
/// non-zero and distinct; asserted at seed time as a control.
const FIXED_DAMAGED_ID: [u8; 16] = [
    0xa5, 0x21, 0x92, 0x37, 0x79, 0xb9, 0x7f, 0x4a, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
];
/// Fixed user id for the valid sibling (see [`FIXED_DAMAGED_ID`]).
const FIXED_SIBLING_ID: [u8; 16] = [
    0xc3, 0x21, 0x92, 0x37, 0x79, 0xb9, 0x7f, 0x4a, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x0f, 0x01,
];

/// Control assertion for the deterministic ids: projections non-zero
/// (reserved-zero would fail `open`-time normalization) and distinct.
fn assert_fixed_ids_valid() {
    let damaged_projection = principal64(FIXED_DAMAGED_ID);
    let sibling_projection = principal64(FIXED_SIBLING_ID);
    assert!(
        damaged_projection != 0,
        "deterministic fixture: damaged id projects to reserved zero"
    );
    assert!(
        sibling_projection != 0,
        "deterministic fixture: sibling id projects to reserved zero"
    );
    assert_ne!(
        damaged_projection, sibling_projection,
        "deterministic fixture: principal64 projection collision"
    );
}

/// Seed a two-user directory with DETERMINISTIC user ids. The ids are
/// not minted by the OS-random `mint_unique_user_id` path; instead this
/// controlled test-only producer builds the writer-format blob via the
/// crate's own `PersistedUser::from_record` encoder and commits users +
/// user_id index + principal64 index in ONE atomic fjall batch, then
/// warms the tickets cache to match, so every index, `superuser_count`
/// (both records are non-superuser, so the warmed count of 0 is
/// consistent) and the cache stay mutually consistent. Both raw blobs
/// are captured after dropping the handle.
pub(crate) fn seed() -> Seeded {
    assert_fixed_ids_valid();
    let temp = TempDir::new().expect("tempdir");
    let path = temp.path().to_path_buf();
    let dir = FjallUserDirectory::open(&path).expect("open directory");

    let damaged = PersistedUser::from_record(
        FIXED_DAMAGED_ID,
        &seed_record(),
        vec!["seed-role".to_string()],
        false,
        None,
    );
    let sibling =
        PersistedUser::from_record(FIXED_SIBLING_ID, &seed_record(), Vec::new(), false, None);
    let damaged_bytes = rmp_serde::to_vec_named(&damaged).expect("encode deterministic seed");
    let sibling_bytes = rmp_serde::to_vec_named(&sibling).expect("encode deterministic sibling");

    let mut batch = dir.db.batch();
    batch.insert(
        &dir.users,
        DAMAGED_NAME.as_bytes(),
        damaged_bytes.as_slice(),
    );
    batch.insert(
        &dir.user_id_index,
        &FIXED_DAMAGED_ID[..],
        DAMAGED_NAME.as_bytes(),
    );
    let damaged_projection = principal64(FIXED_DAMAGED_ID).to_be_bytes();
    batch.insert(
        &dir.principal64_index,
        &damaged_projection[..],
        DAMAGED_NAME.as_bytes(),
    );
    batch.insert(
        &dir.users,
        SIBLING_NAME.as_bytes(),
        sibling_bytes.as_slice(),
    );
    batch.insert(
        &dir.user_id_index,
        &FIXED_SIBLING_ID[..],
        SIBLING_NAME.as_bytes(),
    );
    let sibling_projection = principal64(FIXED_SIBLING_ID).to_be_bytes();
    batch.insert(
        &dir.principal64_index,
        &sibling_projection[..],
        SIBLING_NAME.as_bytes(),
    );
    batch.commit().expect("commit deterministic seed batch");
    dir.db
        .persist(fjall::PersistMode::SyncAll)
        .expect("persist deterministic seed");
    dir.update_cache(&FIXED_DAMAGED_ID, 0);
    dir.update_cache(&FIXED_SIBLING_ID, 0);
    drop(dir);

    let stored = read_blob_raw(&path, DAMAGED_NAME);
    assert_eq!(
        stored, damaged_bytes,
        "deterministic fixture: stored blob differs from produced bytes"
    );
    Seeded {
        _dir: temp,
        path,
        damaged_bytes,
        damaged_id: FIXED_DAMAGED_ID,
        sibling_id: FIXED_SIBLING_ID,
    }
}

/// Raw read of ONE reverse-index entry by raw key bytes (caller must
/// not hold a directory handle). Reads the actual index keyspaces —
/// required because a reopened `FjallUserDirectory` rebuilds the
/// principal64 index from the user-id index at `open`, so a post-reopen
/// lookup alone cannot prove the original index was untouched.
fn read_index_raw(path: &Path, keyspace: &str, key: &[u8]) -> Option<Vec<u8>> {
    let db = fjall::Database::builder(path).open().expect("open raw db");
    let ks = db
        .keyspace(keyspace, fjall::KeyspaceCreateOptions::default)
        .expect("index keyspace");
    ks.get(key)
        .expect("raw index get")
        .map(|v| v.as_ref().to_vec())
}

/// Raw post-drop read of the damaged user's `user_id → username` entry.
pub(crate) fn read_user_id_index_raw(path: &Path, user_id: &[u8; 16]) -> Option<Vec<u8>> {
    read_index_raw(path, USER_ID_INDEX_KEYSPACE, &user_id[..])
}

/// Raw post-drop read of the damaged user's `principal64 → username` entry.
pub(crate) fn read_principal64_index_raw(path: &Path, user_id: &[u8; 16]) -> Option<Vec<u8>> {
    let projected = principal64(*user_id).to_be_bytes();
    read_index_raw(path, PRINCIPAL64_INDEX_KEYSPACE, &projected[..])
}

/// DURABILITY oracle for a refusal: after the open handle is gone (no
/// control has rewritten anything), assert the refused raw blob and
/// BOTH index keyspaces persisted unchanged, reading the keyspaces
/// directly (not via `resolve_by_principal64`, which decodes the
/// deliberately malformed blob and returns `None`).
pub(crate) fn assert_durable_refused_state(
    path: &Path,
    expected_blob: &[u8],
    damaged_id: &[u8; 16],
    name: &str,
    offset: usize,
) {
    let durable = read_blob_raw(path, DAMAGED_NAME);
    assert_eq!(
        durable, expected_blob,
        "case {name} offset {offset}: refused blob not persisted unchanged"
    );
    let uid = read_user_id_index_raw(path, damaged_id).unwrap_or_else(|| {
        panic!("case {name} offset {offset}: user_id_index entry dropped durably")
    });
    assert_eq!(
        uid,
        DAMAGED_NAME.as_bytes(),
        "case {name} offset {offset}: user_id_index entry moved durably"
    );
    let p64 = read_principal64_index_raw(path, damaged_id).unwrap_or_else(|| {
        panic!("case {name} offset {offset}: principal64_index entry dropped durably")
    });
    assert_eq!(
        p64,
        DAMAGED_NAME.as_bytes(),
        "case {name} offset {offset}: principal64_index entry moved durably"
    );
}

/// Raw read of one stored blob from `users_v1` (caller must not hold a
/// directory handle).
pub(crate) fn read_blob_raw(path: &Path, username: &str) -> Vec<u8> {
    let db = fjall::Database::builder(path).open().expect("open raw db");
    let users = db
        .keyspace(USERS_KEYSPACE, fjall::KeyspaceCreateOptions::default)
        .expect("users keyspace");
    let entry = users
        .get(username.as_bytes())
        .expect("raw get")
        .expect("record present");
    entry.as_ref().to_vec()
}

/// Reopen the directory over the (possibly damaged) store.
pub(crate) fn reopen(path: &Path) -> FjallUserDirectory {
    FjallUserDirectory::open(path).expect("reopen directory")
}

/// Raw read of one stored blob through the OPEN directory's own keyspace
/// (no second fjall handle while the first is alive).
pub(crate) fn read_blob_open(dir: &FjallUserDirectory, username: &str) -> Vec<u8> {
    let entry = dir
        .users
        .get(username.as_bytes())
        .expect("raw get")
        .expect("record present");
    entry.as_ref().to_vec()
}

/// Value fingerprint of a decoded persisted record. `PersistedUser` does
/// not derive `PartialEq`/`Clone`, so accepted-mutation assertions compare
/// this canonical encoding of every persisted field instead. The nested
/// `kdf_params` struct has no exposed fields, so it is compared through
/// its own canonical MessagePack encoding.
pub(crate) fn fingerprint(user: &crate::user_directory::PersistedUser) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&user.user_id);
    out.extend_from_slice(&user.salt);
    out.extend_from_slice(&user.stored_key);
    out.extend_from_slice(&user.server_key);
    out.extend(rmp_serde::to_vec_named(&user.kdf_params).expect("encode kdf"));
    out.extend_from_slice(
        format!(
            "{:?}|{}|{}|{}|{:?}|{}",
            user.roles,
            user.tickets_invalid_before_ns,
            user.superuser,
            user.replicator,
            user.database,
            user.disabled
        )
        .as_bytes(),
    );
    out
}

/// Overwrite one stored blob through the OPEN directory's own keyspaces,
/// so no second fjall handle is opened while the first is alive. Visibility
/// comes from being a child module of `directory`.
pub(crate) fn set_blob(dir: &FjallUserDirectory, username: &str, bytes: &[u8]) {
    dir.users
        .insert(username.as_bytes(), bytes)
        .expect("in-place blob overwrite");
}

/// Durable flush of the open directory before dropping its handle.
pub(crate) fn persist(dir: &FjallUserDirectory) {
    dir.db
        .persist(fjall::PersistMode::SyncAll)
        .expect("flush open directory");
}

/// Offset of the VALUE header of the named field, located by PARSING the
/// real named-map header the lane encoder produces (control assertion:
/// unknown markers panic instead of guessing offsets).
pub(crate) fn field_value_offset(blob: &[u8], wanted: &[u8]) -> usize {
    let marker = blob[0];
    assert!(
        (0x80..=0x8f).contains(&marker),
        "seed blob is not a fixmap: control assertion failed"
    );
    let count = (marker & 0x0f) as usize;
    let mut at = 1usize;
    for _ in 0..count {
        let key_marker = blob[at];
        assert!(
            (0xa0..=0xbf).contains(&key_marker),
            "unexpected key marker {key_marker:#04x} at {at}: control assertion failed"
        );
        let key_len = (key_marker & 0x1f) as usize;
        let key = &blob[at + 1..at + 1 + key_len];
        let value_at = at + 1 + key_len;
        if key == wanted {
            return value_at;
        }
        at = skip_value(blob, value_at);
    }
    panic!(
        "field {} not found in seed blob: control assertion failed",
        String::from_utf8_lossy(wanted)
    );
}

/// Skip one MessagePack value the seed schema can contain.
fn skip_value(blob: &[u8], at: usize) -> usize {
    let marker = blob[at];
    match marker {
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => at + 1,
        0x80..=0x8f => skip_entries(blob, at + 1, (marker & 0x0f) as usize, true),
        0x90..=0x9f => skip_entries(blob, at + 1, (marker & 0x0f) as usize, false),
        0xa0..=0xbf => at + 1 + (marker & 0x1f) as usize,
        0xcc | 0xd0 => at + 2,
        0xcd | 0xd1 => at + 3,
        0xce | 0xd2 => at + 5,
        0xcf | 0xd3 => at + 9,
        0xc4..=0xc6 => {
            let width = match marker {
                0xc4 => blob[at + 1] as usize,
                0xc5 => u16::from_be_bytes([blob[at + 1], blob[at + 2]]) as usize,
                _ => u32::from_be_bytes([blob[at + 1], blob[at + 2], blob[at + 3], blob[at + 4]])
                    as usize,
            };
            let header = match marker {
                0xc4 => 2,
                0xc5 => 3,
                _ => 5,
            };
            at + header + width
        }
        _ => panic!("unexpected value marker {marker:#04x} at {at}: control assertion failed"),
    }
}

/// Skip `count` consecutive values; `keys` adds one key skip per entry.
fn skip_entries(blob: &[u8], mut at: usize, count: usize, keys: bool) -> usize {
    for _ in 0..count {
        if keys {
            at = skip_value(blob, at);
        }
        at = skip_value(blob, at);
    }
    at
}
