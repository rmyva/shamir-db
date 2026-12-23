//! Pure, versioned codec for the replication redo receipt (S5c-X PR6b-1).
//!
//! The receipt is the durable record of one translated replication batch:
//! identity, the explicit upstream→local version mapping, the translated
//! operations, the exact downstream journal event bytes, timestamp updates,
//! counter deltas, and the apply phase. Persisting it before apply and
//! deleting it after makes follower resume retry-safe.
//!
//! This module is a codec only — no production path writes or reads
//! receipts in this PR; PR6b-2 activates the writer/reader.

use crate::meta::MetaKey;
use crate::record_blob::{self, RecordBlobError};
use rustc_hash::FxHasher;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Structural cap on `mapping`, `downstream_events` and `timestamps`:
/// at most this many events per receipt batch. The apply path also cuts
/// batches at this many list entries in total; one event may exceed that.
pub const MAX_RECEIPT_EVENTS: usize = 4096;
/// Structural cap on translated operations per receipt: above what one
/// 16 MiB journal event can carry (a change takes at least 24 bytes there).
pub const MAX_RECEIPT_OPS: usize = 1 << 20;
/// Size the apply path aims at when it cuts a batch into receipts. One event
/// is never split, so a receipt of a single event may be larger.
pub const TARGET_RECEIPT_BYTES: usize = 8 * 1024 * 1024;
/// Hard cap on one stored receipt record. Enforced BEFORE any decoding, so an
/// oversize blob never reaches the payload decoder (the structural bounds
/// above are re-checked after a decode that stayed inside this cap). Fits any
/// single event a source can serve: at most 16 MiB in its journal, up to three
/// times that once field ids are translated, and held twice (`ops` and
/// `downstream_events`).
pub const MAX_RECEIPT_BYTES: usize = 128 * 1024 * 1024;

/// Name every receipt-codec refusal carries.
const RECEIPT_RECORD: &str = "replication receipt";

/// Where the batch is in the apply pipeline. Advances strictly
/// `Prepared` → `Materialized` → `Checkpointed`; each advance is a full
/// receipt rewrite (records are not updated in place).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum ReceiptPhase {
    /// Recorded before anything is applied; resume starts (or restarts)
    /// materialization.
    Prepared,
    /// History rows + journal events written, published floor not yet
    /// advanced; resume re-publishes idempotently.
    Materialized,
    /// Bookmark/floor advanced and the receipt is about to be deleted;
    /// observed only transiently.
    Checkpointed,
}

/// One upstream → local version translation. The mapping is an EXPLICIT
/// list (not a range) so skipped or non-contiguous upstream inputs remain
/// representable; entries may legitimately be empty or non-contiguous.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ReceiptVersionMapping {
    pub upstream_version: u64,
    pub local_version: u64,
}

/// One translated operation. `value: None` is a delete/tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ReceiptOp {
    pub table: String,
    pub key: Vec<u8>,
    pub value: Option<Vec<u8>>,
}

/// A field-name binding used by the batch's translated records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ReceiptBinding {
    pub interned_id: u64,
    pub name: String,
}

/// A local-history timestamp update performed by the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ReceiptTimestamp {
    pub local_version: u64,
    pub ts_ms: u64,
}

/// Counter before/after pair for one counter table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ReceiptCounterDelta {
    pub table: String,
    pub before: u64,
    pub after: u64,
}

/// The durable record of one outstanding replication redo batch
/// (S5c-X PR6b-1). Identity = lineage + upstream epoch + predecessor
/// bookmark + upstream version range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct ReplicationReceipt {
    /// Upstream lineage this batch belongs to.
    pub lineage_id: [u8; 16],
    /// Upstream history epoch at batch production.
    pub upstream_epoch: u64,
    /// Bookmark value that was current BEFORE this batch: the resume
    /// rollback point if the whole batch is discarded.
    pub predecessor_bookmark: u64,
    /// First upstream `commit_version` covered by this batch (inclusive).
    pub upstream_start: u64,
    /// Last upstream `commit_version` covered by this batch (inclusive).
    pub upstream_end: u64,
    /// Explicit upstream→local version translations (see
    /// [`ReceiptVersionMapping`]).
    pub mapping: Vec<ReceiptVersionMapping>,
    /// Immutable translated operations (see [`ReceiptOp`]).
    pub ops: Vec<ReceiptOp>,
    /// Number of entries of `ops` belonging to each event, in order
    /// (parallel to `mapping`; the entries sum to `ops.len()`).
    pub ops_per_event: Vec<u32>,
    /// Field-name bindings referenced by the translated records.
    pub bindings: Vec<ReceiptBinding>,
    /// The exact downstream journal event bytes produced for this batch;
    /// re-append on resume without re-translation.
    pub downstream_events: Vec<Vec<u8>>,
    /// Local timestamp updates performed by the batch.
    pub timestamps: Vec<ReceiptTimestamp>,
    /// Absolute before/after counter values per touched counter table.
    pub counters: Vec<ReceiptCounterDelta>,
    /// Current phase in the `Prepared → Materialized → Checkpointed`
    /// pipeline.
    pub phase: ReceiptPhase,
}

