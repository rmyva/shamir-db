//! Transactional WAL entry format (V2) — the only live WAL entry format.
//!
//! V2 carries **inline body** for every mutating op so MVCC recovery
//! can replay uncommitted transactions after a crash where the
//! data_store update never landed. The body bytes are the exact
//! payload the tx intended to write.
//!
//! Frames are self-describing: every V2 entry is prefixed with the
//! `WAL2` magic, so recovery identifies a frame without decoding its body.
//!
//! ## Envelope
//!
//! V2 entries are wrapped in a tiny inline envelope so future schema
//! migrations can dispatch on `version`:
//!
//! ```text
//!   [magic: 4 bytes "WAL2"] [version: u8] [postcard body...]
//! ```
//!
//! Yes, this is the same shape as `shamir_engine::meta::MetaEnvelope`.
//! We do not depend on shamir-engine from shamir-wal (engine already
//! depends on us); inlining 10 lines of magic-byte handling is
//! cleaner than reverse-extracting MetaEnvelope into shamir-types.
//! See architectural-decisions.md if we revisit.
//!
//! ## Version history and the old-format refusal
//!
//! * **5** — current. The version 4 body, whose ops may also carry
//!   [`WalOpV2::TableIncarnation`].
//! * **4** — still decoded. Postcard body (`docs/dev-artifacts/design/
//!   bincode-to-postcard.md`, lane 1). It names tables by token alone, so
//!   its ops apply to whatever holds the name. Decoded through the strict
//!   `shamir_types::codecs::basic::postcard::from_bytes`, which refuses an
//!   input over [`WAL_V2_MAX_BODY_BYTES`], a truncated body and a body with
//!   bytes the value did not consume.
//! * **3** — journal-event header over a bincode body (S5c-X I1).
//! * **2** — `interner_delta` over a bincode body (Stage A2), no event.
//! * **1** — bincode body in two historical layouts (pre/post HIGH-5).
//!
//! Versions 1-3 are **refused, not decoded**: this is an alpha release with
//! no in-place upgrade path (export/import between alphas), so a stale
//! segment answers with the typed [`WAL_OLD_FORMAT_REFUSAL`] error that names
//! the version. Keeping a bincode reader alive would mean keeping the
//! dependency and its RUSTSEC advisory for a format no supported build can
//! write.

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::codecs::basic::postcard::from_bytes;
use shamir_types::types::record_id::RecordId;

use crate::event_header::WalEventHeader;

pub const WAL_V2_MAGIC: [u8; 4] = *b"WAL2";
/// Current version written by `encode`: a postcard body.
///
/// Bumped from 4 to 5 by [`WalOpV2::TableIncarnation`]; the body layout is
/// otherwise unchanged. Bumped from 3 to 4 by the bincode-to-postcard migration. Version 3 carried
/// the journal-event header (`event`, S5c-X I1), version 2 carried
/// `interner_delta` (Stage A2), version 1 predates `commit_version` — all
/// three had a bincode body and are refused (see the module docs).
pub const WAL_V2_VERSION: u8 = 5;

/// Oldest version still decoded: the postcard body without table incarnations.
pub(crate) const WAL_V2_VERSION_NAME_ONLY: u8 = 4;

/// Highest body version that used bincode. Every entry at or below this
/// version is refused with [`WAL_OLD_FORMAT_REFUSAL`] instead of decoded.
pub(crate) const WAL_V2_LAST_BINCODE_VERSION: u8 = 3;

/// Version 2 - bincode body with `interner_delta`, no `event` field. Named by
/// the old-format refusal fixtures; nothing decodes it any more.
#[cfg(test)]
pub(crate) const WAL_V2_VERSION_PRE_EVENT: u8 = 2;

/// Version 1 - bincode body in both historical layouts, no `interner_delta`.
/// Named by the old-format refusal fixtures; nothing decodes it any more.
#[cfg(test)]
pub(crate) const WAL_V2_VERSION_LEGACY: u8 = 1;

