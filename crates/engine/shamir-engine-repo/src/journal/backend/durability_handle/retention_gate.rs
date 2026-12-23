//! Lock-free WAL retention gate and recovery-marker floor reservation.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use shamir_storage::error::DbResult;
use shamir_storage::types::Store;

use super::DurabilityHandle;

#[derive(Default)]
pub struct RetentionGate {
    refuse: AtomicBool,
    /// Refusal enforcement passes, not individual admissions.
    refusals_total: AtomicU64,
    declare_gaps_total: AtomicU64,
    retention_overflow_events_total: AtomicU64,
    checkpoint_failures_total: AtomicU64,
    checkpoints_total: AtomicU64,
    holds_given_up_total: AtomicU64,
}

impl RetentionGate {
    #[inline]
    pub fn refuse_writes(&self) -> bool {
        self.refuse.load(Ordering::Acquire)
    }

    pub fn record_refusal(&self) {
        self.refuse.store(true, Ordering::Release);
        self.refusals_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn clear_refuse_if_set(&self) {
        if self.refuse_writes() {
            self.refuse.store(false, Ordering::Release);
        }
    }

    pub fn record_overflow_event(&self) {
        self.retention_overflow_events_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_declare_gap(&self) {
        self.declare_gaps_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Journal holds given up for keeping more WAL than their byte limit.
    pub fn record_holds_given_up(&self, count: u64) {
        self.holds_given_up_total
            .fetch_add(count, Ordering::Relaxed);
    }

    pub fn holds_given_up_total(&self) -> u64 {
        self.holds_given_up_total.load(Ordering::Relaxed)
    }

    pub fn record_checkpoint_success(&self) {
        self.checkpoints_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_checkpoint_failure(&self) {
        self.checkpoint_failures_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn checkpoint_successes_total(&self) -> u64 {
        self.checkpoints_total.load(Ordering::Relaxed)
    }

    pub fn refusal_passes_total(&self) -> u64 {
        self.refusals_total.load(Ordering::Relaxed)
    }

    pub fn declare_gaps_total(&self) -> u64 {
        self.declare_gaps_total.load(Ordering::Relaxed)
    }

    pub fn retention_overflow_events_total(&self) -> u64 {
        self.retention_overflow_events_total.load(Ordering::Relaxed)
    }

    pub fn checkpoint_failures_total(&self) -> u64 {
        self.checkpoint_failures_total.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> [u64; 5] {
        [
            self.checkpoint_failures_total(),
            self.checkpoint_successes_total(),
            self.retention_overflow_events_total(),
            self.refusal_passes_total(),
            self.declare_gaps_total(),
        ]
    }
}

impl DurabilityHandle {
    pub fn wal_retention_gate(&self) -> &Arc<RetentionGate> {
        &self.wal_retention_gate
    }

    pub fn wal_retention_refuse_writes(&self) -> bool {
        self.wal_retention_gate.refuse_writes()
    }

    pub fn wal_retention_metrics(&self) -> [u64; 5] {
        self.wal_retention_gate.snapshot()
    }

    pub async fn reserve_recovery_floor(
        &self,
        info: &Arc<dyn Store>,
        minimum: u64,
    ) -> DbResult<u64> {
        let _guard = self.marker_write_mutex.lock().await;
        let current = crate::meta::recovery_marker::load_last_committed(info)
            .await?
            .unwrap_or(0);
        let floor = current.max(minimum);
        crate::meta::recovery_marker::save_last_committed_flushed(info, floor).await?;
        Ok(floor)
    }
}
