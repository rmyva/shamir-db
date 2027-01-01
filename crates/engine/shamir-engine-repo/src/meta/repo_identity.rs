//! Durable repository incarnation and restore receipt (SEED-1).
//! Callers serialize load/create/bump with the repository's shared marker mutex.
//!
//! Also hosts the lifecycle record for `completed_reseed` speculative
//! replication serving: while a repo serves completed-but-not-yet-covered
//! versions, an unclean end of the process conservatively costs every
//! follower a re-seed. The record is `Armed` before the first speculative
//! page is served (arm + flush strictly precede any served byte) and becomes
//! `Clean` only at a clean shutdown, AFTER journal horizon, allocation
//! settle, data buffers and WAL evidence are all durable — so a surviving
//! `Clean` certificate implies all of them. On open, an `Armed` record with
//! no later `Clean` certificate triggers the history-epoch bump (followers
//! must re-seed). Both records are one versioned Postcard payload
//! (crate::record_blob) inside one `MetaEnvelope` value under one
//! `MetaKey`, written `set` then `flush`.

use rand::TryRngCore;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::meta::MetaKey;
use crate::record_blob;

/// Name every repository-identity refusal carries.
const IDENTITY_RECORD: &str = "repository identity";
/// Byte budget of the repository-identity record, enforced before decoding.
const MAX_IDENTITY_RECORD_BYTES: usize = 256;
/// Name every lifecycle-record refusal carries.
const LIFECYCLE_RECORD: &str = "lifecycle record";
/// Byte budget of the lifecycle record, enforced before decoding.
const MAX_LIFECYCLE_RECORD_BYTES: usize = 64;

/// S5c-X PR7 (leader-side honesty): the lineage id identifies a DURABLE
/// incarnation of the repository. `in_memory` and `hybrid` repositories keep
/// `__tx__` (and therefore this record) in RAM only (`repo_types.rs`'s
/// ephemeral-store routing), so every process start mints a NEW random
/// lineage at epoch 0 — a follower's identity fence then correctly treats the
/// restarted leader as a different history instead of silently continuing.
/// This is deliberate: a NEW lineage (not an epoch bump) is the honest SEED-1
/// reading, because nothing of the previous incarnation survives. Durable
/// (`fjall`) repositories keep their identity across restarts unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoIdentity {
    pub lineage_id: [u8; 16],
    pub history_epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DictionaryFence {
    pub incarnation: [u8; 16],
    pub identity: RepoIdentity,
}

impl DictionaryFence {
    pub fn new(identity: RepoIdentity, incarnation: [u8; 16]) -> Self {
        Self {
            incarnation,
            identity,
        }
    }
}

impl RepoIdentity {
    /// Public identifiers, not credentials. rand 0.9 OsRng uses OS entropy;
    /// entropy failures propagate rather than minting a predictable incarnation.
    pub fn new_lineage_id() -> DbResult<[u8; 16]> {
        let mut id = [0; 16];
        rand::rngs::OsRng
            .try_fill_bytes(&mut id)
            .map_err(|e| DbError::Storage(format!("repository identity entropy: {e}")))?;
        Ok(id)
    }

    // Cross-crate seam: the RepoInstance shell and the tx commit core bump and
    // load the repo identity record.
    pub async fn load_or_create(store: &Arc<dyn Store>) -> DbResult<Self> {
        let (identity, _) = Self::load_record(store, true).await?;
        Ok(identity)
    }