/// Largest body `decode` will consider before refusing it.
///
/// Mirrors the 64 MiB payload cap of the frame reader
/// (`segment::frame_reader::MAX_FRAME_BYTES`), so a frame that came through
/// the reader is always inside it; the cap is what stops a direct caller from
/// handing a hostile oversized slice to the decoder.
pub const WAL_V2_MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Stable marker of the refusal raised for a WAL body written by a release
/// that predates [`WAL_V2_VERSION`].
///
/// The full message is `unsupported old WAL format version <n>: export and
/// import`. Callers classify structurally with
/// [`WalEntryV2::is_old_format_refusal`] rather than matching prose.
pub const WAL_OLD_FORMAT_REFUSAL: &str = "unsupported old WAL format";

/// One mutating operation buffered inside a transactional WAL entry.
///
/// Each variant carries the full payload required for forward-fix
/// recovery — no read from data_store / info_store needed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum WalOpV2 {
    /// Insert or overwrite a record. `body` is the exact bytes
    /// the data_store should hold after this op is applied.
    Put {
        /// Interned identifier of the table this rid belongs to.
        /// Recovery resolves the target data_store via this token
        /// (RepoInstance::per_table_mvcc or similar lookup).
        table_id_interned: u64,
        rid: RecordId,
        #[serde(with = "serde_bytes_bytes")]
        body: Bytes,
    },

    /// Delete a record.
    Delete {
        /// Interned identifier of the table — see [`Put::table_id_interned`].
        table_id_interned: u64,
        rid: RecordId,
    },

    /// Insert/overwrite an index posting under the supplied complete `key`.
    ///
    /// `idx_id` is reserved: current producers emit `0`, and recovery ignores
    /// it and applies the complete supplied key to the table's info_store.
    IndexPut {
        /// Interned table identifier so recovery can resolve the
        /// table's info_store. Indexes live alongside data — per-table
        /// info_store hosts all postings.
        table_id_interned: u64,
        idx_id: u32,
        #[serde(with = "serde_bytes_bytes")]
        key: Bytes,
        #[serde(with = "serde_bytes_bytes")]
        value: Bytes,
    },

    /// Remove an index posting.
    ///
    /// Same `idx_id` invariant as [`IndexPut`](WalOpV2::IndexPut).
    IndexDel {
        table_id_interned: u64,
        idx_id: u32,
        #[serde(with = "serde_bytes_bytes")]
        key: Bytes,
    },

    /// Merge tx-local interner overlay entries into the base
    /// interner. `(id, name)` tuples committed under the same
    /// id-namespace the tx allocated against.
    InternerOverlayMerge { entries: Vec<(u64, String)> },

    /// Net counter delta to apply (e.g. +N for batch insert, -K for
    /// batch delete). Per (interned) table id.
    CounterDelta { table_id_interned: u64, delta: i64 },

    /// Which table of this name the entry's ops for `table_id_interned` were
    /// written against. A table of the same name created later must not
    /// receive them. Appended last: postcard numbers variants by position.
    TableIncarnation {
        table_id_interned: u64,
        incarnation: RecordId,
    },
}

impl WalOpV2 {
    /// The table this op belongs to; `None` for a repo-wide op.
    pub fn table_token(&self) -> Option<u64> {
        match self {
            Self::Put {
                table_id_interned, ..
            }
            | Self::Delete {
                table_id_interned, ..
            }
            | Self::IndexPut {
                table_id_interned, ..
            }
            | Self::IndexDel {
                table_id_interned, ..
            }
            | Self::CounterDelta {
                table_id_interned, ..
            }
            | Self::TableIncarnation {
                table_id_interned, ..
            } => Some(*table_id_interned),
            Self::InternerOverlayMerge { .. } => None,
        }
    }

    /// Exact postcard length of this operation in a `WalEntryV2::ops` vector.
    pub fn encoded_len(&self) -> usize {
        postcard::to_stdvec(self)
            .expect("postcard cannot fail while serializing WalOpV2")
            .len()
    }
}

