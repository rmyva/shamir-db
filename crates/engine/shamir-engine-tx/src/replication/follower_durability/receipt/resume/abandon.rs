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
use shamir_tx::RepoTxGate;

use crate::repo::changelog_store::write_domain::{RepoWriteError, RepoWritePermit};
use crate::repo::meta::recovery_marker::encode_marker;
use crate::repo::meta::repl::bookmark_v3::load_bookmark_v3;
use crate::repo::meta::repl::receipt::receipt_key;
use crate::repo::seed_install::{
    detached_marker_key, encode_detached_marker, install_receipt_key, SeedInstallState,
};
use crate::tx::commit::core::RepoCore;

use super::super::{apply, resume, stage};
use super::worker::ReceiptLease;

const TX_STORE: &str = "__tx__";

/// Worker entry (`ReceiptJobKind::Abandon`).
pub(crate) async fn run_abandon_receipt(
    repo: &RepoCore,
    info: Arc<dyn Store>,
    lease: &ReceiptLease,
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
        if v3_present {
            // A paused reservation is only legitimate while an outstanding
            // receipt pointer exists (it exists to protect that redo work).
            // Entered-with-reservation but nothing outstanding: fail closed
            // BEFORE any work — the `PausedReservation` Drop restores it.
            if entered_with_reservation
                && v3
                    .as_ref()
                    .map_or(true, |v3| v3.outstanding_receipt.is_none())
            {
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
    // deleted (ordinary cold_reconcile deletes WAL-less journal rows above
    // J). A repair ceiling that hinders the transfer refuses the retirement
    // — v3 stays and a later retry retransfers once the ceiling clears.
    let feed = repo.changefeed().await?.feed;
    let horizon = v3.clean_through.unwrap_or(0);
    if let Some(ceiling) = feed.repair_ceiling_clamp() {
        if horizon > ceiling.saturating_sub(1) {
            return Err(DbError::Storage(format!(
                "clean-horizon transfer to {horizon} is hindered by the repair \
                 ceiling {ceiling} on repo {}; retirement refused",
                repo.name()
            )));
        }
    }
    if horizon > 0 {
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
