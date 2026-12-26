//! Durable recovery markers for the upcoming transactional layer.
//!
//! Two `u64` markers persisted under [`MetaKey::LastCommittedVersion`]
//! and [`MetaKey::NextTxId`] in the repo's info_store. Both go through the
//! crate's versioned Postcard payload (crate::record_blob), so a record
//! written before the Postcard migration is refused with a typed error instead
//! of being re-interpreted as a marker.
//!
//! Gate open propagates read/decode errors. WAL-less follower apply reserves
//! a flushed allocation upper bound before history writes.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use crate::meta::MetaKey;
use crate::record_blob;

/// Byte budget of a marker record, enforced before decoding.
const MAX_MARKER_RECORD_BYTES: usize = 64;

/// Byte budget of the count seal record.
const MAX_COUNT_SEAL_BYTES: usize = 128;

/// Every marker refusal, in the shape the gate and recovery paths expect.
fn marker_error(error: record_blob::RecordBlobError) -> DbError {
    DbError::Internal(format!("recovery_marker codec: {error}"))
}

/// Load the most recent committed MVCC version from the info_store.
/// Returns `Ok(None)` if the marker has never been written (fresh
/// repo). Returns `Err` only on real storage / decode failures.
pub async fn load_last_committed(info_store: &Arc<dyn Store>) -> DbResult<Option<u64>> {
    load_u64(info_store, MetaKey::LastCommittedVersion).await
}

/// Persist the last committed MVCC version. Called by `RepoTxGate`
/// during the publish phase of every tx commit.
pub async fn save_last_committed(info_store: &Arc<dyn Store>, version: u64) -> DbResult<()> {
    save_u64(info_store, MetaKey::LastCommittedVersion, version).await
}

/// Persist and flush WAL-less allocation evidence before writing history.
pub async fn save_last_committed_flushed(
    info_store: &Arc<dyn Store>,
    version: u64,
) -> DbResult<()> {
    save_last_committed(info_store, version).await?;
    info_store.flush().await
}

/// Highest version proven applied to history and indexes; `None` if nothing is.
pub async fn load_index_repaired_through(info_store: &Arc<dyn Store>) -> DbResult<Option<u64>> {
    load_u64(info_store, MetaKey::IndexRepairedThrough).await
}

/// Call only once history and index changes through `version` are durable.
pub async fn save_index_repaired_through(
    info_store: &Arc<dyn Store>,
    version: u64,
) -> DbResult<()> {
    save_u64(info_store, MetaKey::IndexRepairedThrough, version).await
}

/// Byte budget of the refresh mark.
const MAX_REFRESH_MARK_BYTES: usize = 4096;

/// Indexes of one table that lack rows, stored before anything that would
/// make a later open forget it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshMark {
    /// Regular and unique indexes built from the rows, not yet rebuilt after
    /// the WAL replay.
    pub base: bool,
    /// The same for index2 backends.
    pub index2: Vec<u32>,
    /// Vector backends whose restore failed: their snapshot and delta log may
    /// miss any later write, so the next open builds them from the rows.
    pub stale_vectors: Vec<u32>,
}

pub async fn load_refresh_mark(info_store: &Arc<dyn Store>) -> DbResult<RefreshMark> {
    let key = MetaKey::IndexNeedsRefresh.as_record_id();
    match info_store.get(RecordKey::from_slice(key.as_bytes())).await {
        Ok(bytes) => record_blob::decode(&bytes, MAX_REFRESH_MARK_BYTES).map_err(marker_error),
        Err(DbError::NotFound(_)) => Ok(RefreshMark::default()),
        Err(error) => Err(error),
    }
}

/// Store and flush the mark.
pub async fn save_refresh_mark(info_store: &Arc<dyn Store>, mark: &RefreshMark) -> DbResult<()> {
    let key = MetaKey::IndexNeedsRefresh.as_record_id();
    let bytes = record_blob::encode(mark).map_err(marker_error)?;
    info_store
        .set(RecordKey::from_slice(key.as_bytes()), bytes.into())
        .await?;
    info_store.flush().await
}

/// Load the persisted snapshot of `next_tx_id`. Returns `Ok(None)`
/// if never written. On repo open the gate seeds its counter from
/// `max(this, max(WAL active txn_id))` so issued ids never collide.
pub async fn load_next_tx_id_snapshot(info_store: &Arc<dyn Store>) -> DbResult<Option<u64>> {
    load_u64(info_store, MetaKey::NextTxId).await
}

/// Persist the current `next_tx_id` periodically (e.g. every N
/// commits) so recovery doesn't have to scan the full active-WAL
/// prefix to seed the counter.
pub async fn save_next_tx_id_snapshot(info_store: &Arc<dyn Store>, value: u64) -> DbResult<()> {
    save_u64(info_store, MetaKey::NextTxId, value).await
}

/// Encode one marker record for a caller that stages the write inside a larger
/// atomic batch instead of writing it here (the follower receipt batch stages
/// both floors next to the receipt and the bookmark).
pub fn encode_marker(value: u64) -> DbResult<bytes::Bytes> {
    record_blob::encode(&value)
        .map(bytes::Bytes::from)
        .map_err(marker_error)
}

/// Finding 3: STRICT decode of one marker record for the per-version
/// proven-unwritten proof. Fails closed on malformed or oversized bytes —
/// a decode failure must never be read as proof.
pub fn decode_marker(bytes: &[u8]) -> DbResult<u64> {
    record_blob::decode(bytes, MAX_MARKER_RECORD_BYTES).map_err(marker_error)
}

pub(crate) async fn load_u64(info_store: &Arc<dyn Store>, key: MetaKey) -> DbResult<Option<u64>> {
    match info_store
        .get(RecordKey::from_slice(key.as_record_id().as_bytes()))
        .await
    {
        Ok(bytes) => {
            let value =
                record_blob::decode(&bytes, MAX_MARKER_RECORD_BYTES).map_err(marker_error)?;
            Ok(Some(value))
        }
        Err(DbError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) async fn save_u64(
    info_store: &Arc<dyn Store>,
    key: MetaKey,
    value: u64,
) -> DbResult<()> {
    let bytes = encode_marker(value)?;
    info_store
        .set(RecordKey::from_slice(key.as_record_id().as_bytes()), bytes)
        .await
        .map(|_| ())
}

/// Whether the stored table counts of this repository can be trusted.
///
/// A count record is trusted when it carries `epoch`. An open keeps the epoch
/// only if the previous one ended with a clean shutdown and nothing was
/// committed since (`clean_at` is the last committed version of that moment).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountSeal {
    pub epoch: [u8; 16],
    pub clean_at: Option<u64>,
}

/// An absent or unreadable record is `None`: the counts are then not trusted.
pub async fn load_count_seal(info_store: &Arc<dyn Store>) -> DbResult<Option<CountSeal>> {
    let key = MetaKey::CountSeal.as_record_id();
    match info_store.get(RecordKey::from_slice(key.as_bytes())).await {
        Ok(bytes) => Ok(record_blob::decode(&bytes, MAX_COUNT_SEAL_BYTES).ok()),
        Err(DbError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

pub async fn save_count_seal(info_store: &Arc<dyn Store>, seal: &CountSeal) -> DbResult<()> {
    let key = MetaKey::CountSeal.as_record_id();
    let bytes = record_blob::encode(seal).map_err(marker_error)?;
    info_store
        .set(RecordKey::from_slice(key.as_bytes()), bytes.into())
        .await
        .map(|_| ())
}
