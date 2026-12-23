//! Persistence for index2 registry — save/load `IndexDescriptor`s
//! via `MetaEnvelope` to `__meta__/indexes`.
//!
//! # Legacy index format version (S9)
//!
//! `LEGACY_INDEX_FORMAT_VERSION` tracks the on-disk format of the legacy
//! hash/unique/sorted index postings. When the engine opens a table whose
//! stored version is less than the current constant, it MUST trigger a full
//! O(N) rebuild (drop old postings, re-index every record from the data
//! store via the doctor's `repair`-style machinery). This is a one-time
//! reindex per table per version bump.
//!
//! Version history:
//!   1 — original format: `<Value<InternerKey> as Hash>` with
//!       `std::mem::discriminant` tags; covering projection as
//!       `Vec<(String, InnerValue)>`.
//!   2 — S9 lens-native format: stable u8 discriminant tags via
//!       `hash_scalar_ref`/`hash_inner_value`; covering projection as
//!       `Vec<(String, QueryValue)>` (scalar-only, wire-compat with
//!       InnerValue decode).
//!
//! # Identity v2 (P34-12)
//!
//! The base family (regular and unique postings) moved to canonical-byte
//! identities. `LEGACY_INDEX_FORMAT_VERSION` stays 3 and `_m.idx.lfv` is
//! no longer written by this binary; the family is current iff
//! `_m.idx.idv == 2` AND `_m.idx.lfv` is absent
//! ([`identity_migration_needed`]). An old binary that touches the table
//! rebuilds in v3 and stamps `lfv`, which makes the next new open migrate
//! again. `idv > 2` (written by a newer binary) is a typed fail-closed open
//! error ([`check_identity_version`]); an `idv` marker that is not exactly
//! four bytes is a codec error. Step 1 of the migration clears both markers
//! in one transaction ([`clear_identity_markers`]), step 3 stamps `idv`.
//!
//! The index2 metadata envelope (`_m.idx`) is version 2 whenever any FTS or
//! functional descriptor is persisted (those postings live in the
//! `FTS_V2`/`FUNCTIONAL_V2` namespaces), and version 1 otherwise (empty,
//! btree- or vector-only), so an older binary can still open a table that
//! has no FTS/functional index and refuses one that has. Dropping the last
//! such index returns the envelope to version 1. The flip from 1 to 2 with
//! every FTS/functional descriptor marked `Building` is the durable commit
//! point of the index2 migration ([`save_persisted_index2_metadata`]).
//!
//! # Codec generation (#2208)
//!
//! Every persisted payload here is `Postcard`: `_m.idx` under the `SDP1`
//! envelope magic, the DROP/RENAME tombstones under their own four-byte
//! magic. The previous generation's `bincode` bodies are refused with a
//! typed error naming the export/import remedy — the alpha has no in-place
//! upgrade path — and dispatch is always by the external magic, never by
//! trying both decoders.

use crate::descriptor::IndexDescriptor;
use crate::MetaEnvelope;
use bytes::Bytes;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;
use shamir_types::codecs::basic::postcard::{
    from_bytes as decode_postcard, to_bytes as encode_postcard,
};
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

/// Current legacy index posting format version. Bump this whenever
/// the posting-key hash scheme or covering-projection blob format
/// changes in a way that is NOT backward-compatible with existing
/// on-disk data. The engine checks this on open and triggers a
/// rebuild when the stored version is older.
pub const LEGACY_INDEX_FORMAT_VERSION: u32 = 3;

// The meta key tag "_m.idx" is byte-identical to MetaKey::Indexes.tag() in the engine.
fn meta_key_indexes() -> RecordId {
    RecordId::system("_m.idx")
}

