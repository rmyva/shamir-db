//! Engine-side safe detachment from replication (#2626): `RepoInstance::
//! abandon_replication` runs here, as a serialized `Abandon` job on the
//! repository-owned receipt worker.
//!
//! DB-caller contract: AFTER the subscription lease quiesce, BEFORE deleting
//! the subscription entry.
//!
//! 1. Ordinary repo / retry after a committed retirement: no v3 record.
//!    Fail closed on an orphan receipt record or a parked reservation;
//!    otherwise retry the post-retirement flush and reset the gate flag.
//! 2. Outstanding Prepared/Materialized receipt: finished from the LOCAL
//!    durable receipt (`apply::finish_outstanding_local`) — normal
//!    checkpoint/publish/parked-guard tail, NO upstream events, NO
//!    offered-identity verification. Failure parks the write reservation
//!    like a failed apply; a retry re-admits through
//!    `admit_with_reservation`.
//! 3. Retirement, only after the checkpoint is durable:
//!    transfer `v3.clean_through` to the ordinary journal feed
//!    (`record_clean_horizon`, monotonic) — refused, never silently
//!    clamped, if the repair ceiling hinders the transfer. Then ONE atomic
//!    batch: raise the recovery floor markers (never regress), write the
//!    detached-seed marker for a validated `Complete` seed state
//!    (`Installing`/malformed refuse), delete the v3 bookmark record and
//!    the stale seed receipt. Uncertain outcomes reconcile by read-back
//!    once, then fail closed.

use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{AtomicCommitOutcome, Store};
use shamir_tx::changefeed::cold;
use shamir_tx::RepoTxGate;

use crate::repo::changelog_store::write_domain::{RepoWriteError, RepoWritePermit};
use crate::repo::meta::recovery_marker::encode_marker;
use crate::repo::meta::repl::bookmark_v3::load_bookmark_v3;
use crate::repo::meta::repl::receipt::receipt_key;
use crate::repo::seed_install::{
    detached_marker_key, encode_detached_marker, install_receipt_key, SeedInstallState,
};
use crate::tx::commit::core::RepoCore;

use super::super::{apply, checkpoint, resume, stage};
use super::worker::ReceiptLease;

const TX_STORE: &str = "__tx__";

