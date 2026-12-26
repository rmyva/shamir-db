//! Finding 3: durable EXACT per-version evidence for proven-unwritten
//! pre-submission allocations. A `!submitted` exhaustion in the receipt
//! pipeline (`apply.rs`) records one immutable `__tx__` proof key per
//! allocated version — key = `UNWRITTEN_PROOF_PREFIX || version BE`, value
//! = `encode_marker(version)` — atomically with a NON-REGRESSING
//! `LastCommittedVersion` floor at least the max recorded version, so the
//! proven-unwritten ids are never reused on reopen. The abandonment scan
//! (`resume/abandon.rs`) consults the proof ONLY for missing versions: an
//! exact match certifies the hole; an unexplained hole fails closed.

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{AtomicCommitOutcome, RecordKey};

use super::super::stage;
use crate::repo::changelog_store::write_domain::RepoWritePermit;
use crate::repo::meta::recovery_marker::encode_marker;
use crate::repo::meta::MetaKey;
use crate::tx::commit::core::RepoCore;

const TX_STORE: &str = "__tx__";

/// Reserved `__tx__` key prefix for the proof records. Immutable — proofs
/// are never deleted, so the evidence survives retries and reopen without
/// unbounded RAM.
const UNWRITTEN_PROOF_PREFIX: &[u8] = b"receipt_unwritten_proof:";

fn unwritten_proof_key(version: u64) -> RecordKey {
    let mut id = Vec::with_capacity(UNWRITTEN_PROOF_PREFIX.len() + 8);
    id.extend_from_slice(UNWRITTEN_PROOF_PREFIX);
    id.extend_from_slice(&version.to_be_bytes());
    RecordKey::from_slice(&id)
}

/// Record the durable proof for proven-unwritten allocations. Called ONLY
/// on a `!submitted` exhaustion (the chunk provably never reached its
/// Prepared atomic commit). LOCK ORDER: the CALLER holds the repo's write
/// permit AND the marker write mutex (apply.rs's pipeline holds the marker
/// mutex across `apply_fresh`) — no reentrant acquisition here. ONE atomic
/// batch. Commit failures and `Uncertain` outcomes must NOT falsely
/// authorize holes: an `Uncertain` read-back verifies EVERY proof key is
/// durably present with the exact version AND the persisted floor covers
/// the max recorded version, then FLUSHES the info store before success —
/// otherwise fails closed with `RepoRequiresReopen`.
pub(crate) async fn record_unwritten_proof(
    repo: &RepoCore,
    permit: &RepoWritePermit,
    versions: &[u64],
) -> DbResult<()> {
    if versions.is_empty() {
        return Ok(());
    }
    let floor = stage::load_last_committed_marker(repo).await?;
    let max_recorded = versions.iter().copied().max().expect("checked non-empty");
    let commit = || async {
        let mut batch = repo.begin_repo_atomic_batch(permit).await?;
        for &version in versions {
            batch.set(
                TX_STORE,
                unwritten_proof_key(version),
                encode_marker(version)?,
            )?;
        }
        batch.set(
            TX_STORE,
            stage::marker_key(MetaKey::LastCommittedVersion),
            encode_marker(floor.max(max_recorded))?,
        )?;
        batch.commit().await
    };
    // #2626: deterministic fault injection AT the proof commit (per-repo
    // receipt test seam — no global state, no races). `PlainErr` surfaces a
    // plain `Err` without committing; `UnresolvedUncertain` skips the
    // physical commit and hands the existing `Uncertain` read-back an
    // EMPTY store, so the uncertainty stays unresolved and the proof's own
    // fail-closed `RepoRequiresReopen` runs — exactly the real semantics.
    #[cfg(any(test, feature = "test-util"))]
    let commit_outcome =
        match super::super::super::test_seam::take_unwritten_proof_fault(repo.name()) {
            Some(super::super::super::test_seam::UnwrittenProofFault::PlainErr) => {
                return Err(DbError::Storage("injected".into()));
            }
            Some(super::super::super::test_seam::UnwrittenProofFault::UnresolvedUncertain) => {
                AtomicCommitOutcome::Uncertain {
                    detail: "injected".into(),
                }
            }
            None => commit().await?,
        };
    #[cfg(not(any(test, feature = "test-util")))]
    let commit_outcome = commit().await?;
    match commit_outcome {
        AtomicCommitOutcome::Committed => Ok(()),
        AtomicCommitOutcome::Uncertain { .. } => {
            for &version in versions {
                if !matches!(load_unwritten_proof(repo, version).await?, Some(true)) {
                    return Err(DbError::RepoRequiresReopen(format!(
                        "unwritten-proof commit for version {version} was \
                         uncertain and the read-back does not prove it; \
                         reopen owns this state"
                    )));
                }
            }
            // The observed proof only authorizes once it is DURABLE: flush
            // the info store and re-check the non-regressing floor covers
            // the max recorded version.
            let info = repo.tx_info_store().await?;
            info.flush().await?;
            let persisted_floor = stage::load_last_committed_marker(repo).await?;
            if persisted_floor < max_recorded {
                return Err(DbError::RepoRequiresReopen(format!(
                    "unwritten-proof floor {persisted_floor} does not cover \
                     the max recorded version {max_recorded}; reopen owns \
                     this state"
                )));
            }
            Ok(())
        }
    }
}

/// Exact proof lookup for ONE missing journal version. `Some(true)` — the
/// version is durably PROVEN unwritten; `Some(false)` — a proof record for
/// a DIFFERENT version exists (never authorize); `None` — no proof; `Err` —
/// storage or decode failure (fail closed).
pub(crate) async fn load_unwritten_proof(repo: &RepoCore, version: u64) -> DbResult<Option<bool>> {
    let info = repo.tx_info_store().await?;
    let bytes = match info.get(unwritten_proof_key(version)).await {
        Ok(bytes) => bytes,
        Err(DbError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    // Strict decode: the value must be exactly this version's marker.
    Ok(Some(
        crate::repo::meta::recovery_marker::decode_marker(&bytes)? == version,
    ))
}
