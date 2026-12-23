//! Launch-rollback settlement: the data-directory lock is held by the SAME
//! leak-on-drop [`DataDirLock`] from the moment it is taken, and a failed
//! launch releases it ONLY when the rollback PROVES settlement — every
//! settlement point (the shared audit teardown, the detached-worker drains,
//! the meta-snapshot join, the ONE release-source stop, the cursor reaper,
//! and the store-release barrier over the stores this boot opened) returned
//! proof and the cleanup report is clean. An expiry or a non-clean probe
//! leaves the lock LEAKED (its `Drop` forgets the file, so the OS holds the
//! advisory lock until the process exits) and the ORIGINAL boot error is
//! returned unchanged. Reuses the graceful path's store-release barrier
//! (`release_stores_until`) instead of a sleep or a longer poll.

use std::sync::Arc;

use shamir_db::{ShutdownReport, ShutdownWaitStage};
use shamir_server_security::background::BackgroundJobs;
use shamir_sync::durability::tx::tx_registry::{ReaperTask, TxRegistry};

use shamir_connect::server::audit_chain::{AuditChain, AuditChainWriter};
use shamir_connect::server::lockout::InMemoryLockoutStore;
use shamir_connect::server::rate_limit::InMemoryRateLimiter;

use super::rollback_cleanup::{
    join_cursor_reaper, join_meta_snapshot_settled, log_rollback_cleanup,
    stop_release_sources_settled, ROLLBACK_WORKER_DRAIN, STORE_RELEASE_TIMEOUT,
};
use crate::audit_appender::FjallAuditAppender;
use crate::boot::config::diagnostics::backup_online::OnlineBackupRegistry;
use crate::boot::config::diagnostics::logical::export_online::OnlineExport;
use crate::db_handler::{CancelRefusalAudit, MutationTasks, ShamirDbHandler};
use crate::scheduler::Scheduler;
use crate::server::boot_error::BootError;
use crate::server::server_handle::{
    report_store_release_outcome, settle_removals, DataDirLock, MetaSnapshotTask, Settlement,
};
use crate::server::server_handle::{ProducerSettlement, ProducerStatus};
use crate::server::server_launcher::audit_teardown::{teardown_audit, AuditTeardown};
use crate::server::store_release_barrier::{release_stores_until, ReleaseOutcome};
use crate::server_meta::ServerMetaStore;
use crate::user_directory::FjallUserDirectory;
use shamir_db::ShamirDb;

/// State carried across the inner-launch ownership boundary. No store or task
/// handle may cross this boundary: all inner locals have been dropped before
/// the outer launcher probes for store release.
pub(super) struct RollbackTail {
    pub(super) data_dir: std::path::PathBuf,
    pub(super) lock: DataDirLock,
    pub(super) cleanup: ShutdownReport,
    pub(super) settlement: Settlement,
    pub(super) stage: &'static str,
}

/// A failed boot that optionally owns the one rollback tail. Pre-lock failures
/// have no tail and preserve their original direct error path; rollback arms
/// carry the lock and cleanup state to the outer barrier.
pub(super) struct LaunchFailure {
    pub(super) error: BootError,
    pub(super) tail: Option<RollbackTail>,
}

impl LaunchFailure {
    pub(super) fn after_lock(
        error: BootError,
        data_dir: &std::path::Path,
        lock: &mut Option<DataDirLock>,
    ) -> Self {
        Self {
            error,
            tail: Some(RollbackTail {
                data_dir: data_dir.to_path_buf(),
                lock: lock
                    .take()
                    .expect("post-lock failure retains the data-dir lock"),
                cleanup: ShutdownReport::default(),
                settlement: Settlement::Unsettled(ShutdownWaitStage::TeardownQuiescence),
                stage: "boot setup",
            }),
        }
    }
}

impl From<BootError> for LaunchFailure {
    fn from(error: BootError) -> Self {
        Self { error, tail: None }
    }
}