/// Worker entry (`ReceiptJobKind::Abandon`). `confirmed: false` is the
/// UNCONFIRMED-DROP form: ambiguous follower state refuses with the typed
/// `DbError::ReplicationDestinationQuarantined` BEFORE any retirement work,
/// so the caller keeps the subscription binding (fail closed).
pub(crate) async fn run_abandon_receipt(
    repo: &RepoCore,
    info: Arc<dyn Store>,
    lease: &ReceiptLease,
    confirmed: bool,
) -> DbResult<()> {
    // Same per-repo admission entry as the follower apply
    // (apply_replicated.rs): capture/seal blocks detach; a closed gate
    // refuses IMMEDIATELY with a typed, retryable error, no side effect.
    let _admission = repo.commit_admission().try_acquire().map_err(|_| {
        DbError::Conflict("commit admission closed; follower abandonment refused".to_string())
    })?;
    let gate = repo.tx_gate().await?;
    let v3 = load_bookmark_v3(&info).await?;
    let v3_present = v3.is_some();
    if v3_present {
        // Native durable provenance is live (PR6b-3 ordering): bound the
        // materialize→publish window of the local finish. A retry after a
        // committed retirement must NOT re-enable it — step 1 resets it.
        gate.enable_receipt_native_visibility();
    }
    if gate.requires_reopen() {
        return Err(DbError::RepoRequiresReopen(repo.name().to_string()));
    }
    // Reservation-aware admission (PR6b-2c), identical to the apply
    // pipeline; lock order per #183: permit first, marker mutex second.
    let (permit, mut pause, entered_with_reservation) = match lease.take_reservation() {
        Some(reservation) => match repo
            .write_domain()
            .admit_with_reservation(&reservation)
            .await
        {
            Ok(permit) => (
                permit,
                apply::PausedReservation {
                    lease,
                    reservation: Some(reservation),
                },
                true,
            ),
            Err(error) => {
                lease.place_pause_reservation(reservation);
                return Err(admission_error(repo, error));
            }
        },
        None => {
            let permit = repo
                .write_domain()
                .admit()
                .await
                .map_err(|error| admission_error(repo, error))?;
            (
                permit,
                apply::PausedReservation {
                    lease,
                    reservation: None,
                },
                false,
            )
        }
    };
    let _marker = repo.marker_write_mutex().lock().await;
    let result = async {
        // Finding 1: BOTH drop forms run this SAME serialized job. The
        // unconfirmed form checks the ambiguity flags UNDER the write
        // permit and returns WITHOUT any finish/retirement work: a HEALTHY
        // follower keeps its binding and v3 provenance exactly like the old
        // no-detach drop, an AMBIGUOUS one refuses with the typed
        // quarantine error. Ambiguity = unresolved parked versions (a
        // staged Prepared commit that failed before its atomic commit —
        // `retire_parked()` removes only PROVEN-SETTLED guards, so any
        // survivor is unresolved), a write reservation, or an outstanding
        // v3 receipt. The `pause` Drop restores the entry reservation on
        // every exit; the confirmed form owns the repair (or fails closed
        // with `RepoRequiresReopen` when the ambiguity cannot be finished
        // from the durable receipt).
        if !confirmed {
            if entered_with_reservation
                || repo.write_domain().has_outstanding_reservation()
                || v3
                    .as_ref()
                    .is_some_and(|v3| v3.outstanding_receipt.is_some())
                || lease.retire_parked() > 0
            {
                return Err(DbError::ReplicationDestinationQuarantined {
                    detail: format!(
                        "repository '{}' still holds ambiguous follower state \
                         (unresolved parked versions, a write reservation or an \
                         outstanding receipt): DROP SUBSCRIPTION is refused — \
                         re-send the drop with confirm_quarantine to release the \
                         quarantine (local data stays in place; seed data is NOT \
                         removed)",
                        repo.name()
                    ),
                });
            }
            return Ok(());
        }
        if v3_present {
            // A paused reservation is only legitimate while an outstanding
            // receipt pointer exists (it exists to protect that redo work).
            // Entered-with-reservation but nothing outstanding: fail closed
            // BEFORE any work — the `PausedReservation` Drop restores it.
            if entered_with_reservation && v3.is_none_or(|v3| v3.outstanding_receipt.is_none()) {
                return Err(DbError::RepoRequiresReopen(
                    "paused reservation without an outstanding receipt pointer; \
                     reopen owns it"
                        .into(),
                ));
            }
            // The durable_tail publication callback releases the paused
            // reservation and retires parked guards — nothing releases them
            // here, so a failure below leaves the durable pause intact.
            apply::finish_outstanding_local(repo, &permit, &info, &gate, lease, &mut pause).await?;
        }
        // Defensive: retire only ALREADY-PUBLISHED parked guards; any guard
        // left behind is an unpublished version the retirement must not
        // outlive — refuse, reopen owns it.
        if lease.retire_parked() > 0 {
            return Err(DbError::RepoRequiresReopen(
                "unresolved parked versions require reopen".into(),
            ));
        }
        let pause_holds_reservation = pause.reservation.is_some();
        retire_follower_provenance(
            repo,
            &permit,
            &info,
            &gate,
            entered_with_reservation,
            pause_holds_reservation,
        )
        .await
    }
    .await;
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            // Keep shared state on error: place a durable-pause reservation
            // only on a VALIDATED outstanding receipt (the entry-time one is
            // restored by `pause`'s Drop).
            let outstanding = matches!(resume::lookup(repo, &info).await, Ok(Some(_)));
            if outstanding && !entered_with_reservation {
                if let Some(reservation) = repo.write_domain().try_place_reservation() {
                    lease.place_pause_reservation(reservation);
                }
            }
            Err(error)
        }
    }
}

fn admission_error(repo: &RepoCore, error: RepoWriteError) -> DbError {
    DbError::Internal(format!(
        "receipt pipeline admission rejected for repo {}: {error}",
        repo.name()
    ))
}

