use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use super::limits::{InternerQuotaKind, QuotaRejection};

/// Each admitted name is stored twice: `UserKey(String)` in the forward map
/// and `Arc<str>` in the reverse spine.
pub const INTERNER_NAME_COPIES: u64 = 2;
/// Fixed per-entry resident overhead: forward map slot, reverse spine slot
/// with growth slack, `Arc` header and allocator bookkeeping.
pub const INTERNER_PER_NAME_OVERHEAD_BYTES: u64 = 128;

/// Finite fallback process budget until the engine configures the tunables.
pub const DEFAULT_PROCESS_MAX_NAMES: u64 = 4_000_000;
/// Fallback process budget limit in admitted logical UTF-8 name bytes (the
/// same unit as the per-repository byte quota).
pub const DEFAULT_PROCESS_MAX_NAME_BYTES: u64 = 256 * 1024 * 1024;
/// Upper bounds: `max_names` bounds admitted names; `max_bytes` bounds the
/// sum of admitted logical UTF-8 name bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessInternerQuota {
    pub max_names: u64,
    pub max_bytes: u64,
}

impl ProcessInternerQuota {
    pub const fn new(max_names: u64, max_bytes: u64) -> Self {
        Self {
            max_names,
            max_bytes,
        }
    }
}

/// ESTIMATE of the resident cost of `names` admitted entries whose logical
/// names total `logical_bytes` UTF-8 bytes. Telemetry only, not a limit.
pub fn process_resident_bytes(names: u64, logical_bytes: u64) -> u64 {
    logical_bytes
        .saturating_mul(INTERNER_NAME_COPIES)
        .saturating_add(names.saturating_mul(INTERNER_PER_NAME_OVERHEAD_BYTES))
}

/// ESTIMATE of the resident cost charged for one admitted name of `name_len`
/// UTF-8 bytes (`2*len + 128`). Telemetry only, not a limit.
pub fn resident_name_cost(name_len: usize) -> u64 {
    process_resident_bytes(1, u64::try_from(name_len).unwrap_or(u64::MAX))
}

/// Process-wide admission usage and limits. `max_bytes` bounds
/// `logical_bytes` (sum of admitted UTF-8 name lengths); `resident_bytes`
/// is the estimated resident cost with no limit attached.
///
/// `#[non_exhaustive]`: telemetry fields are added over time; construct
/// with [`ProcessBudgetUsage::new`] and read the public fields directly.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ProcessBudgetUsage {
    pub names: u64,
    pub logical_bytes: u64,
    pub resident_bytes: u64,
    pub max_names: u64,
    pub max_bytes: u64,
    pub rejections: u64,
}

impl ProcessBudgetUsage {
    /// Creates a usage snapshot from the atomic counters.
    pub const fn new(
        names: u64,
        logical_bytes: u64,
        resident_bytes: u64,
        max_names: u64,
        max_bytes: u64,
        rejections: u64,
    ) -> Self {
        Self {
            names,
            logical_bytes,
            resident_bytes,
            max_names,
            max_bytes,
            rejections,
        }
    }
}

/// Atomic process-wide dictionary budget shared by all admitting interners.
#[derive(Debug)]
pub struct ProcessInternerBudget {
    max_names: AtomicU64,
    max_bytes: AtomicU64,
    names: AtomicU64,
    logical_bytes: AtomicU64,
    resident_bytes: AtomicU64,
    rejections: AtomicU64,
}

impl ProcessInternerBudget {
    pub fn new(quota: ProcessInternerQuota) -> Self {
        Self {
            max_names: AtomicU64::new(quota.max_names),
            max_bytes: AtomicU64::new(quota.max_bytes),
            names: AtomicU64::new(0),
            logical_bytes: AtomicU64::new(0),
            resident_bytes: AtomicU64::new(0),
            rejections: AtomicU64::new(0),
        }
    }

    pub fn quota(&self) -> ProcessInternerQuota {
        ProcessInternerQuota {
            max_names: self.max_names.load(Ordering::Relaxed),
            max_bytes: self.max_bytes.load(Ordering::Relaxed),
        }
    }

    pub fn set_quota(&self, quota: ProcessInternerQuota) {
        self.max_names.store(quota.max_names, Ordering::Relaxed);
        self.max_bytes.store(quota.max_bytes, Ordering::Relaxed);
    }

    pub fn names(&self) -> u64 {
        self.names.load(Ordering::Relaxed)
    }

    pub fn logical_bytes(&self) -> u64 {
        self.logical_bytes.load(Ordering::Relaxed)
    }

    /// Estimated resident cost; telemetry only, no limit attached.
    pub fn resident_bytes(&self) -> u64 {
        self.resident_bytes.load(Ordering::Relaxed)
    }

    pub fn rejections(&self) -> u64 {
        self.rejections.load(Ordering::Relaxed)
    }

    pub fn usage(&self) -> ProcessBudgetUsage {
        ProcessBudgetUsage {
            names: self.names(),
            logical_bytes: self.logical_bytes(),
            resident_bytes: self.resident_bytes(),
            max_names: self.max_names.load(Ordering::Relaxed),
            max_bytes: self.max_bytes.load(Ordering::Relaxed),
            rejections: self.rejections(),
        }
    }

    pub(crate) fn reserve(
        &self,
        names: u64,
        logical_bytes: u64,
        resident_bytes: u64,
    ) -> Result<(), QuotaRejection> {
        let max_names = self.max_names.load(Ordering::Relaxed);
        if let Err(rejection) =
            reserve_counter(&self.names, max_names, names, InternerQuotaKind::Names)
        {
            self.rejections.fetch_add(1, Ordering::Relaxed);
            return Err(rejection);
        }
        let max_bytes = self.max_bytes.load(Ordering::Relaxed);
        if let Err(rejection) = reserve_counter(
            &self.logical_bytes,
            max_bytes,
            logical_bytes,
            InternerQuotaKind::Bytes,
        ) {
            self.names.fetch_sub(names, Ordering::Relaxed);
            self.rejections.fetch_add(1, Ordering::Relaxed);
            return Err(rejection);
        }
        self.resident_bytes
            .fetch_add(resident_bytes, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn refund(&self, names: u64, logical_bytes: u64, resident_bytes: u64) {
        self.names.fetch_sub(names, Ordering::Relaxed);
        self.logical_bytes
            .fetch_sub(logical_bytes, Ordering::Relaxed);
        self.resident_bytes
            .fetch_sub(resident_bytes, Ordering::Relaxed);
    }
}

fn reserve_counter(
    counter: &AtomicU64,
    limit: u64,
    amount: u64,
    kind: InternerQuotaKind,
) -> Result<(), QuotaRejection> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current
            .checked_add(amount)
            .ok_or(QuotaRejection { kind, limit })?;
        if next > limit {
            return Err(QuotaRejection { kind, limit });
        }
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(()),
            Err(observed) => current = observed,
        }
    }
}

static PROCESS_BUDGET: OnceLock<Arc<ProcessInternerBudget>> = OnceLock::new();

/// Process-wide dictionary budget shared by every interner not given a
/// dedicated budget handle. Starts with the finite fallback limits.
pub fn process_interner_budget() -> Arc<ProcessInternerBudget> {
    Arc::clone(PROCESS_BUDGET.get_or_init(|| {
        Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
            DEFAULT_PROCESS_MAX_NAMES,
            DEFAULT_PROCESS_MAX_NAME_BYTES,
        )))
    }))
}

/// Updates the limits of the process-wide dictionary budget.
pub fn configure_process_interner_budget(quota: ProcessInternerQuota) {
    process_interner_budget().set_quota(quota);
}