/// Everything the rollback must let go of BEFORE the store-release barrier:
/// each field holds (directly or transitively) a store this boot opened.
/// Dropping the last reference releases the store's directory lock, which is
/// what the barrier then PROVES.
pub(super) struct RollbackDrops {
    pub(super) handler: Arc<dyn shamir_connect::server::dispatch::RequestHandler>,
    pub(super) handler_concrete: Arc<ShamirDbHandler>,
    pub(super) shamir: Arc<ShamirDb>,
    pub(super) supervisor: Arc<crate::replication::SubscriptionSupervisor>,
    pub(super) audit_writer: Arc<AuditChainWriter>,
    pub(super) audit_appender: Arc<FjallAuditAppender>,
    pub(super) audit_chain: Arc<AuditChain>,
    pub(super) online_backup_registry: Arc<OnlineBackupRegistry>,
    pub(super) online_export: Option<Arc<OnlineExport>>,
    pub(super) meta: Arc<ServerMetaStore>,
    pub(super) user_dir: Arc<FjallUserDirectory>,
    pub(super) lockout: Arc<InMemoryLockoutStore>,
    pub(super) rate_limit: Arc<InMemoryRateLimiter>,
}

impl Drop for RollbackDrops {
    fn drop(&mut self) {
        let _ = (
            &self.handler,
            &self.handler_concrete,
            &self.shamir,
            &self.supervisor,
            &self.audit_writer,
            &self.audit_appender,
            &self.audit_chain,
            &self.online_backup_registry,
            &self.online_export,
            &self.meta,
            &self.user_dir,
            &self.lockout,
            &self.rate_limit,
        );
    }
}

/// Everything the rollback owns for ONE failed launch.
pub(super) struct RollbackSettlement<'a> {
    pub(super) stage: &'static str,
    pub(super) data_dir: std::path::PathBuf,
    pub(super) cancel_refusal_audit: &'a Arc<CancelRefusalAudit>,
    pub(super) scheduler: Scheduler,
    pub(super) reaper: Option<ReaperTask>,
    pub(super) registry: &'a Arc<TxRegistry>,
    pub(super) meta_snapshot_task: Option<MetaSnapshotTask>,
    pub(super) cursor_reaper: Option<crate::cursor_registry::CursorReaperTask>,
    pub(super) owned_tracker: Arc<MutationTasks>,
    pub(super) background_jobs: Arc<BackgroundJobs>,
    pub(super) drops: RollbackDrops,
    pub(super) lock: DataDirLock,
    pub(super) connections_settled: bool,
    pub(super) listeners_settled: bool,
    pub(super) reaper_started: bool,
    pub(super) schedule_started: bool,
    pub(super) cleanup: ShutdownReport,
}