/// Step 3 (and the step-1 retry): transfer the certified horizon, then
/// retire the follower v3 provenance in ONE atomic batch.
async fn retire_follower_provenance(
    repo: &RepoCore,
    permit: &RepoWritePermit,
    info: &Arc<dyn Store>,
    gate: &Arc<RepoTxGate>,
    entered_with_reservation: bool,
    pause_holds_reservation: bool,
) -> DbResult<()> {
    let Some(v3) = load_bookmark_v3(info).await? else {
        // Committed-retirement retry: the v3 record is gone. If this job
        // was admitted through a paused reservation, fail closed WITHOUT
        // releasing it — the `PausedReservation` Drop restores it to the
        // lease. An orphan receipt record is durable corruption; reopen
        // owns both states. Otherwise retry the previously failed flush
        // and reset the gate for ordinary writes.
        if entered_with_reservation {
            return Err(DbError::RepoRequiresReopen(
                "detached repo was admitted through a paused reservation; \
                 reopen owns it"
                    .into(),
            ));
        }
        match info.get(receipt_key()).await {
            Ok(_) => {
                return Err(DbError::RepoRequiresReopen(
                    "detached repo has an orphan receipt record; reopen owns it".into(),
                ));
            }
            Err(DbError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        gate.disable_receipt_native_visibility();
        info.flush().await?;
        return Ok(());
    };
    if v3.outstanding_receipt.is_some() {
        // Never before the durable checkpoint.
        return Err(DbError::Storage(format!(
            "refusing to retire follower provenance on repo {}: an outstanding \
             receipt pointer is still recorded",
            repo.name()
        )));
    }
    // The checkpoint clears the pointer and deletes the receipt in ONE
    // batch, so receipt bytes with no pointer are durable corruption.
    match info.get(receipt_key()).await {
        Ok(_) => {
            return Err(DbError::RepoRequiresReopen(format!(
                "follower provenance on repo {} has an orphan receipt record; \
                 reopen recovery owns this state",
                repo.name()
            )));
        }
        Err(DbError::NotFound(_)) => {}
        Err(error) => return Err(error),
    }
    if pause_holds_reservation {
        // Retirement deletes the redo metadata; a reservation must never
        // survive into a repo without it.
        return Err(DbError::RepoRequiresReopen(
            "refusing retirement while a paused write reservation is held; \
             reopen owns it"
                .into(),
        ));
    }
    // Seed-state gate, decided BEFORE staging: only a validated `Complete`
    // state earns the detached marker; `Installing` and malformed bytes
    // refuse the retirement.
    let seed_state = SeedInstallState::load(info).await?;
    let detached_marker = match &seed_state {
        None => None,
        Some(SeedInstallState::Installing(_)) => {
            return Err(DbError::Storage(format!(
                "refusing to retire follower provenance on repo {}: seed \
                 installation is still Installing",
                repo.name()
            )));
        }
        Some(SeedInstallState::Complete(receipt)) => {
            receipt.validate()?;
            Some(Bytes::from(encode_detached_marker()?))
        }
    };
    // Certified horizon → ordinary journal J BEFORE the v3 record is
    // deleted (ordinary cold recovery deletes WAL-less journal rows above
    // J). A repair ceiling that hinders the BASELINE transfer refuses the
    // retirement — v3 stays and a later retry retransfers once the ceiling
    // clears. The applied suffix beyond the baseline is certified only
    // version-by-version below; never promoted blindly.
    let feed = repo.changefeed().await?.feed;
    let baseline = v3.clean_through.unwrap_or(0);
    if let Some(ceiling) = feed.repair_ceiling_clamp() {
        if baseline > ceiling.saturating_sub(1) {
            return Err(DbError::Storage(format!(
                "clean-horizon transfer to {baseline} is hindered by the repair \
                 ceiling {ceiling} on repo {}; retirement refused",
                repo.name()
            )));
        }
    }
    // Settled suffix ceiling: the minimum of the RAM visible floor, the RAM
    // durable watermark and the PERSISTED LastCommittedVersion marker — a
    // version missing from any of the three is never certified.
    let settled = gate
        .visible_floor()
        .min(gate.durable_watermark())
        .min(stage::load_last_committed_marker(repo).await?);
    // A repair ceiling at or below the settled suffix hinders the transfer:
    // refuse, never clamp the suffix end (a clamp would silently drop
    // applied rows — e.g. seed gap [1,1] losing applied 2,3 on reopen).
    if let Some(ceiling) = feed.repair_ceiling_clamp() {
        if ceiling <= settled {
            return Err(DbError::Storage(format!(
                "repair ceiling {ceiling} is at or below the settled suffix \
                 {settled} on repo {}; clean-horizon transfer refused",
                repo.name()
            )));
        }
    }
    // The journal store the per-version verification reads from — the same
    // store the feed's writer persists to.
    let store = repo.follower_journal_store().await?;
    // Start from the certified coverage: the v3 baseline, the persisted J
    // and the persisted retention cut (versions ≤ cut are truncated but
    // certified), all capped at the settled suffix.
    let mut horizon = baseline
        .max(feed.clean_horizon())
        .max(feed.cut_horizon().min(settled));
    // FIFO confirm of the settled suffix BEFORE the scan (the writer
    // persists gap markers ahead of J).
    checkpoint::confirm_journal(repo, settled).await?;
    // Strict per-version verification of the settled suffix above the
    // existing coverage. Bounded: one key read per version, no allocation.
    // A certified gap is crossed as certified coverage, never re-verified.
    while horizon < settled {
        let version = horizon + 1;
        if let Some((first, through)) = feed.certified_gap_interval() {
            if (first..=through).contains(&version) {
                horizon = through.min(settled);
                continue;
            }
        }
        if cold::read_event(store.as_ref(), version).await?.is_none() {
            // Finding 3: a missing version may advance ONLY on exact
            // durable evidence — a certified existing gap/cut (handled
            // above) or a per-version proven-unwritten proof record. The
            // old terminal-missing exception is REMOVED: an unexplained
            // hole fails closed, never certified, never silently skipped.
            match super::unwritten_proof::load_unwritten_proof(repo, version).await? {
                Some(true) => {
                    // Exact proven-unwritten evidence: cross as certified
                    // coverage (the proof is durable and immutable; the id
                    // can never be reused above the raised LCV floor).
                    horizon = version;
                    continue;
                }
                Some(false) => {
                    return Err(DbError::Storage(format!(
                        "journal hole at {version} below the settled suffix \
                         {settled} on repo {} has a proof record for a \
                         DIFFERENT version; refusing to certify or retire",
                        repo.name()
                    )));
                }
                None => {
                    return Err(DbError::Storage(format!(
                        "unaccounted journal hole at {version} below the \
                         settled suffix {settled} on repo {}; refusing to \
                         certify or retire",
                        repo.name()
                    )));
                }
            }
        }
        horizon = version;
    }
    if horizon > 0 {
        // Monotonic J put (flushes, preserves gaps, keeps any horizon
        // greater than ours).
        feed.record_clean_horizon(horizon).await?;
    }
    let floor = stage::load_last_committed_marker(repo)
        .await?
        .max(gate.last_committed());
    let next_tx_id = stage::load_next_tx_id_marker(repo)
        .await?
        .max(gate.peek_next_tx_id());
    let commit = || async {
        let mut batch = repo.begin_repo_atomic_batch(permit).await?;
        batch.set(
            TX_STORE,
            stage::marker_key(crate::repo::meta::MetaKey::LastCommittedVersion),
            encode_marker(floor)?,
        )?;
        batch.set(
            TX_STORE,
            stage::marker_key(crate::repo::meta::MetaKey::NextTxId),
            encode_marker(next_tx_id)?,
        )?;
        batch.delete(TX_STORE, stage::bookmark_record_key())?;
        // Stale follower table-source/trust provenance (table_sources.rs
        // keys them through the same MetaKey record ids).
        batch.delete(
            TX_STORE,
            stage::marker_key(crate::repo::meta::MetaKey::ReplicationSources),
        )?;
        batch.delete(
            TX_STORE,
            stage::marker_key(crate::repo::meta::MetaKey::ReplicationTrust),
        )?;
        if let Some(marker) = detached_marker.clone() {
            batch.set(TX_STORE, detached_marker_key(), marker)?;
        }
        batch.delete(TX_STORE, install_receipt_key())?;
        batch.commit().await
    };
    match commit().await? {
        AtomicCommitOutcome::Committed => {}
        AtomicCommitOutcome::Uncertain { detail } => {
            // Read-back once; a second Uncertainty fails closed with NO
            // gate-flag or reservation change on this error path.
            if load_bookmark_v3(info).await?.is_some() {
                match commit().await? {
                    AtomicCommitOutcome::Committed => {}
                    AtomicCommitOutcome::Uncertain { detail } => {
                        return Err(DbError::RepoRequiresReopen(format!(
                            "follower provenance retirement uncertain twice: {detail}"
                        )));
                    }
                }
            } else {
                log::warn!(
                    "follower provenance retirement was uncertain but the \
                     read-back shows the bookmark record is gone (repo {}): \
                     {detail}",
                    repo.name()
                );
            }
        }
    }
    // Committed or read-back-proven: reset the gate, then the ordinary
    // post-commit flush. A failed flush leaves the durable retirement
    // authoritative; the retry takes the step-1 branch (flush retry).
    gate.disable_receipt_native_visibility();
    info.flush().await?;
    log::info!(
        "follower provenance retired on repo {} (bookmark {}, clean horizon \
         {:?}); journal J through {horizon}, floors LCV={floor} NTI={next_tx_id}",
        repo.name(),
        v3.bookmark,
        v3.clean_through,
    );
    Ok(())
}