/// Helper that serializes `bytes::Bytes` through serde_bytes
/// (because `Bytes` does not impl Serialize directly).
mod serde_bytes_bytes {
    use bytes::Bytes;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(b: &Bytes, s: S) -> Result<S::Ok, S::Error> {
        serde_bytes::Bytes::new(b.as_ref()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        let bb = serde_bytes::ByteBuf::deserialize(d)?;
        Ok(Bytes::from(bb.into_vec()))
    }
}

/// One transactional WAL entry — a list of `WalOpV2`s that must
/// be applied atomically on recovery.
///
/// `commit_version` carries the MVCC commit version this tx was
/// assigned in Phase 3 of `commit_tx`. Recovery sorts inflight
/// entries by this field so multi-tx replay applies them in the
/// same order the original commit pipeline did — `txn_id` is NOT a
/// safe proxy because `txn_id != commit_version`.
///
/// Entries authored before Stage 7.1's HIGH-5 fix carry
/// `commit_version = 0`. Such an entry is still writable today (a
/// hand-built fixture, or a crash-path entry pinned before the
/// version was stamped), so replay must keep sorting it first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WalEntryV2 {
    pub txn_id: u64,
    /// Interned repo identifier — same `Interner` that names the
    /// fields in `WalOpV2::Put.body`.
    pub repo_id_interned: u64,
    pub started_at_ns: u64,
    /// MVCC commit version assigned in commit Phase 3. Zero when
    /// unset (hand-built test fixtures that don't care about replay
    /// order, or an entry pinned before Phase 3 stamped it).
    pub commit_version: u64,
    pub ops: Vec<WalOpV2>,
    /// Interner delta: `(table_token, field_name, intern_id)` triples
    /// added to the base interner during this tx commit. Empty for
    /// entries authored before A3 plumbed the delta from
    /// `commit_interner_overlay`.
    pub interner_delta: Vec<(u64, String, u64)>,
    /// Journal-event header. `None` for an entry whose commit did not stamp
    /// one: no journal event can be derived from it
    /// (`shamir_tx::event_from_wal_entry` returns `None`; recovery treats the
    /// commit conservatively as "unknown").
    pub event: Option<WalEventHeader>,
}

/// Why a byte buffer is not a WAL frame header at all.
enum FrameHeaderProblem {
    /// Shorter than the 5-byte `[magic][version]` header.
    TooShort,
    /// The first four bytes are not [`WAL_V2_MAGIC`].
    BadMagic([u8; 4]),
}

impl FrameHeaderProblem {
    fn message(&self) -> String {
        match self {
            Self::TooShort => "too short".to_string(),
            Self::BadMagic(magic) => format!("bad magic {magic:?}"),
        }
    }
}

/// Body version a frame header promises.
fn frame_version(bytes: &[u8]) -> Result<u8, FrameHeaderProblem> {
    if bytes.len() < 5 {
        return Err(FrameHeaderProblem::TooShort);
    }
    if bytes[..4] != WAL_V2_MAGIC {
        return Err(FrameHeaderProblem::BadMagic([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]));
    }
    Ok(bytes[4])
}

/// Typed refusal for a body version this build does not decode, naming the
/// version it found.
fn version_refusal(context: &str, version: u8) -> DbError {
    if version <= WAL_V2_LAST_BINCODE_VERSION {
        DbError::Codec(format!(
            "{context}: {WAL_OLD_FORMAT_REFUSAL} version {version}: export and import"
        ))
    } else {
        DbError::Codec(format!(
            "{context}: unsupported version {version} (this build writes version {WAL_V2_VERSION})"
        ))
    }
}

impl WalEntryV2 {
    /// Construct an entry with `commit_version = 0` — callers that
    /// know their version (the commit pipeline) should set it via
    /// [`with_commit_version`](Self::with_commit_version) or
    /// assign the public field after construction. Recovery does
    /// not require `commit_version != 0` but replay order is
    /// undefined across legacy and newly-versioned entries when
    /// both kinds are mixed.
    pub fn new(txn_id: u64, repo_id_interned: u64, ops: Vec<WalOpV2>) -> Self {
        let started_at_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Self {
            txn_id,
            repo_id_interned,
            started_at_ns,
            commit_version: 0,
            ops,
            interner_delta: vec![],
            event: None,
        }
    }

    /// Wall-clock milliseconds of the commit, if the entry carries them.
    pub fn committed_at_ms(&self) -> Option<u64> {
        let event = self.event.as_ref()?;
        Some(event.timestamp_ns / 1_000_000).filter(|ms| *ms > 0)
    }