/// The ONE settlement for a failed launch.
pub(super) async fn settle_rollback(mut r: RollbackSettlement<'_>) -> RollbackTail {
    r.cancel_refusal_audit.close();
    r.background_jobs.close();
    let mut settlement = Settlement::Settled;
    teardown_audit(
        AuditTeardown {
            cancel_refusal_audit: r.cancel_refusal_audit,
            appender: &r.drops.audit_appender,
            scheduler: r.scheduler,
            #[cfg(test)]
            drain_probe: None,
        },
        &mut r.cleanup,
    )
    .await;
    let owned_tracker = std::mem::take(&mut r.owned_tracker);
    owned_tracker.close();
    if tokio::time::timeout(ROLLBACK_WORKER_DRAIN, owned_tracker.wait())
        .await
        .is_err()
    {
        tracing::error!("launch rollback: mutation workers still running after the drain bound");
        settlement = settlement.worst(Settlement::Unsettled(
            ShutdownWaitStage::MutationWorkersJoin,
        ));
    }
    if !r.connections_settled {
        r.cleanup.record_expired_owner_wait(
            ShutdownWaitStage::TeardownQuiescence,
            ROLLBACK_WORKER_DRAIN,
        );
        settlement = settlement.worst(Settlement::Unsettled(ShutdownWaitStage::TeardownQuiescence));
    }
    if !r.listeners_settled {
        r.cleanup.record_expired_owner_wait(
            ShutdownWaitStage::TeardownQuiescence,
            ROLLBACK_WORKER_DRAIN,
        );
        settlement = settlement.worst(Settlement::Unsettled(ShutdownWaitStage::TeardownQuiescence));
    }
    if let Some(export) = r.drops.online_export.as_ref() {
        if !tokio::time::timeout(ROLLBACK_WORKER_DRAIN, export.wait_idle())
            .await
            .unwrap_or(false)
        {
            tracing::error!("launch rollback: the online export worker is still draining");
            settlement =
                settlement.worst(Settlement::Unsettled(ShutdownWaitStage::OnlineExportDrain));
        }
    }
    settlement = settlement
        .worst(
            join_meta_snapshot_settled(r.stage, r.meta_snapshot_task.take(), &mut r.cleanup).await,
        )
        .worst(
            stop_release_sources_settled(
                r.stage,
                &mut r.reaper,
                r.registry,
                ProducerSettlement::rollback(
                    if r.connections_settled {
                        ProducerStatus::Settled
                    } else {
                        ProducerStatus::Unsettled(ShutdownWaitStage::TeardownQuiescence)
                    },
                    if r.listeners_settled {
                        ProducerStatus::Settled
                    } else {
                        ProducerStatus::Unsettled(ShutdownWaitStage::TeardownQuiescence)
                    },
                    r.reaper_started,
                    if r.schedule_started {
                        ProducerStatus::Pending
                    } else {
                        ProducerStatus::NotStarted
                    },
                ),
                &mut r.cleanup,
            )
            .await,
        );
    drop(owned_tracker);
    let jobs_deadline = tokio::time::Instant::now() + ROLLBACK_WORKER_DRAIN;
    if let Err(left) = r.background_jobs.settle(jobs_deadline).await {
        r.cleanup
            .add_error(format!("background jobs still running: {left}"));
        r.cleanup.record_expired_owner_wait(
            ShutdownWaitStage::BackgroundJobsDrain,
            ROLLBACK_WORKER_DRAIN,
        );
        settlement = settlement.worst(Settlement::Unsettled(
            ShutdownWaitStage::BackgroundJobsDrain,
        ));
    }
    let removals = settle_removals(
        &r.drops.shamir,
        jobs_deadline,
        ROLLBACK_WORKER_DRAIN,
        &mut r.cleanup,
    )
    .await;
    settlement = settlement.worst(removals);
    settlement = settlement.worst(join_cursor_reaper(r.cursor_reaper.take(), &mut r.cleanup).await);
    let RollbackSettlement {
        stage,
        data_dir,
        drops,
        lock,
        cleanup,
        ..
    } = r;
    drop(drops);
    RollbackTail {
        data_dir,
        lock,
        cleanup,
        settlement,
        stage,
    }
}

/// Complete the rollback only after the inner boot frame — and every store
/// reference it owned — has been dropped.
pub(super) async fn complete_rollback(tail: RollbackTail) {
    let RollbackTail {
        data_dir,
        lock,
        mut cleanup,
        mut settlement,
        stage,
    } = tail;
    #[cfg(test)]
    let before_barrier = settlement;
    let deadline = tokio::time::Instant::now() + STORE_RELEASE_TIMEOUT;
    let outcome = release_stores_until(&data_dir, deadline).await;
    if outcome != ReleaseOutcome::Released {
        tracing::error!(
            ?outcome,
            stage,
            "launch rollback: the store-release barrier did not prove release"
        );
    }
    #[cfg(test)]
    let barrier = format!("{outcome:?}");
    settlement = settlement.worst(report_store_release_outcome(
        outcome,
        STORE_RELEASE_TIMEOUT,
        &mut cleanup,
    ));
    #[cfg(test)]
    crate::server::server_handle::record_rollback_summary(format!(
        "stage={stage}: settlement_before_store_barrier={before_barrier:?}; store_release={barrier}; \
         final_settlement={settlement:?}; cleanup={cleanup:?}"
    ));
    if settlement == Settlement::Settled && cleanup.is_clean() {
        lock.release_clean();
    }
    log_rollback_cleanup(stage, &cleanup);
}