/// Domain-separated, deterministic NON-cryptographic idempotency id.
///
/// It deduplicates retries and binds a receipt's identity: a receipt's
/// bytes always hash to the id it is stored under. Corruption detection is
/// the envelope's job, not this hash's.
pub fn receipt_id(receipt: &ReplicationReceipt) -> [u8; 16] {
    let mut first = FxHasher::default();
    "SDB2-RRC-V1-A".hash(&mut first);
    receipt.hash(&mut first);
    let mut second = FxHasher::default();
    "SDB2-RRC-V1-B".hash(&mut second);
    receipt.hash(&mut second);
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&first.finish().to_le_bytes());
    id[8..].copy_from_slice(&second.finish().to_le_bytes());
    id
}

/// Structural + range sanity validation. Deliberately NOT over-restrictive:
/// the mapping list may be empty or non-contiguous and the lineage is not
/// checked for emptiness; only the structural bounds and
/// `upstream_end >= upstream_start` are enforced.
fn validate(receipt: &ReplicationReceipt) -> DbResult<()> {
    if receipt.mapping.len() > MAX_RECEIPT_EVENTS
        || receipt.downstream_events.len() > MAX_RECEIPT_EVENTS
        || receipt.timestamps.len() > MAX_RECEIPT_EVENTS
        || receipt.ops.len() > MAX_RECEIPT_OPS
    {
        return Err(DbError::Storage(
            "replication receipt exceeds structural size bounds".into(),
        ));
    }
    if receipt.upstream_end < receipt.upstream_start {
        return Err(DbError::Storage("invalid upstream range".into()));
    }
    if receipt.ops_per_event.len() != receipt.mapping.len() {
        return Err(DbError::Storage(
            "replication receipt ops_per_event must parallel mapping".into(),
        ));
    }
    if receipt
        .ops_per_event
        .iter()
        .map(|&count| count as usize)
        .sum::<usize>()
        != receipt.ops.len()
    {
        return Err(DbError::Storage(
            "replication receipt ops_per_event must sum to ops.len()".into(),
        ));
    }
    Ok(())
}

/// Encode a receipt after validation: one versioned Postcard payload
/// (crate::record_blob) inside the metadata envelope. The payload's own
/// generation byte is what tells a postcard-era record from a pre-migration
/// one, so the same binary that writes a receipt can always recover it. A
/// record above [`MAX_RECEIPT_BYTES`] is refused here: once stored it could
/// never be read back.
pub fn encode_receipt(receipt: &ReplicationReceipt) -> DbResult<Vec<u8>> {
    validate(receipt)?;
    encode_within(receipt, MAX_RECEIPT_BYTES)
}

/// [`encode_receipt`]'s size gate with an explicit cap.
pub(crate) fn encode_within(receipt: &ReplicationReceipt, max_bytes: usize) -> DbResult<Vec<u8>> {
    let bytes = record_blob::encode(receipt)
        .map_err(|error| record_blob::storage_error(RECEIPT_RECORD, error))?;
    if bytes.len() > max_bytes {
        let error = RecordBlobError::TooLarge {
            len: bytes.len(),
            max_bytes,
        };
        return Err(record_blob::storage_error(RECEIPT_RECORD, error));
    }
    Ok(bytes)
}

/// Decode and fully verify a receipt: the record must be a postcard-era
/// payload of exactly one value (the [`MAX_RECEIPT_BYTES`] budget is
/// checked before anything is decoded), the structural bounds and range
/// sanity are re-checked, and the decoded bytes must hash to `id` (identity
/// binding).
pub fn decode_receipt(id: &[u8; 16], bytes: &[u8]) -> DbResult<ReplicationReceipt> {
    let receipt: ReplicationReceipt = record_blob::decode(bytes, MAX_RECEIPT_BYTES)
        .map_err(|error| record_blob::storage_error(RECEIPT_RECORD, error))?;
    validate(&receipt)?;
    if receipt_id(&receipt) != *id {
        return Err(DbError::Storage(
            "replication receipt codec: receipt id mismatch".into(),
        ));
    }
    Ok(receipt)
}

// ── Writer helpers (S5c-X PR6b-2) ─────────────────────────────────────
//
// Production, follower-path-only accessors around the codec above. None of
// them flushes: callers either flush explicitly or stage the write inside a
// repository-wide atomic batch.

/// The `__tx__` info-store key the outstanding receipt lives under.
// Cross-crate seam: tx replication checkpointing keys receipts.
pub fn receipt_key() -> RecordKey {
    RecordKey::from_slice(MetaKey::ReplicationReceipt.as_record_id().as_bytes())
}

/// Strictly decode the receipt stored under `receipt_key()` and bound to
/// `id`. `Ok(None)` when no receipt is stored.
// Cross-crate seam: tx recovery and replication resume read it.
pub async fn load_outstanding_receipt(
    info: &Arc<dyn Store>,
    id: &[u8; 16],
) -> DbResult<Option<ReplicationReceipt>> {
    let bytes = match info.get(receipt_key()).await {
        Ok(bytes) => bytes,
        Err(DbError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    decode_receipt(id, &bytes).map(Some)
}
