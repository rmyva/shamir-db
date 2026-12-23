//! Seed fixture: every seed blob is produced ONLY by the crate's own writer
//! (`FjallUserDirectory::open` + `UserDirectory::insert`/`update_roles`) into
//! a temporary fjall store; the stored bytes are then read back raw from the
//! `users_v1` keyspace. Mutations are injected the same way (raw keyspace
//! write after dropping the directory handle, which releases the fjall lock).

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::user_directory::record::{strict_decode_user, USERS_KEYSPACE};
use crate::user_directory::{FjallUserDirectory, PersistedUser};

/// Username of the record mutations are applied to.
pub(crate) const DAMAGED_NAME: &str = "hostile-seed-user";
/// Username of the valid record that must survive every refusal.
pub(crate) const SIBLING_NAME: &str = "hostile-sibling-user";

pub(crate) struct SeededDirectory {
    pub(crate) dir: Arc<TempDir>,
    pub(crate) damaged_bytes: Vec<u8>,
    pub(crate) sibling_bytes: Vec<u8>,
    pub(crate) damaged_user_id: [u8; 16],
    pub(crate) sibling_user_id: [u8; 16],
}

/// Fixed non-secret record fixture, matching the existing lane fixtures; the
/// identity itself is minted by the directory's own producer path.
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

/// Seed a two-user directory through the crate's real writer and capture the
/// raw stored bytes of both records.
pub(crate) fn seeded_directory() -> SeededDirectory {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().to_path_buf();
    let store = FjallUserDirectory::open(&path).expect("open directory");
    let damaged_user_id = store
        .insert(DAMAGED_NAME.to_string(), seed_record())
        .expect("seed damaged user");
    store
        .update_roles(DAMAGED_NAME, vec!["reader".to_string()], 0)
        .expect("grant seed role via crate writer");
    let sibling_user_id = store
        .insert(SIBLING_NAME.to_string(), seed_record())
        .expect("seed sibling user");
    drop(store);
    let damaged_bytes = read_blob(&path, DAMAGED_NAME);
    let sibling_bytes = read_blob(&path, SIBLING_NAME);
    SeededDirectory {
        dir: Arc::new(dir),
        damaged_bytes,
        sibling_bytes,
        damaged_user_id,
        sibling_user_id,
    }
}

/// Raw read of one stored blob from the `users_v1` keyspace.
pub(crate) fn read_blob(path: &Path, username: &str) -> Vec<u8> {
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

/// Raw overwrite of one stored blob in the `users_v1` keyspace.
pub(crate) fn write_blob(path: &Path, username: &str, bytes: &[u8]) {
    let db = fjall::Database::builder(path).open().expect("open raw db");
    let users = db
        .keyspace(USERS_KEYSPACE, fjall::KeyspaceCreateOptions::default)
        .expect("users keyspace");
    users
        .insert(username.as_bytes(), bytes)
        .expect("raw insert");
    db.persist(fjall::PersistMode::SyncAll)
        .expect("raw persist");
}

/// Reopen the directory over the (possibly damaged) store.
pub(crate) fn reopen(path: &Path) -> FjallUserDirectory {
    FjallUserDirectory::open(path).expect("reopen directory")
}

/// Decode a blob exactly the way every production call site does (strict
/// full-consumption decode, trailing bytes refused).
pub(crate) fn decode(blob: &[u8]) -> std::result::Result<PersistedUser, rmp_serde::decode::Error> {
    strict_decode_user(blob)
}