/// System key for the legacy index format version marker.
fn meta_key_legacy_index_version() -> RecordId {
    RecordId::system("_m.idx.lfv")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedIndexes {
    pub next_id: u32,
    pub descriptors: Vec<IndexDescriptor>,
}

pub async fn save_index2_metadata(
    registry: &crate::IndexRegistry,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    save_index2_metadata_with_pending(registry, info_store, None).await
}

/// Persist the index2 registry metadata, optionally including a `pending`
/// in-flight descriptor that is NOT yet in the live registry (F-50 Step 3b).
///
/// `create_index_v2` builds a backend's descriptor with `state = Building`
/// and needs that Building descriptor durably on disk BEFORE the backfill
/// runs (so a crash between the backfill and the final `Ready` persist is
/// detectable on restart). But the backend must NOT be inserted into the
/// live registry until after the backfill completes (the live
/// `index2_on_insert` hook can't route to an unregistered backend — see
/// `backfill_index2_backend`'s doc comment). This variant lets the caller
/// pass the in-flight Building descriptor as `pending` so the persisted set
/// is `all_descriptors() ∪ {pending}` without publishing the backend.
///
/// If `pending`'s id collides with an already-registered backend (defensive —
/// shouldn't happen in the normal create flow), the pending entry is dropped
/// in favor of the live registry's entry.
pub async fn save_index2_metadata_with_pending(
    registry: &crate::IndexRegistry,
    info_store: &Arc<dyn Store>,
    pending: Option<IndexDescriptor>,
) -> Result<(), shamir_storage::error::DbError> {
    let mut descriptors = registry.all_descriptors().await;
    if let Some(d) = pending {
        // Defensive de-dup: never write two descriptors with the same id
        // (the normal create flow is pre-register so this branch is a no-op,
        // but a caller that races a concurrent insert + pending with the
        // same id must not produce a malformed blob).
        if !descriptors.iter().any(|x| x.id == d.id) {
            descriptors.push(d);
        }
    }
    for descriptor in &mut descriptors {
        if let crate::kind::IndexKind::Vector(config) = &descriptor.kind {
            super::index_options::write(&mut descriptor.options, config.quantization)?;
        }
    }
    let p = PersistedIndexes {
        next_id: registry.peek_next_id(),
        descriptors,
    };
    save_persisted_index2_metadata(p, info_store).await
}

/// Persist an already-loaded descriptor snapshot without routing through a
/// partially populated live registry. Used for the atomic identity-v2 flip:
/// every FTS/functional descriptor is marked Building before postings change.
pub async fn save_persisted_index2_metadata(
    persisted: PersistedIndexes,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let version = if descriptors_have_identity_v2(&persisted.descriptors) {
        2
    } else {
        1
    };
    let envelope = MetaEnvelope::new_with_version(version, persisted);
    let bytes = envelope
        .encode()
        .map_err(|e| shamir_storage::error::DbError::Internal(e.to_string()))?;
    info_store
        .set(meta_key_indexes().to_bytes().into(), Bytes::from(bytes))
        .await?;
    Ok(())
}

fn descriptors_have_identity_v2(descriptors: &[IndexDescriptor]) -> bool {
    descriptors.iter().any(|d| {
        matches!(
            d.kind,
            crate::kind::IndexKind::Fts { .. } | crate::kind::IndexKind::Functional { .. }
        )
    })
}

pub async fn load_index2_metadata(
    info_store: &Arc<dyn Store>,
) -> Result<Option<(u16, PersistedIndexes)>, shamir_storage::error::DbError> {
    let key = meta_key_indexes();
    let bytes = match info_store.get(key.to_bytes().into()).await {
        Ok(bytes) => bytes,
        Err(shamir_storage::error::DbError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let (version, persisted) = decode_persisted_indexes_with_version(&bytes)?;
    Ok(Some((version, persisted)))
}

/// Decode the `__meta__/indexes` blob into the current [`PersistedIndexes`].
#[cfg(test)]
pub(crate) fn decode_persisted_indexes(
    bytes: &[u8],
) -> Result<PersistedIndexes, shamir_storage::error::DbError> {
    decode_persisted_indexes_with_version(bytes).map(|(_, p)| p)
}

/// Decode the `__meta__/indexes` blob: one `SDP1` envelope
/// (`[magic][version: u16][written_at_nanos: u64][Postcard payload]`) whose
/// payload is the WHOLE record, so it is read through the EXACT door and any
/// byte after the payload is a typed refusal. Payload schema versions 1 and 2
/// are accepted (2 once an FTS/functional descriptor is persisted).
///
/// There is no forward-compat fallback for the pre-`state` descriptor shape
/// any more (#2208): those blobs were written by the removed `SDB2` bincode
/// generation, which the envelope refuses as `MetaError::OldFormat` before a
/// single payload byte is looked at, and its `Display` carries the
/// export/import remedy. Nothing is ever tried twice — dispatch is by the
/// magic alone, because Postcard is positional too and a guessed decode of
/// one generation's bytes under the other's schema silently misparses.
pub(crate) fn decode_persisted_indexes_with_version(
    bytes: &[u8],
) -> Result<(u16, PersistedIndexes), shamir_storage::error::DbError> {
    let (version, mut persisted) =
        MetaEnvelope::<PersistedIndexes>::open_accepting_exact(bytes, &[1, 2])
            .map_err(|error| shamir_storage::error::DbError::Internal(error.to_string()))?;
    for descriptor in &mut persisted.descriptors {
        if let crate::kind::IndexKind::Vector(config) = &mut descriptor.kind {
            config.quantization = super::index_options::decode(&descriptor.options)?;
        }
    }
    Ok((version, persisted))
}

// ============================================================================
// Legacy index format version (S9)
// ============================================================================

/// Persist the current `LEGACY_INDEX_FORMAT_VERSION` to the info store.
/// Called after a successful index rebuild or on first index creation.
pub async fn save_legacy_index_version(
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let key = meta_key_legacy_index_version();
    let bytes = LEGACY_INDEX_FORMAT_VERSION.to_le_bytes();
    info_store
        .set(key.to_bytes().into(), Bytes::from(bytes.to_vec()))
        .await
        .map(|_| ())
}

/// Load the stored legacy index format version. Returns `0` if no
/// version marker exists (pre-S9 data — always needs rebuild).
pub async fn load_legacy_index_version(
    info_store: &Arc<dyn Store>,
) -> Result<u32, shamir_storage::error::DbError> {
    let key = meta_key_legacy_index_version();
    match info_store.get(key.to_bytes().into()).await {
        Ok(bytes) => {
            if bytes.len() >= 4 {
                let arr: [u8; 4] = bytes[..4].try_into().unwrap_or([0; 4]);
                Ok(u32::from_le_bytes(arr))
            } else {
                Ok(0)
            }
        }
        Err(shamir_storage::error::DbError::NotFound(_)) => Ok(0),
        Err(e) => Err(e),
    }
}

/// Check whether the legacy index postings need a rebuild (stored version
/// is older than `LEGACY_INDEX_FORMAT_VERSION`).
pub async fn legacy_indexes_need_rebuild(
    info_store: &Arc<dyn Store>,
) -> Result<bool, shamir_storage::error::DbError> {
    let stored = load_legacy_index_version(info_store).await?;
    Ok(stored < LEGACY_INDEX_FORMAT_VERSION)
}

// ============================================================================
// Identity v2 marker (`_m.idx.idv`, design P34-12 sections (b), (e) S2)
// ============================================================================
//
// The base family (regular + unique hash postings) is CURRENT (identity v2)
// iff `_m.idx.idv` == 2 AND `_m.idx.lfv` is ABSENT. New binaries NEVER write
// `_m.idx.lfv` again. The S9b helpers above are kept so the engine and tests
// can detect and simulate old-binary data (`lfv` present ⇒ the next new
// open re-migrates; an old binary finding `lfv` absent rebuilds in v3 and
// stamps `lfv`, which forces the next new open to migrate again).
//
// Newer-than-me (`idv > 2`) is a typed, fail-closed open error — the
// forward gate the `lfv` scheme lacked (an old binary silently accepted a
// newer stamp).

/// The identity version this binary writes: 2 (codec of `model::identity`,
/// namespaces 0x02/0x03, digest form 0xFF || BLAKE3-256).
pub const INDEX_IDENTITY_VERSION: u32 = 2;

/// System key for the base-family identity version marker. `"_m.idx.idv"`
/// is 10 bytes — no `RecordId::system` truncation — and diverges from
/// `_m.idx.lfv` / `_m.idx.drop` / `_m.idx.ren` at byte 10 (0x64 `d` vs
/// 0x2e `.` / 0x6c / 0x72), same check as the `_m.idx.drop` analysis above.
fn meta_key_identity_version() -> RecordId {
    RecordId::system("_m.idx.idv")
}

/// Persist the identity version this binary writes (`2`, u32 LE). Commit
/// point (step 3) of the base migration protocol.
pub async fn save_index_identity_version(
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let key = meta_key_identity_version();
    let bytes = INDEX_IDENTITY_VERSION.to_le_bytes();
    info_store
        .set(key.to_bytes().into(), Bytes::from(bytes.to_vec()))
        .await
        .map(|_| ())
}

/// Load the stored base-family identity version: `Some(v)` when the
/// `_m.idx.idv` marker exists with exactly four bytes, `None` when it
/// is absent (pre-v2 data, or the migration's step 1 removed it).
pub async fn load_index_identity_version(
    info_store: &Arc<dyn Store>,
) -> Result<Option<u32>, shamir_storage::error::DbError> {
    let key = meta_key_identity_version();
    match info_store.get(key.to_bytes().into()).await {
        Ok(bytes) => {
            if bytes.len() == 4 {
                let arr: [u8; 4] = bytes[..4].try_into().unwrap_or([0; 4]);
                Ok(Some(u32::from_le_bytes(arr)))
            } else {
                let message = if bytes.len() < 4 {
                    "shorter than four bytes"
                } else {
                    "longer than four bytes"
                };
                Err(shamir_storage::error::DbError::Codec(format!(
                    "system:_m.idx.idv corrupt: {} bytes ({message}), expected exactly 4 (u32 LE)",
                    bytes.len()
                )))
            }
        }
        Err(shamir_storage::error::DbError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Forward gate: `idv > 2` means the table was written by a NEWER binary —
/// typed, fail-closed open error. `idv <= 2` (or absent) is acceptable.
pub async fn check_identity_version(
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    if let Some(v) = load_index_identity_version(info_store).await? {
        if v > INDEX_IDENTITY_VERSION {
            return Err(shamir_storage::error::DbError::Internal(format!(
                "table index identity version {v} is newer than this binary supports \
                 ({}): refusing to open fail-closed",
                INDEX_IDENTITY_VERSION
            )));
        }
    }
    Ok(())
}

/// Whether the base family needs the blocking open-time identity migration
/// (design (c)): `need = !(idv == 2 && lfv absent)`. `lfv` present means a
/// pre-v2 binary (including one that rebuilt in v3 after this binary's step
/// 1) touched the table — re-migrate.
pub async fn identity_migration_needed(
    info_store: &Arc<dyn Store>,
) -> Result<bool, shamir_storage::error::DbError> {
    let idv = load_index_identity_version(info_store).await?;
    // idv == 2 is current ONLY when the legacy marker is absent.
    Ok(idv != Some(INDEX_IDENTITY_VERSION) || legacy_index_version_is_present(info_store).await?)
}

/// `true` when a `_m.idx.lfv` marker exists (any value) — the "an old
/// binary touched this table after (or instead of) the migration" signal.
/// Kept as a named helper (the S9b read path) for the need rule and the
/// old-binary simulation tests.
pub async fn legacy_index_version_is_present(
    info_store: &Arc<dyn Store>,
) -> Result<bool, shamir_storage::error::DbError> {
    let key = meta_key_legacy_index_version();
    match info_store.get(key.to_bytes().into()).await {
        Ok(_) => Ok(true),
        Err(shamir_storage::error::DbError::NotFound(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Step 1 of the base migration protocol: one atomic transaction removing
/// BOTH markers (`lfv`, `idv`). From here every old binary will rebuild
/// (lfv absent) and every new binary will migrate (idv absent).
pub async fn clear_identity_markers(
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let ops = vec![
        KvOp::Remove(meta_key_legacy_index_version().to_bytes().into()),
        KvOp::Remove(meta_key_identity_version().to_bytes().into()),
    ];
    info_store.transact(ops).await
}

// ============================================================================
// P0-3b (#988): DROP INDEX durable tombstone + crash recovery (index2)
// ============================================================================
//
// Mirrors #972's sorted-family and #959's base_index-family durable-tombstone
// pattern for the index2 family (fts / functional / vector).
//
// Sub-bug 3c (crash-resurrection): the OLD `drop_index2` had retire →
// sweep → persist ordering with NO durable tombstone. A crash between the
// sweep and the `save_index2_metadata` persist left the on-disk
// `PersistedIndexes` still listing the index as `Ready` while its postings
// were gone — on restart the planner would route queries to an index with
// zero postings, silently returning wrong (empty / missing) results. The
// durable tombstone (written BEFORE the sweep, cleared AFTER the persist)
// closes this: on restart, `TableManager::create`'s recovery hook sees the
// tombstone, removes the stale backend, sweeps its postings (idempotent),
// persists, and clears the tombstone.
//
// Sub-bug 3b (name-reuse ghost postings): an id in the tombstone set is
// rejected by `create_index_v2`'s namespace-reuse guard (resolving the
// tombstoned id's name via persisted metadata) until the tombstone clears.
//
// Tombstone shape: `Vec<(u32, String, Option<String>)>` (descriptor id, index name, op_id)
// under `system:_m.idx.drop`. A separate key was chosen
// (mirroring #959's `idx_drop`/`uidx_drop` and #972's `sidx_drop`) to keep
// the tombstone out of `save_index2_metadata`/`load_index2_metadata`'s
// decode path. An absent key or empty vec means "no in-progress drops".
//
// **CRITICAL** (the hard-won #959 collision lesson): `RecordId::system(name)`
// truncates `name` to 12 bytes. The key `"_m.idx.drop"` (11 bytes, no
// truncation) is verified distinct from the two existing index2 system keys:
//   `"_m.idx"`      → [0,0,0,0, 5f,6d,2e,69,64,78, 00,00,00,00,00,00]
//   `"_m.idx.lfv"`  → [0,0,0,0, 5f,6d,2e,69,64,78, 2e,6c,66,76,00,00]
//   `"_m.idx.drop"` → [0,0,0,0, 5f,6d,2e,69,64,78, 2e,64,72,6f,70,00]
// They share the first 10 bytes (`\0\0\0\0_m.idx`) but diverge at byte 10
// (0x00 vs 0x2e) and again at byte 11 (0x6c vs 0x64) — NO collision.
//
// #1051: the tombstone now carries the index name and operation ID minted at dispatch time
// (the `String` and `Option<String>` components). This enables recovery to:
// 1. Use the id for registry operations (remove_by_id, sweep)
// 2. Use the name to write the correct DdlOpStatus
// 3. Use the op_id to ensure clients can poll the exact operation they triggered
//
// #1204: the blob became version-tagged (`[0x81 | bincode(entries)]`).
//
// #2208: the body is `Postcard` and the tag is a four-byte magic,
// `[INDEX2_DROP_TOMBSTONE_MAGIC | postcard(entries)]`. A four-byte magic is
// the answer to #1204's own collision analysis: a ONE-byte version tag sits in
// front of an unversioned list blob whose first byte is the element COUNT, so a
// one-entry legacy blob (`0x01 ...`) was indistinguishable from a version tag —
// which is why #1204 had to pick the high-bit `0x81`. Under a four-byte magic a
// legacy blob cannot match the tag at all, so every pre-#2208 body (both the
// #1204 `[0x81][bincode]` form and the pre-#1204 bare `bincode` form) is a
// typed old-format refusal instead of a decode attempt, and no legacy decode
// tier is needed.

/// Outer magic of the current index2 DROP tombstone generation (#2208).
///
/// The tombstone is `[INDEX2_DROP_TOMBSTONE_MAGIC | postcard(entries)]`. The
/// magic alone decides the format: there is no "try Postcard, then bincode"
/// dispatch (design bincode-to-postcard §3), because both codecs are positional
/// and a guessed decode of one generation's bytes under the other's schema
/// silently misparses.
const INDEX2_DROP_TOMBSTONE_MAGIC: [u8; 4] = *b"IDD1";

/// Outer magic of the current index2 RENAME tombstone generation (#2208).
const INDEX2_RENAME_TOMBSTONE_MAGIC: [u8; 4] = *b"IDR1";

/// Input ceiling for one tombstone blob, enforced by the strict Postcard helper
/// BEFORE any decoding.
///
/// A tombstone only holds the DROP/RENAME operations in flight against one
/// table's index2 family, and every entry reaches it under that table's
/// serialized DDL admission path, so a handful of entries is the realistic
/// range. The ceiling exists to refuse a hostile length prefix before the
/// decoder can allocate from it; it is not a working-set estimate.
const MAX_INDEX2_TOMBSTONE_BYTES: usize = 1024 * 1024;

/// Encode one tombstone generation: `[magic | postcard(entries)]`.
fn encode_tombstone<T>(
    magic: &[u8; 4],
    what: &str,
    entries: &T,
) -> Result<Bytes, shamir_storage::error::DbError>
where
    T: Serialize,
{
    let body = encode_postcard(entries).map_err(|error| {
        shamir_storage::error::DbError::Codec(format!("{what} encode failed: {error}"))
    })?;
    let mut bytes = Vec::with_capacity(magic.len() + body.len());
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&body);
    Ok(Bytes::from(bytes))
}

/// Strict decode of one tombstone generation: the four-byte magic, then the
/// whole Postcard entry list (trailing bytes are a typed refusal).
///
/// Any other prefix is an unsupported OLD format, refused with a typed error
/// that names the remedy: the alpha has no in-place upgrade path, so data from
/// a pre-#2208 binary is exported there and imported here. Nothing is guessed.
fn decode_tombstone<T>(
    magic: &[u8; 4],
    what: &str,
    bytes: &[u8],
) -> Result<T, shamir_storage::error::DbError>
where
    T: for<'de> Deserialize<'de>,
{
    let Some(body) = bytes.strip_prefix(magic.as_slice()) else {
        let shown = bytes.len().min(magic.len());
        return Err(shamir_storage::error::DbError::Codec(format!(
            "{what}: unsupported old tombstone format: expected the {magic:?} magic, got the \
             first {shown} byte(s) {:?} (or fewer bytes than a magic); the bincode-era body is \
             not decoded — export the data with the previous release and import it here",
            &bytes[..shown]
        )));
    };
    decode_postcard(body, MAX_INDEX2_TOMBSTONE_BYTES)
        .map_err(|error| shamir_storage::error::DbError::Codec(format!("{what}: {error}")))
}

/// Encode the index2 DROP tombstone as
/// `[INDEX2_DROP_TOMBSTONE_MAGIC | postcard(entries)]`.
fn encode_dropping_index2(
    entries: &[(u32, String, Option<String>)],
) -> Result<Bytes, shamir_storage::error::DbError> {
    encode_tombstone(&INDEX2_DROP_TOMBSTONE_MAGIC, "system:_m.idx.drop", &entries)
}

/// Decode the index2 DROP tombstone blob. An empty byte string decodes to
/// an empty `Vec` ("no in-progress drops" — an absent key is handled by the
/// caller before this is reached).
///
/// Only `[INDEX2_DROP_TOMBSTONE_MAGIC | postcard(entries)]` decodes. Every
/// pre-#2208 body — the #1204 `[0x81 | bincode(entries)]` form, the pre-#1204
/// unversioned `bincode(Vec<(u32, String, Option<String>)>)` form, and the bare
/// pre-#1051 `Vec<u32>` form — is an unsupported old format and is refused as
/// `DbError::Codec` by the magic dispatch, never decoded (design
/// bincode-to-postcard §3.1 removed every bincode durable decoder).
fn decode_dropping_index2(
    bytes: &[u8],
) -> Result<Vec<(u32, String, Option<String>)>, shamir_storage::error::DbError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    decode_tombstone(&INDEX2_DROP_TOMBSTONE_MAGIC, "system:_m.idx.drop", bytes)
}

/// System key for the index2 DROP tombstone (`Vec<(u32, String, Option<String>)>` of id + name + op_id).
fn meta_key_indexes_drop() -> RecordId {
    RecordId::system("_m.idx.drop")
}

/// Load the persisted index2 DROP tombstone. Returns an empty `Vec` if the
/// key is absent (`NotFound`) or contains an empty vec — both mean "no
/// in-progress drops". Mirrors #972's `load_dropping_sorted`.
///
/// See [`decode_dropping_index2`] for the magic dispatch and the old-format
/// refusal it documents.
pub async fn load_dropping_index2(
    info_store: &Arc<dyn Store>,
) -> Result<Vec<(u32, String, Option<String>)>, shamir_storage::error::DbError> {
    let key = meta_key_indexes_drop().to_bytes();
    match info_store.get(key.into()).await {
        Ok(bytes) => decode_dropping_index2(&bytes),
        Err(shamir_storage::error::DbError::NotFound(_)) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Add `id` to the persisted index2 DROP tombstone. Loads the current set,
/// appends the entry, and writes it back. MUST be called BEFORE the sweep in
/// `drop_index2` so a crash at any subsequent point is recoverable.
///
/// If the persist fails, the on-disk tombstone is unchanged — the caller
/// (`drop_index2`) propagates the error and does NOT proceed with the drop.
/// Mirrors #972's `add_to_dropping_sorted` (adapted for the free-function
/// shape — `IndexRegistry` does not own an `info_store`).
///
/// #1051: accepts `name` and `op_id` minted at dispatch time. `op_id = None` means
/// the caller does not have an op_id (e.g., a non-DDL path), and the tombstone entry
/// will have `op_id = None` (backward compatible with pre-#1051 format).
///
/// #2208: writes `[INDEX2_DROP_TOMBSTONE_MAGIC | postcard(entries)]` (see
/// [`encode_dropping_index2`]).
pub async fn add_to_dropping_index2(
    id: u32,
    name: String,
    op_id: Option<String>,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let mut current = load_dropping_index2(info_store).await?;
    if !current.iter().any(|&(existing_id, _, _)| existing_id == id) {
        current.push((id, name, op_id));
    }
    let key = meta_key_indexes_drop().to_bytes();
    let bytes = encode_dropping_index2(&current)?;
    info_store.set(key.into(), bytes).await?;
    Ok(())
}

/// Remove `id` from the persisted index2 DROP tombstone. Loads the current
/// set, removes the id, and writes it back. MUST be called AFTER
/// `save_index2_metadata` (the reduced metadata must be durable first).
/// Mirrors #972's `clear_from_dropping_sorted`.
///
/// #2208: writes `[INDEX2_DROP_TOMBSTONE_MAGIC | postcard(entries)]` (see
/// [`encode_dropping_index2`]), same as [`add_to_dropping_index2`] — both write
/// paths (and the recovery-clear loop in `shamir-engine`'s
/// `recover_index2_drops`, which now calls this fn directly instead of
/// hand-rolling a raw write) must agree on the wire format.
pub async fn clear_from_dropping_index2(
    id: u32,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let mut current = load_dropping_index2(info_store).await?;
    current.retain(|&(existing_id, _, _)| existing_id != id);
    let key = meta_key_indexes_drop().to_bytes();
    let bytes = encode_dropping_index2(&current)?;
    info_store.set(key.into(), bytes).await?;
    Ok(())
}

// ============================================================================
// #1066: RENAME INDEX durable tombstone + crash recovery (index2)
// ============================================================================
//
// Mirrors the DROP tombstone triple immediately above
// (`meta_key_indexes_drop` / `load_dropping_index2` / `add_to_dropping_index2`
// / `clear_from_dropping_index2`), adapted for RENAME instead of DROP.
// `rename_entry` (mutates the live `IndexRegistry` in memory) and
// `save_index2_metadata` (persists it) are two sequential, non-atomic steps
// with no rollback between them — a storage error or task cancellation in
// that window leaves the runtime registry showing the NEW name while disk
// still has the OLD one. This tombstone closes that window the same way the
// DROP tombstone closes drop_index2's sweep→persist window.
//
// Tombstone shape: `Vec<(u32, String, String, Option<String>)>` (descriptor
// id, old name, new name, op_id) under a dedicated key, so it never touches
// `save_index2_metadata`/`load_index2_metadata`'s decode path.
//
// This key is new as of #1066, so the only bodies ever written before #2208
// were bare bincode lists; those are now an unsupported old format (see
// [`decode_tombstone`]), and `load_renaming_index2` has no shadow-shape
// branch to fall back to.
//
// **CRITICAL** (the #959 collision lesson, re-verified here):
// `RecordId::system(name)` truncates `name` to 12 bytes. The key
// `"_m.idx.ren"` (10 bytes, no truncation) is distinct from the three
// existing index2 system keys at byte 7:
//   `"_m.idx"`      → [..., 5f,6d,2e,69,64,78, 00,00,00,00,00,00]
//   `"_m.idx.lfv"`  → [..., 5f,6d,2e,69,64,78, 2e,6c,66,76,00,00]
//   `"_m.idx.drop"` → [..., 5f,6d,2e,69,64,78, 2e,64,72,6f,70,00]
//   `"_m.idx.ren"`  → [..., 5f,6d,2e,69,64,78, 2e,72,65,6e,00,00]
// All four share the first 6 non-zero bytes (`_m.idx`) but diverge at byte 6
// (0x00 for the bare key vs 0x2e for the suffixed ones) and, among the
// suffixed keys, at byte 7 (0x6c '.lfv' vs 0x64 '.drop' vs 0x72 '.ren') —
// NO collision.

/// System key for the index2 RENAME tombstone
/// (`Vec<(u32, String, String, Option<String>)>` of id + old_name + new_name
/// + op_id).
fn meta_key_indexes_rename() -> RecordId {
    RecordId::system("_m.idx.ren")
}

/// Load the persisted index2 RENAME tombstone. Returns an empty `Vec` if the
/// key is absent (`NotFound`) or contains an empty vec — both mean "no
/// in-progress renames". Mirrors `load_dropping_index2`.
///
/// Only `[INDEX2_RENAME_TOMBSTONE_MAGIC | postcard(entries)]` decodes; every
/// pre-#2208 bare bincode list is a typed unsupported-old-format refusal.
pub async fn load_renaming_index2(
    info_store: &Arc<dyn Store>,
) -> Result<Vec<(u32, String, String, Option<String>)>, shamir_storage::error::DbError> {
    let key = meta_key_indexes_rename().to_bytes();
    match info_store.get(key.into()).await {
        Ok(bytes) => {
            if bytes.is_empty() {
                return Ok(Vec::new());
            }
            decode_tombstone(&INDEX2_RENAME_TOMBSTONE_MAGIC, "system:_m.idx.ren", &bytes)
        }
        Err(shamir_storage::error::DbError::NotFound(_)) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Add `id` to the persisted index2 RENAME tombstone. Loads the current set,
/// appends the entry (skipping if `id` is already present, same de-dup guard
/// as `add_to_dropping_index2`), and writes it back.
///
/// MUST be called BEFORE `rename_entry` mutates the live registry, so a
/// crash/error at any subsequent point is recoverable from the tombstone.
///
/// If the persist fails, the on-disk tombstone is unchanged — the caller
/// (`rename_index`) propagates the error and does NOT proceed with the
/// rename. Mirrors `add_to_dropping_index2`'s free-function shape —
/// `IndexRegistry` does not own an `info_store`.
pub async fn add_to_renaming_index2(
    id: u32,
    old_name: String,
    new_name: String,
    op_id: Option<String>,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let mut current = load_renaming_index2(info_store).await?;
    if !current.iter().any(|&(existing_id, ..)| existing_id == id) {
        current.push((id, old_name, new_name, op_id));
    }
    let key = meta_key_indexes_rename().to_bytes();
    let bytes = encode_tombstone(
        &INDEX2_RENAME_TOMBSTONE_MAGIC,
        "system:_m.idx.ren",
        &current,
    )?;
    info_store.set(key.into(), bytes).await?;
    Ok(())
}

/// Remove `id` from the persisted index2 RENAME tombstone. Loads the current
/// set, removes the id, and writes it back.
///
/// MUST be called AFTER `save_index2_metadata` durably persists the renamed
/// registry. Mirrors `clear_from_dropping_index2`.
pub async fn clear_from_renaming_index2(
    id: u32,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let mut current = load_renaming_index2(info_store).await?;
    current.retain(|&(existing_id, ..)| existing_id != id);
    let key = meta_key_indexes_rename().to_bytes();
    let bytes = encode_tombstone(
        &INDEX2_RENAME_TOMBSTONE_MAGIC,
        "system:_m.idx.ren",
        &current,
    )?;
    info_store.set(key.into(), bytes).await?;
    Ok(())
}

/// Sweep all posting entries for the given index2 descriptor id from
/// `info_store`. Postings are keyed by `[index_id: u32 LE][type_tag]...`
/// (see `posting_layout`), so a 4-byte prefix scan collects every entry.
/// Removing already-removed keys is a no-op on every `Store` backend, so
/// this is safe to call idempotently. Extracted as a free function so the
/// recovery path can re-run it without holding a backend `Arc`.
///
/// Note: `VectorBackend::drop_all` is currently a no-op (the HNSW graph
/// lives in memory and dies with the process); this sweep finds no
/// posting-key entries for vector ids, which is consistent with that.
/// Mirrors #972's `sweep_sorted_postings`.
pub async fn sweep_index2_postings_by_id(
    id: u32,
    info_store: &Arc<dyn Store>,
) -> Result<(), shamir_storage::error::DbError> {
    let prefix = Bytes::copy_from_slice(&id.to_le_bytes());
    let stream = info_store.scan_prefix_stream(prefix, MAINT_SCAN_BATCH);
    futures::pin_mut!(stream);
    let mut to_drop: Vec<RecordKey> = Vec::new();
    while let Some(batch) = stream.next().await {
        for (k, _) in batch? {
            to_drop.push(k);
        }
    }
    if !to_drop.is_empty() {
        let _ = info_store.remove_many(to_drop).await?;
    }
    Ok(())
}
