//! Bookmark v3 (S5c-X PR6b-1/PR6b-3): fence/bookmark/clean-horizon J plus an
//! OPTIONAL outstanding receipt reference. The receipt protocol is the ONLY
//! follower apply protocol: the record at the bookmark key is either a valid
//! v3 envelope, absent, or REFUSED with a typed
//! [`DbError::FollowerStateRefused`] — there is no legacy-read fallback and
//! no migration anywhere.

use crate::meta::repl::fence_record::FenceRecord;
use crate::meta::repl::receipt::{decode_receipt, receipt_key};
use crate::meta::{MetaEnvelope, MetaKey};
use crate::record_blob;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult, FollowerRefusalReason};
use shamir_storage::types::{RecordKey, Store};
use std::sync::Arc;

/// Bookmark v3 record: everything v2 carried plus an optional reference to
/// the outstanding replication redo receipt (see
/// [`crate::meta::repl::receipt`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkV3 {
    pub fence: Option<FenceRecord>,
    pub bookmark: u64,
    pub clean_through: Option<u64>,
    pub outstanding_receipt: Option<[u8; 16]>,
}

/// Durable follower-role classification of the bookmark record at open /
/// first follower admission.
#[derive(Debug)]
pub enum FollowerBookmarkState {
    /// A valid v3 record exists: the repo is a durably identified follower.
    Native(BookmarkV3),
    /// No bookmark record and no durable allocation floor: eligible for
    /// explicit fresh follower initialization (adoption writes v3 first).
    Fresh,
    /// No bookmark record with a durable `LastCommittedVersion` floor > 0:
    /// unowned history. A LEADER with this state must still open; an attempt
    /// to adopt/apply as a follower is refused (reseed required).
    FloorWithoutBookmark { floor: u64 },
}

fn key() -> RecordKey {
    RecordKey::from_slice(MetaKey::ReplicationBookmark.as_record_id().as_bytes())
}

/// Name every bookmark-codec refusal carries.
const BOOKMARK_RECORD: &str = "replication bookmark";

/// Byte budget of the bookmark record, enforced before decoding.
const MAX_BOOKMARK_RECORD_BYTES: usize = 256;

/// Whole-record length of the pre-v1 fixed-width `u64` bookmark record (a
/// property of the OLD format's own framing, so it keeps identifying those
/// records whatever the current envelope does).
const LEGACY_FIXED_WIDTH_LEN: usize = 22;

/// Leading tuple versions of the retired typed payloads (pre-v1 `u64` aside:
/// v1 was `(u16, FenceRecord)`, v2 `(u16, (Option<FenceRecord>, u64,
/// Option<u64>))`, v3 the pre-Postcard record).
const LEGACY_TUPLE_VERSIONS: [u16; 3] = [1, 2, 3];

fn codec_error(error: record_blob::RecordBlobError) -> DbError {
    record_blob::storage_error(BOOKMARK_RECORD, error)
}

/// Why these bytes are refused. A record that still decrypts to one of the
/// retired shapes is a legacy-format refusal (re-seed from the leader);
/// anything else is malformed/unknown.
///
/// Every probe below asks only about facts of the OLD formats — a whole-record
/// length, a retired leading tuple version, an earlier payload generation — so
/// the verdict does not depend on the current envelope's framing. None of them
/// can produce a value: classification runs only after the strict decode has
/// already refused the record.
fn refusal_reason(bytes: &[u8]) -> FollowerRefusalReason {
    let bare_u64 = MetaEnvelope::<u64>::open_exact(bytes).is_ok();
    let retired_version = MetaEnvelope::<u16>::open(bytes)
        .is_ok_and(|version| LEGACY_TUPLE_VERSIONS.contains(&version));
    let retired_generation = record_blob::generation_of(bytes)
        .is_some_and(|generation| generation < record_blob::GENERATION);
    if bare_u64 || retired_version || retired_generation || bytes.len() == LEGACY_FIXED_WIDTH_LEN {
        FollowerRefusalReason::LegacyBookmarkFormat
    } else {
        FollowerRefusalReason::MalformedBookmark
    }
}

/// Encode a bookmark v3 record as one versioned Postcard payload
/// (crate::record_blob) inside the metadata envelope.
pub fn encode_bookmark_v3(record: &BookmarkV3) -> DbResult<Vec<u8>> {
    check_fence_agrees(record)?;
    record_blob::encode(record).map_err(codec_error)
}

