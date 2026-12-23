//! #997 — crash-recovery for compound regular/unique RENAME INDEX.
//!
//! Mirrors #988's `p03b_index2_drop_durability_tests.rs` and #962's
//! `p05b_sorted_rename_durability_tests.rs` for the base_index hash
//! (regular + unique) RENAME families. Both paths are a drop+rebuild (the
//! hash physical key embeds `name_interned` into h1/h2, so postings cannot
//! be rekeyed). The durable tombstone (`HashRenameTombstone`) carries the
//! resolved string names + paths so recovery can rebuild from nothing.
//!
//! Tests cover, per family:
//! - Every row of the crash-state matrix documented in
//!   `TableManager::recover_hash_renames`'s doc comment.
//! - Idempotence: a double restart after recovery is a no-op.
//! - The unique-duplicate-during-recovery hazard (should be impossible
//!   because recovery runs before any writer can access the table, but
//!   verified by test).
//! - A normal (no-crash) rename regression smoke test.
//! - A live rename crash simulation via the `rename_mid_pause_hook`.

use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use crate::TableManager;
use shamir_index::base_index::index_manager::{HashRenameTombstone, IndexManager};
use shamir_types::codecs::basic::postcard;
use shamir_types::types::record_id::RecordId;

// ============================================================================
// Helpers
// ============================================================================

pub(crate) fn make_stores() -> (Arc<dyn Store>, Arc<dyn Store>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    (data, info)
}

pub(crate) async fn key_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner.get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

pub(crate) fn record_with_str(key: u64, val: &str) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(InternerKey::new(key), InnerValue::Str(val.into()));
    InnerValue::Map(m)
}

/// Seed a table with a regular index + data, persist the interner, then
/// drop the manager. Returns (data_store, info_store, old_name, new_name).
/// The index is NOT yet renamed — the caller seeds the crash state.
pub(crate) async fn seed_table_with_regular_index(
    index_name: &str,
    values: &[&str],
) -> (Arc<dyn Store>, Arc<dyn Store>) {
    let (data_store, info_store) = make_stores();
    let mgr = TableManager::create(
        "people".into(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let email_field = key_id(&mgr, "email").await;
    for &val in values {
        mgr.insert(&record_with_str(email_field, val))
            .await
            .unwrap();
    }
    mgr.interner.persist().await.unwrap();
    mgr.create_index(index_name, &["email"]).await.unwrap();
    drop(mgr);
    (data_store, info_store)
}

/// Seed a table with a unique index + data, persist the interner, then
/// drop the manager. Returns (data_store, info_store).
pub(crate) async fn seed_table_with_unique_index(
    index_name: &str,
    values: &[&str],
) -> (Arc<dyn Store>, Arc<dyn Store>) {
    let (data_store, info_store) = make_stores();
    let mgr = TableManager::create(
        "people".into(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let email_field = key_id(&mgr, "email").await;
    for &val in values {
        mgr.insert(&record_with_str(email_field, val))
            .await
            .unwrap();
    }
    mgr.interner.persist().await.unwrap();
    mgr.create_unique_index(index_name, &["email"])
        .await
        .unwrap();
    drop(mgr);
    (data_store, info_store)
}

/// Framing of a `system:idx_ren` / `system:uidx_ren` record:
/// `[magic "SDBI"][family][format version][postcard payload]`.
///
/// The single source of truth is `shamir_index::durable_family`, which is
/// crate-private, so a crash state that must exist BEFORE a manager is opened
/// cannot be produced through a public writer. These three bytes are pinned
/// here and the read-backs below go through the production
/// `IndexManager::load_renaming_list`, which refuses a frame this helper built
/// wrong — a drift fails the test instead of passing silently.
const RENAME_FRAME_MAGIC: [u8; 4] = *b"SDBI";
/// `durable_family::FAMILY_HASH_RENAME`.
const RENAME_FRAME_FAMILY: u8 = 0x03;
/// `durable_family::FAMILY_FORMAT_VERSION`.
const RENAME_FRAME_VERSION: u8 = 0x01;

/// Frame `entries` exactly as the production writer does (the payload comes
/// from the real Postcard encoder, the header is the family's pinned framing).
pub(crate) fn rename_tombstone_frame(entries: &[HashRenameTombstone]) -> Vec<u8> {
    let payload = postcard::to_bytes(&entries).expect("rename tombstone fixture encodes");
    let mut framed = Vec::with_capacity(RENAME_FRAME_MAGIC.len() + 2 + payload.len());
    framed.extend_from_slice(&RENAME_FRAME_MAGIC);
    framed.push(RENAME_FRAME_FAMILY);
    framed.push(RENAME_FRAME_VERSION);
    framed.extend_from_slice(&payload);
    framed
}

/// Write a regular rename tombstone directly into info_store.
pub(crate) async fn seed_regular_rename_tombstone(
    info_store: &Arc<dyn Store>,
    entry: &HashRenameTombstone,
) {
    let key = RecordId::system("idx_ren").to_bytes();
    let bytes = rename_tombstone_frame(std::slice::from_ref(entry));
    info_store.set(key.into(), bytes.into()).await.unwrap();
}

/// Write a unique rename tombstone directly into info_store.
pub(crate) async fn seed_unique_rename_tombstone(
    info_store: &Arc<dyn Store>,
    entry: &HashRenameTombstone,
) {
    let key = RecordId::system("uidx_ren").to_bytes();
    let bytes = rename_tombstone_frame(std::slice::from_ref(entry));
    info_store.set(key.into(), bytes.into()).await.unwrap();
}

/// Decode a persisted rename tombstone list through the PRODUCTION reader.
///
/// A throwaway `IndexManager` supplies the reader without disturbing the
/// managers under test: `IndexManager::new` only re-reads metadata, and its
/// in-progress-DROP recovery returns early when no drop tombstone is present.
async fn read_rename_tombstone(
    info_store: &Arc<dyn Store>,
    is_unique: bool,
) -> Vec<HashRenameTombstone> {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    IndexManager::new(data_store, Arc::clone(info_store))
        .await
        .expect("read-back index manager")
        .load_renaming_list(is_unique)
        .await
        .expect("rename tombstone must decode through the production reader")
}

/// Read back the persisted regular rename tombstone.
pub(crate) async fn load_regular_rename_tombstone(
    info_store: &Arc<dyn Store>,
) -> Vec<HashRenameTombstone> {
    read_rename_tombstone(info_store, false).await
}

/// Read back the persisted unique rename tombstone.
pub(crate) async fn load_unique_rename_tombstone(
    info_store: &Arc<dyn Store>,
) -> Vec<HashRenameTombstone> {
    read_rename_tombstone(info_store, true).await
}

pub(crate) fn rename_entry(old: &str, new: &str) -> HashRenameTombstone {
    HashRenameTombstone {
        old_name: old.into(),
        new_name: new.into(),
        paths: vec!["email".into()],
        op_id: None,
    }
}

// ============================================================================
// REGULAR: crash-state matrix
// ============================================================================