    /// The stored identity, read without writing or flushing; `None` before
    /// the first creation. Every change is a write of this record, so a
    /// reader sees it.
    pub async fn load_stored(store: &Arc<dyn Store>) -> DbResult<Option<Self>> {
        let key = RecordKey::from_slice(MetaKey::RepoIdentity.as_record_id().as_bytes());
        match store.get(key).await {
            Ok(bytes) => Self::decode_record(&bytes).map(|(identity, _)| Some(identity)),
            Err(DbError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    // One atomic store value: the incarnation plus the optional receipt of the
    // operation that bumped it. The strict decode refuses any byte after the
    // payload, so a torn or suffixed record is a typed refusal rather than a
    // truncated read.
    fn decode_record(bytes: &[u8]) -> DbResult<(Self, Option<[u8; 16]>)> {
        record_blob::decode(bytes, MAX_IDENTITY_RECORD_BYTES)
            .map_err(|error| record_blob::storage_error(IDENTITY_RECORD, error))
    }

    pub async fn bump(store: &Arc<dyn Store>, operation: Option<[u8; 16]>) -> DbResult<Self> {
        // `flush_existing: false`: `bump` persists through `save_record_inner`
        // itself.
        let (mut identity, receipt) = Self::load_record(store, false).await?;
        if operation.is_some() && operation == receipt {
            store.flush().await?;
            return Ok(identity);
        }
        identity.history_epoch = identity
            .history_epoch
            .checked_add(1)
            .ok_or_else(|| DbError::Storage("repository history epoch overflow".into()))?;
        if let Some(operation) = operation {
            identity.lineage_id = Self::restore_lineage_id(identity.lineage_id, operation);
        }
        // Negative-control seam (see `SKIP_BUMP_FLUSH_FOR_TEST`): constant-true
        // in production, branch elided unless `test`/`test-util` is on.
        let flush = !(cfg!(any(test, feature = "test-util"))
            && SKIP_BUMP_FLUSH_FOR_TEST.load(std::sync::atomic::Ordering::Acquire));
        Self::save_record_inner(store, identity, operation.or(receipt), flush).await?;
        Ok(identity)
    }

    /// A restore begins a distinct history even when it installs the same
    /// backup again. The receipt short-circuit above keeps marker retries on
    /// the first derived identity. Interpret operation ids and lineage ids as
    /// big-endian integers so wrapping addition is deterministic. Zero is a
    /// valid operation id, but must still move the lineage.
    fn restore_lineage_id(previous: [u8; 16], operation: [u8; 16]) -> [u8; 16] {
        let previous = u128::from_be_bytes(previous);
        let operation = u128::from_be_bytes(operation);
        let next = previous.wrapping_add(operation);
        if next == previous {
            previous.wrapping_add(1).to_be_bytes()
        } else {
            next.to_be_bytes()
        }
    }

    /// `flush_existing` flushes only when a record already existed (the
    /// recovery case); on the NotFound path `save_record` flushes once inside,
    /// so the caller must not flush again.
    async fn load_record(
        store: &Arc<dyn Store>,
        flush_existing: bool,
    ) -> DbResult<(Self, Option<[u8; 16]>)> {
        let key = RecordKey::from_slice(MetaKey::RepoIdentity.as_record_id().as_bytes());
        match store.get(key).await {
            Ok(bytes) => {
                let record = Self::decode_record(&bytes)?;
                if flush_existing {
                    // Also flush an existing record: a preceding
                    // cancelled/failed create may have completed set but not
                    // flush. No caller acknowledges it early.
                    store.flush().await?;
                }
                Ok(record)
            }
            Err(DbError::NotFound(_)) => {
                let identity = Self {
                    lineage_id: Self::new_lineage_id()?,
                    history_epoch: 0,
                };
                Self::save_record(store, identity, None).await?;
                Ok((identity, None))
            }
            Err(e) => Err(e),
        }
    }

    pub async fn save_record(
        store: &Arc<dyn Store>,
        identity: Self,
        receipt: Option<[u8; 16]>,
    ) -> DbResult<()> {
        Self::save_record_inner(store, identity, receipt, true).await
    }

    /// Inner save with a caller-controlled flush: `save_record` (public
    /// behaviour) always flushes; only the `bump` path may skip it, and only
    /// via the negative-control seam below.
    async fn save_record_inner(
        store: &Arc<dyn Store>,
        identity: Self,
        receipt: Option<[u8; 16]>,
        flush: bool,
    ) -> DbResult<()> {
        // One atomic store value includes the bump AND its operation receipt.
        let bytes = record_blob::encode(&(identity, receipt))
            .map_err(|error| record_blob::storage_error(IDENTITY_RECORD, error))?;
        store
            .set(
                RecordKey::from_slice(MetaKey::RepoIdentity.as_record_id().as_bytes()),
                bytes::Bytes::from(bytes),
            )
            .await?;
        if flush {
            store.flush().await?;
        }
        Ok(())
    }
}

/// Negative-control seam for tests: when set, the open-time recovery hook in
/// `RepoInstance::note_unclean_open_bump` skips the unclean history-epoch
/// bump (mirrors `SKIP_S_CLAMP_FOR_TEST` in `replication_bound.rs`). Always
/// compiled; production reads are gated by a constant-false `cfg!(test)` so
/// the branch is elided and no `unused` warning fires on any platform.
#[doc(hidden)]
pub static SKIP_UNCLEAN_EPOCH_BUMP_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Negative-control seam for tests ONLY: when set, `ensure_armed` performs
/// the store `set` but SKIPS the `flush`, so an unclean process end loses the
/// Armed record. Exists solely so the crash tests can prove the arming flush
/// is load-bearing (without it, reopening finds no record and no bump fires).
/// Always compiled; the read site is gated by a constant-false `cfg!(test)`
/// so the branch is elided in production and no `unused` warning fires on any
/// platform. nextest runs each test in its own process, so setting it cannot
/// race any other test.
#[doc(hidden)]
pub static SKIP_ARMING_FLUSH_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Negative-control seam for tests ONLY: when set, `mark_clean` performs the
/// store `set` but SKIPS the `flush`, so an unclean process end loses the
/// Clean certificate. Exists solely so the crash tests can prove the
/// clean-certificate flush is load-bearing (without it, a "Clean" shutdown
/// still costs the reopened repo an epoch bump). Same cfg!(test)/nextest
/// story as `SKIP_ARMING_FLUSH_FOR_TEST`.
#[doc(hidden)]
pub static SKIP_CLEAN_FLUSH_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Negative-control seam for tests ONLY: when set, the actual-bump path of
/// [`RepoIdentity::bump`] skips the flush inside the record save (the
/// idempotent-receipt early return is unaffected), so the bumped epoch can be
/// lost by an unclean process end. Exists solely so the crash tests can prove
/// a torn/lost bump converges (the next open re-derives and re-bumps) instead
/// of corrupting. Same cfg!(test)/nextest story as `SKIP_ARMING_FLUSH_FOR_TEST`.
#[doc(hidden)]
pub static SKIP_BUMP_FLUSH_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Arm/Clean certificate state of the speculative-serve period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifecycleState {
    /// Speculative serving may have happened; an unclean end costs a re-seed.
    Armed,
    /// Clean shutdown certificate: journal + allocation + data + WAL all
    /// durable; no re-seed obligation.
    Clean,
}

/// Pure decision helper (unit-testable without IO): the open-time recovery
/// hook must bump the history epoch iff the loaded record is `Armed` (no
/// valid clean certificate after it). The CURRENT serve mode is deliberately
/// NOT consulted (review finding 2a): an Armed obligation must survive a
/// configuration change — if a repo served speculatively, was switched to
/// `durable`, and then restarts uncleanly, the served tail is gone and the
/// epoch MUST still bump (under durable serving an old-epoch follower
/// bookmark is inert, so fencing requires the bump, not the mode).
/// `None` (no record) means nothing was ever served speculatively.
#[doc(hidden)]
pub fn requires_unclean_bump(record: Option<LifecycleState>) -> bool {
    record == Some(LifecycleState::Armed)
}

async fn load_lifecycle_record(store: &Arc<dyn Store>) -> DbResult<Option<LifecycleState>> {
    let key = RecordKey::from_slice(MetaKey::LifecycleRecord.as_record_id().as_bytes());
    match store.get(key).await {
        Ok(bytes) => Ok(Some(
            record_blob::decode(&bytes, MAX_LIFECYCLE_RECORD_BYTES)
                .map_err(|error| record_blob::storage_error(LIFECYCLE_RECORD, error))?,
        )),
        Err(DbError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// One atomic store value; `set` then `flush` so the state never survives a
/// crash half-written. Only the negative-control seams below may pass
/// `flush: false`.
async fn save_lifecycle_record_inner(
    store: &Arc<dyn Store>,
    state: LifecycleState,
    flush: bool,
) -> DbResult<()> {
    let bytes = record_blob::encode(&state)
        .map_err(|error| record_blob::storage_error(LIFECYCLE_RECORD, error))?;
    store
        .set(
            RecordKey::from_slice(MetaKey::LifecycleRecord.as_record_id().as_bytes()),
            bytes::Bytes::from(bytes),
        )
        .await?;
    if flush {
        store.flush().await?;
    }
    Ok(())
}

/// Idempotent arm: `Some(Armed)` already → no write; otherwise write Armed
/// + flush. Writing Armed over a stale `Clean` is CORRECT: a new
///   speculative-serve period re-arms the obligation.
#[doc(hidden)]
pub async fn ensure_armed(store: &Arc<dyn Store>) -> DbResult<()> {
    if load_lifecycle_record(store).await? == Some(LifecycleState::Armed) {
        return Ok(());
    }
    // Negative-control seam (see `SKIP_ARMING_FLUSH_FOR_TEST`): constant-true
    // in production, branch elided unless `test`/`test-util` is on.
    let flush = !(cfg!(any(test, feature = "test-util"))
        && SKIP_ARMING_FLUSH_FOR_TEST.load(std::sync::atomic::Ordering::Acquire));
    save_lifecycle_record_inner(store, LifecycleState::Armed, flush).await
}

/// Unconditional clean certificate overwrite + flush. Must be called only
/// after the clean-shutdown steps it certifies (see module doc).
#[doc(hidden)]
pub async fn mark_clean(store: &Arc<dyn Store>) -> DbResult<()> {
    // Negative-control seam (see `SKIP_CLEAN_FLUSH_FOR_TEST`): constant-true
    // in production, branch elided unless `test`/`test-util` is on.
    let flush = !(cfg!(any(test, feature = "test-util"))
        && SKIP_CLEAN_FLUSH_FOR_TEST.load(std::sync::atomic::Ordering::Acquire));
    save_lifecycle_record_inner(store, LifecycleState::Clean, flush).await
}

/// Deterministic u64 token for a repository name.
///
/// Stage 4: `DefaultHasher(name)` placeholder.
/// Stage 5: real repo-level interner ID.
///
/// (ENGINE-LAYERING R2d: moved here from `repo::instance::version_provider`
/// — a pure name-hash fn belongs to the repo layer, and the instance module
/// re-exports it so every historical path keeps resolving.)
pub fn repo_token(name: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

/// Read the current state; `None` if no record was ever written.
#[doc(hidden)]
pub async fn load_state(store: &Arc<dyn Store>) -> DbResult<Option<LifecycleState>> {
    load_lifecycle_record(store).await
}