fn check_fence_agrees(record: &BookmarkV3) -> DbResult<()> {
    if record
        .fence
        .as_ref()
        .is_some_and(|fence| fence.bookmark != record.bookmark)
    {
        return Err(DbError::Storage(
            "bookmark v3: fence.bookmark disagrees with the flat bookmark".into(),
        ));
    }
    Ok(())
}

/// Decode a bookmark v3 record. Only a postcard-era payload decodes: an
/// earlier typed record, a torn record and any byte after the payload are
/// typed refusals, and the fence/bookmark consistency invariant is re-checked.
pub fn decode_bookmark_v3(bytes: &[u8]) -> DbResult<BookmarkV3> {
    let record: BookmarkV3 =
        record_blob::decode(bytes, MAX_BOOKMARK_RECORD_BYTES).map_err(codec_error)?;
    check_fence_agrees(&record)?;
    Ok(record)
}

/// Strict v3-only read of the bookmark key: `None` when absent; the decoded
/// record when v3; a typed [`DbError::FollowerStateRefused`] for ANY other
/// bytes (legacy formats and malformed/unknown records alike — a malformed
/// record is never treated as absent). The single strict-read helper for the
/// crate: the projection loaders in `crate::meta::repl_bookmark` and the
/// writer below share this reason logic.
pub(crate) async fn read_strict_record(info: &Arc<dyn Store>) -> DbResult<Option<BookmarkV3>> {
    let bytes = match info.get(key()).await {
        Ok(bytes) => bytes,
        Err(DbError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    // A record that does not decode is never treated as absent: it is a typed
    // format/corruption refusal (state-table row "malformed, truncated or
    // unknown-version"), classified as legacy or malformed from the bytes
    // alone.
    decode_bookmark_v3(&bytes)
        .map(Some)
        .map_err(|_| DbError::FollowerStateRefused {
            reason: refusal_reason(&bytes),
        })
}

/// Strict v3-only loader. `Ok(None)` on an absent key; anything that is not
/// a valid v3 record is refused (see `read_strict_record`).
pub async fn load_bookmark_v3(info: &Arc<dyn Store>) -> DbResult<Option<BookmarkV3>> {
    read_strict_record(info).await
}

/// Classify the durable follower-role state (see
/// [`FollowerBookmarkState`]). Absent bookmark + a durable
/// `LastCommittedVersion` floor is `FloorWithoutBookmark`; absent bookmark
/// and no floor is `Fresh`. Malformed/legacy records fail closed.
pub async fn classify_follower_bookmark(info: &Arc<dyn Store>) -> DbResult<FollowerBookmarkState> {
    match read_strict_record(info).await? {
        Some(record) => Ok(FollowerBookmarkState::Native(record)),
        None => {
            let floor = crate::meta::recovery_marker::load_last_committed(info)
                .await?
                .unwrap_or(0);
            if floor > 0 {
                Ok(FollowerBookmarkState::FloorWithoutBookmark { floor })
            } else {
                Ok(FollowerBookmarkState::Fresh)
            }
        }
    }
}

/// True when `v3`'s outstanding-receipt pointer (if any) resolves to a stored
/// receipt that is not `Checkpointed`. A MISSING receipt and an UNDECODABLE
/// (corrupt) one are equally unresolved: both are terminal durable corruption
/// and admission-time resume must refuse them. Only transient store I/O
/// errors propagate as `Err`.
pub async fn receipt_pointer_resolves(info: &Arc<dyn Store>, v3: &BookmarkV3) -> DbResult<bool> {
    let Some(id) = v3.outstanding_receipt else {
        return Ok(true);
    };
    let bytes = match info.get(receipt_key()).await {
        Err(DbError::NotFound(_)) => return Ok(false),
        Err(error) => return Err(error),
        Ok(bytes) => bytes,
    };
    match decode_receipt(&id, &bytes) {
        Ok(receipt) => Ok(receipt.phase != crate::meta::repl::ReceiptPhase::Checkpointed),
        // Corrupt bytes are durable corruption, not a transient failure.
        Err(_) => Ok(false),
    }
}

/// Persist a bookmark v3 record (set + flush). The flush makes the bookmark
/// advance itself a durability boundary; the receipt pipeline's atomic batches
/// stage the encoded record directly and flush separately.
pub async fn save_bookmark_v3(info: &Arc<dyn Store>, record: &BookmarkV3) -> DbResult<()> {
    let bytes = encode_bookmark_v3(record)?;
    info.set(key(), Bytes::from(bytes)).await?;
    info.flush().await
}
