//! Per-table buffer config persistence + load on open.
//!
//! The three live `MemBufferConfig` members (max_bytes, max_entries,
//! ttl_ms) are tunable per-table via DDL; the flush knobs are
//! construction-time settings of an embedded write-back `MemBufferStore`,
//! not DDL-tunable. The
//! value is persisted under one system record in `info_store`; loaded
//! on `TableManager::create`; applied hot-reload-style to the records
//! store and `__info__` via `Store::apply_buffer_config`.
//!
//! Stored-row format: rows with DEFAULT flush knobs carry payload
//! schema version 2 and persist only the live members (max_bytes,
//! max_entries, ttl_ms) — the server default backend is a read cache
//! without a background flusher, so the knobs are inert there. A
//! config whose flush knobs differ from the defaults keeps the full
//! five-field version-1 row: for a genuinely write-back embedded
//! `MemBufferStore` those knobs drive the background flusher
//! (`apply_buffer_config` hot-reloads them), so they must survive.
//! Version-1 rows always decode exactly, all five fields.

use shamir_engine_repo::meta::{MetaEnvelope, MetaError, MetaKey};
use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_membuffer::MemBufferConfig;
use shamir_storage::types::{RecordKey, Store};

/// Payload schema version 1: all five `MemBufferConfig` fields, in
/// declaration order (max_bytes, max_entries, ttl_ms, flush_interval_ms,
/// flush_batch_size) as positional Postcard.
const PAYLOAD_V1: u16 = 1;
/// Payload schema version 2: only the three live members
/// (max_bytes, max_entries, ttl_ms) as positional Postcard. Written
/// when the flush knobs sit at their defaults (inert on the read-cache
/// server backend).
const PAYLOAD_V2: u16 = 2;

/// System record-key used to persist the per-table buffer config.
/// Built alloc-free via [`RecordKey::from_slice`] — the 16-byte system
/// `RecordId` inlines (no heap `Bytes::copy_from_slice`).
fn buffer_config_key() -> RecordKey {
    RecordKey::from_slice(MetaKey::BufferConfig.as_record_id().as_bytes())
}

fn convert(err: MetaError) -> DbError {
    DbError::Codec(format!("buffer_config codec: {err}"))
}

/// Version-1 payload: the full five-field layout older releases wrote.
/// Positional Postcard — field ORDER is the wire contract.
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredV1 {
    max_bytes: usize,
    max_entries: usize,
    ttl_ms: Option<u64>,
    flush_interval_ms: u64,
    flush_batch_size: usize,
}

/// Version-2 payload: the three live members only.
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredV2 {
    max_bytes: usize,
    max_entries: usize,
    ttl_ms: Option<u64>,
}

impl From<StoredV1> for MemBufferConfig {
    fn from(v1: StoredV1) -> Self {
        // A v1 row is decoded EXACTLY: for a write-back embedded store
        // its flush knobs drive the background flusher, so nothing is
        // substituted.
        MemBufferConfig {
            max_bytes: v1.max_bytes,
            max_entries: v1.max_entries,
            ttl_ms: v1.ttl_ms,
            flush_interval_ms: v1.flush_interval_ms,
            flush_batch_size: v1.flush_batch_size,
        }
    }
}

impl From<StoredV2> for MemBufferConfig {
    fn from(v2: StoredV2) -> Self {
        MemBufferConfig {
            max_bytes: v2.max_bytes,
            max_entries: v2.max_entries,
            ttl_ms: v2.ttl_ms,
            ..MemBufferConfig::default()
        }
    }
}

/// Read the persisted buffer config for the table whose
/// `info_store` is given. Returns `None` if no DDL has set one
/// (caller should fall back to whatever default came from the
/// factory).
///
/// Decode tries the reduced version-2 payload first and falls back to
/// the exact five-field version-1 payload on `UnsupportedVersion(1)`;
/// a v1 row keeps its flush knobs. Anything else fails closed with a
/// coded [`DbError::Codec`].
pub async fn load(info_store: &Arc<dyn Store>) -> DbResult<Option<MemBufferConfig>> {
    let key = buffer_config_key();
    match info_store.get(key).await {
        Ok(bytes) => {
            let cfg = decode_stored(&bytes)?;
            Ok(Some(cfg))
        }
        Err(DbError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

fn decode_stored(bytes: &[u8]) -> DbResult<MemBufferConfig> {
    match MetaEnvelope::<StoredV2>::open_accepting_exact(bytes, &[PAYLOAD_V2]) {
        Ok((_, stored)) => Ok(stored.into()),
        Err(MetaError::UnsupportedVersion(PAYLOAD_V1)) => {
            let (_, stored) = MetaEnvelope::<StoredV1>::open_accepting_exact(bytes, &[PAYLOAD_V1])
                .map_err(convert)?;
            Ok(stored.into())
        }
        Err(e) => Err(convert(e)),
    }
}

/// Write a buffer config to the info_store. Does NOT itself apply
/// the config to any live store — the caller (TableManager) is
/// responsible for invoking `Store::apply_buffer_config` on the
/// records and info stores if hot-reload is desired. Flushes: an acknowledged DDL
/// change must not be lost with the write buffer.
///
/// Row shape (see the module header): the reduced version-2 payload
/// when the flush knobs sit at their defaults, the full version-1
/// payload when they do not — a write-back embedded store loses real
/// flusher settings otherwise.
pub async fn save(info_store: &Arc<dyn Store>, cfg: &MemBufferConfig) -> DbResult<()> {
    let default = MemBufferConfig::default();
    let flush_knobs_inert = cfg.flush_interval_ms == default.flush_interval_ms
        && cfg.flush_batch_size == default.flush_batch_size;
    let bytes = if flush_knobs_inert {
        MetaEnvelope::new_with_version(
            PAYLOAD_V2,
            StoredV2 {
                max_bytes: cfg.max_bytes,
                max_entries: cfg.max_entries,
                ttl_ms: cfg.ttl_ms,
            },
        )
        .encode()
    } else {
        MetaEnvelope::new_with_version(
            PAYLOAD_V1,
            StoredV1 {
                max_bytes: cfg.max_bytes,
                max_entries: cfg.max_entries,
                ttl_ms: cfg.ttl_ms,
                flush_interval_ms: cfg.flush_interval_ms,
                flush_batch_size: cfg.flush_batch_size,
            },
        )
        .encode()
    }
    .map_err(convert)?;
    info_store
        .set(buffer_config_key(), Bytes::from(bytes))
        .await?;
    info_store.flush().await
}