    /// Builder-style setter for the journal-event header. The commit pipeline
    /// stamps this BEFORE persisting the entry so the journal event stays
    /// derivable from the WAL alone (S5c-X I1).
    pub fn with_event_header(mut self, event: WalEventHeader) -> Self {
        self.event = Some(event);
        self
    }

    /// Builder-style setter for `commit_version`. Used by the
    /// commit pipeline to stamp the MVCC version assigned in
    /// Phase 3 onto the entry before
    /// [`shamir_tx::RepoWalManager::begin`] persists it.
    pub fn with_commit_version(mut self, commit_version: u64) -> Self {
        self.commit_version = commit_version;
        self
    }

    /// Exact length of `encode()` without keeping the encoded body.
    ///
    /// Postcard has no counting sink, so the body is materialised and dropped:
    /// the length is exact by construction rather than derived from a model.
    pub fn encoded_len(&self) -> DbResult<usize> {
        let body =
            postcard::to_stdvec(self).map_err(|e| DbError::Codec(format!("wal_v2 encode: {e}")))?;
        Ok(5 + body.len())
    }

    /// Encode as `[magic][version][postcard body]`.
    ///
    /// The output is a complete encoded entry; validating only its header does
    /// not validate its body.
    pub fn encode(&self) -> DbResult<Vec<u8>> {
        let body =
            postcard::to_stdvec(self).map_err(|e| DbError::Codec(format!("wal_v2 encode: {e}")))?;
        let mut out = Vec::with_capacity(5 + body.len());
        out.extend_from_slice(&WAL_V2_MAGIC);
        out.push(WAL_V2_VERSION);
        out.extend_from_slice(&body);
        Ok(out)
    }

    fn decodes(version: u8) -> bool {
        version == WAL_V2_VERSION || version == WAL_V2_VERSION_NAME_ONLY
    }

    /// Validate only `[magic][version]`; the body is not inspected.
    ///
    /// A version this build does not decode is refused here too, so an
    /// old-format payload is rejected by the append path (which validates the
    /// header before sequencing or touching the file) instead of being written
    /// as a frame replay would later hard-fail on.
    pub fn validate_frame_header(bytes: &[u8]) -> DbResult<()> {
        let version = match frame_version(bytes) {
            Ok(version) => version,
            Err(problem) => {
                return Err(DbError::Internal(format!(
                    "wal_v2 header: {}",
                    problem.message()
                )))
            }
        };
        if Self::decodes(version) {
            Ok(())
        } else {
            Err(version_refusal("wal_v2 header", version))
        }
    }

    /// True when `error` is the typed refusal for a WAL body written by a
    /// release that predates [`WAL_V2_VERSION`] (a bincode body, versions
    /// 1-3).
    ///
    /// The classification is marker-based because `DbError` is owned by
    /// `shamir-storage`; this lane cannot add a variant to it.
    pub fn is_old_format_refusal(error: &DbError) -> bool {
        matches!(error, DbError::Codec(text) if text.contains(WAL_OLD_FORMAT_REFUSAL))
    }

    /// Decode from `[magic][version][postcard body]`.
    ///
    /// Versions 4 and [`WAL_V2_VERSION`] are decoded. A version 1-3 frame (bincode body)
    /// answers the typed [`WAL_OLD_FORMAT_REFUSAL`] error naming the version;
    /// any other version is an unsupported-version decode error. The body is
    /// decoded strictly: it must be at most [`WAL_V2_MAX_BODY_BYTES`], must not
    /// end mid-value, and must consume the rest of the frame exactly, so
    /// trailing bytes never again decode as the same entry.
    pub fn decode(bytes: &[u8]) -> DbResult<Self> {
        let version = frame_version(bytes)
            .map_err(|problem| DbError::Codec(format!("wal_v2 decode: {}", problem.message())))?;
        if !Self::decodes(version) {
            return Err(version_refusal("wal_v2 decode", version));
        }
        from_bytes::<Self>(&bytes[5..], WAL_V2_MAX_BODY_BYTES)
            .map_err(|e| DbError::Codec(format!("wal_v2 decode v{version}: {e}")))
    }
}
