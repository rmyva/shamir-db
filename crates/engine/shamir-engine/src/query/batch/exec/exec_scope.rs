//! Shared per-execution budget for the recursive executor chain.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::query::batch::result_size::ResultSize;
use crate::query::batch::{BatchError, BatchLimits, ExecutionDeadline};
use crate::query::filter::read_budget::{QueryMetrics, ReadByteMeter, ReadVisibilityScope};
use crate::query::read::{QueryRecord, QueryResult};
use shamir_collections::TFxSet;
use shamir_engine_query::query::read::value_bytes::ValueBytes;
use shamir_engine_query::query::write::{SetOp, WriteResult};
use shamir_engine_table::given_set_reply;
use shamir_query_types::batch::RequestMetadata;
use shamir_query_types::read::ScopeTable;
use shamir_storage::error::DbError;
use shamir_tx::CancelHandle;
use shamir_types::core::interner::Interner;

/// Per-read credit, never a delta of the shared root counter.
/// Intermediate charges are retained; only surviving, charged output rows
/// are credited against the result envelope at completion.
pub(crate) struct ScopeRowMeter<'a> {
    scope: &'a ExecScope,
    metrics: Option<&'a dyn QueryMetrics>,
    viewed: AtomicU64,
    credited: AtomicU64,
}

impl<'a> ScopeRowMeter<'a> {
    pub(crate) fn new(scope: &'a ExecScope, metrics: Option<&'a dyn QueryMetrics>) -> Option<Self> {
        let forced = {
            #[cfg(test)]
            {
                super::execution_deadline::viewed_row_scope_active_for_test()
            }
            #[cfg(not(test))]
            {
                false
            }
        };
        (metrics.is_some() || scope.enforce_result_size() || forced).then(|| Self {
            scope,
            metrics,
            viewed: AtomicU64::new(0),
            credited: AtomicU64::new(0),
        })
    }

    pub(crate) fn record_size(record: &QueryRecord) -> u64 {
        match record {
            QueryRecord::Direct(value) => ValueBytes::row_bytes(value),
            QueryRecord::IdBytes(bytes) => 72u64.saturating_add(bytes.len() as u64),
            QueryRecord::Inserted(_) => {
                ResultSize::result(&QueryResult::default().with_records(vec![record.clone()]))
                    .saturating_sub(80)
            }
            QueryRecord::TypedReply(reply) => ResultSize::typed_reply(reply),
            QueryRecord::Full(_, _) | QueryRecord::Projection(_, _) | QueryRecord::Result(_, _) => {
                ResultSize::result(&QueryResult::default().with_records(vec![record.clone()]))
                    .saturating_sub(80)
            }
        }
    }

    pub(crate) fn charge(&self, bytes: u64) -> Result<(), DbError> {
        // Io owns a typed Error source: no string conversion through DbResult.
        self.scope
            .charge_bytes(bytes)
            .map_err(|error| DbError::Io(std::io::Error::other(error)))
    }

    pub(crate) fn charge_record(&self, record: &QueryRecord) -> Result<(), DbError> {
        if !self.scope.enforce_result_size() {
            return Ok(());
        }
        let bytes = Self::record_size(record);
        self.charge(bytes)?;
        self.credited.fetch_add(bytes, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn credit_survivors(&self, records: &[QueryRecord]) {
        if !self.scope.enforce_result_size() {
            return;
        }
        let bytes = records.iter().fold(0u64, |total, record| {
            total.saturating_add(Self::record_size(record))
        });
        self.credited.store(bytes, Ordering::Relaxed);
    }

    pub(crate) fn viewed(&self, rows: u64) {
        if rows == 0 {
            return;
        }
        self.viewed.fetch_add(rows, Ordering::Relaxed);
        #[cfg(test)]
        super::execution_deadline::note_viewed_row_for_test(rows);
        if let Some(metrics) = self.metrics {
            metrics.record_rows(rows, 0);
        }
    }

    pub(crate) fn finish_rows(&self, returned: u64) {
        if returned != 0 {
            if let Some(metrics) = self.metrics {
                metrics.record_rows(0, returned);
            }
        }
    }

    /// True when scan sites have already accounted for examined rows.
    pub(crate) fn has_viewed_rows(&self) -> bool {
        self.viewed.load(Ordering::Relaxed) != 0
    }

    /// Total = all materialized rows + result estimate - surviving row credit.
    /// Raw aggregate inputs have no output credit; the aggregate result pays
    /// in full. Shortcut reads with no sink charges also pay in full here.
    pub(crate) fn finish(&self, result: &QueryResult) -> Result<(), BatchError> {
        if !self.scope.enforce_result_size() {
            return Ok(());
        }
        self.scope.charge_bytes(
            ResultSize::result(result).saturating_sub(self.credited.load(Ordering::Relaxed)),
        )
    }
}

/// One root budget shared by all nested batches and loop bodies.
/// Work and policy-enabled materialization bytes share the root budget.
#[derive(Debug)]
pub struct ExecScope {
    limits: BatchLimits,
    read_visibility_timeout_ms: u64,
    deadline: ExecutionDeadline,
    deadline_cap: Option<(Instant, Duration)>,
    work: AtomicU64,
    bytes: AtomicU64,
    enforce_result_size: bool,
    max_reply_bytes: Option<usize>,
    root_metadata: Option<RequestMetadata>,
    unreadable_sets: TFxSet<(String, String)>,
    /// This request's repo scope table (FK1 §B `R` slots). Minted ONCE at the
    /// root from `BatchRequest.scopes` and inherited unchanged by every
    /// nested body (nested requests never re-declare scopes), so slot
    /// indexes stay stable for the whole execution. Never serialized.
    scopes: Vec<ScopeTable>,
    cancel: Option<Arc<CancelHandle>>,
}

impl ExecScope {
    /// Preserve the supplied limits and start their cooperative time budget.
    pub fn root(limits: &BatchLimits) -> Self {
        Self::root_with_result_size(limits, false)
    }

    /// Enable byte enforcement only for a caller-owned execution policy.
    pub fn root_with_result_size(limits: &BatchLimits, enforce_result_size: bool) -> Self {
        Self {
            limits: limits.clone(),
            read_visibility_timeout_ms: 5000,
            deadline: ExecutionDeadline::from_budget_secs(limits.max_execution_time_secs),
            deadline_cap: None,
            work: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            enforce_result_size,
            max_reply_bytes: None,
            root_metadata: None,
            unreadable_sets: TFxSet::default(),
            scopes: Vec::new(),
            cancel: None,
        }
    }

    /// Carry the outer request's scope table into this execution (root only).
    pub(in crate::query::batch) fn with_scopes(mut self, scopes: Vec<ScopeTable>) -> Self {
        self.scopes = scopes;
        self
    }

    /// Zero-based index of `repo_name` in THIS request's scope table
    /// (FK1 §A: `R` identifies a particular dictionary, not just a table
    /// spelling). No slot is ever synthesized: an unknown repo answers `None`.
    pub(in crate::query::batch) fn repo_scope_slot(&self, repo_name: &str) -> Option<u64> {
        self.scopes
            .iter()
            .position(|entry| entry.repo == repo_name)
            .map(|index| index as u64)
    }

    pub(in crate::query::batch) fn with_root_metadata(mut self, metadata: RequestMetadata) -> Self {
        self.root_metadata = Some(metadata);
        self
    }

    pub(in crate::query::batch) fn root_metadata(&self) -> Option<&RequestMetadata> {
        self.root_metadata.as_ref()
    }

    pub(in crate::query::batch) fn with_unreadable_sets(
        mut self,
        tables: TFxSet<(String, String)>,
    ) -> Self {
        self.unreadable_sets = tables;
        self
    }

    /// Reduce a `Set` reply to the given fields when its actor may not read
    /// the table: no stored field, no `_created`, no record id.
    pub(in crate::query::batch) fn limit_set_reply(
        &self,
        op: &SetOp,
        interner: &Interner,
        result: &mut WriteResult,
    ) -> Result<(), BatchError> {
        let table = (op.set.repo.clone(), op.set.table.clone());
        if !self.unreadable_sets.contains(&table) {
            return Ok(());
        }
        given_set_reply(op, interner, result)
            .map_err(|e| BatchError::query_coded("", "validation", e))
    }

    pub(in crate::query::batch) fn with_cancel_handle(
        mut self,
        cancel: Option<Arc<CancelHandle>>,
    ) -> Self {
        self.cancel = cancel;
        self
    }

    pub(in crate::query::batch) fn cancel_handle(&self) -> Option<&Arc<CancelHandle>> {
        self.cancel.as_ref()
    }

    pub(in crate::query::batch) fn check_cancelled(&self) -> Result<(), BatchError> {
        if self
            .cancel_handle()
            .is_some_and(|handle| handle.is_cancelled())
        {
            return Err(BatchError::Cancelled);
        }
        Ok(())
    }

    /// Tighten the cooperative deadline without changing whole-second wire limits.
    pub(in crate::query::batch) fn with_deadline_cap(
        mut self,
        deadline: Instant,
        cap: Duration,
    ) -> Self {
        let budget = cap.min(Duration::from_secs(
            self.limits.max_execution_time_secs.max(1),
        ));
        // Preserve the attachment instant's deadline through synchronous setup.
        self.deadline_cap = Some((deadline, budget));
        self
    }

    /// Inspect the actual caller-cap deadline consulted by `check`.
    #[cfg(test)]
    pub(in crate::query::batch) fn cap_deadline(&self) -> Option<Instant> {
        self.deadline_cap.map(|(deadline, _)| deadline)
    }

    /// Inspect budget metadata; request/policy time is enforced independently.
    #[cfg(test)]
    pub(in crate::query::batch) fn capped_budget(&self) -> Option<Duration> {
        self.deadline_cap.map(|(_, budget)| budget)
    }

    /// Test-only duration injection with the deadline's exact zero/overflow semantics.
    #[cfg(test)]
    pub(crate) fn from_duration(limits: &BatchLimits, duration: Duration) -> Self {
        Self {
            limits: limits.clone(),
            read_visibility_timeout_ms: 5000,
            deadline: ExecutionDeadline::from_duration(duration),
            deadline_cap: None,
            work: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            enforce_result_size: false,
            max_reply_bytes: None,
            root_metadata: None,
            unreadable_sets: TFxSet::default(),
            scopes: Vec::new(),
            cancel: None,
        }
    }

    pub(in crate::query::batch) fn with_read_visibility_timeout(mut self, timeout_ms: u64) -> Self {
        self.read_visibility_timeout_ms = timeout_ms;
        self
    }

    pub(crate) fn read_visibility_budget(&self) -> Duration {
        self.read_visibility_budget_at(Instant::now())
    }

    fn read_visibility_budget_at(&self, now: Instant) -> Duration {
        let mut budget = Duration::from_millis(self.read_visibility_timeout_ms);
        if let Some(remaining) = self.deadline.remaining_at(now) {
            budget = budget.min(remaining);
        }
        if let Some((deadline, _)) = self.deadline_cap {
            budget = budget.min(deadline.saturating_duration_since(now));
        }
        budget
    }

    #[cfg(test)]
    pub(in crate::query::batch) fn read_visibility_budget_at_for_test(
        &self,
        now: Instant,
    ) -> Duration {
        self.read_visibility_budget_at(now)
    }

    /// Borrow the limits owned by this execution scope.
    pub fn limits(&self) -> &BatchLimits {
        &self.limits
    }

    /// Work consumed so far, including the dispatch that exceeded the cap.
    pub fn work(&self) -> u64 {
        // Independent telemetry counter, not a payload publication mechanism.
        self.work.load(Ordering::Relaxed)
    }

    /// Charge dispatched work against the shared root budget.
    pub fn charge_work(&self, n: u64) -> Result<(), BatchError> {
        // This atomic only accounts for a budget, never publishes payload data.
        // Relaxed suffices; each dispatch pays exactly one atomic add.
        let previous = self.work.fetch_add(n, Ordering::Relaxed);
        match previous.checked_add(n) {
            Some(actual) if actual <= self.limits.max_total_work => Ok(()),
            total => {
                if total.is_none() {
                    // Cold overflow path: do not leave a wrapped, small budget.
                    self.work.fetch_max(u64::MAX, Ordering::Relaxed);
                }
                Err(BatchError::LimitExceeded {
                    kind: shamir_query_types::batch::LimitKind::Work,
                    actual: total.unwrap_or(u64::MAX),
                    max: self.limits.max_total_work,
                })
            }
        }
    }

    /// Check prospective work without reserving or charging it.
    pub fn check_work(&self, extra: u64) -> Result<(), BatchError> {
        // Not a reservation: nested dispatches still charge their actual work.
        match self.work.load(Ordering::Relaxed).checked_add(extra) {
            Some(actual) if actual <= self.limits.max_total_work => Ok(()),
            total => Err(BatchError::LimitExceeded {
                kind: shamir_query_types::batch::LimitKind::Work,
                actual: total.unwrap_or(u64::MAX),
                max: self.limits.max_total_work,
            }),
        }
    }

    pub(in crate::query::batch) fn with_max_reply_bytes(mut self, max: Option<usize>) -> Self {
        self.max_reply_bytes = max;
        self
    }

    /// The bound of an encoded reply whose estimate is close enough that it
    /// may be understated. `None` when there is no bound or the estimate is
    /// below seven eighths of it; then nobody has to measure.
    pub(in crate::query::batch) fn reply_bound_in_doubt(&self) -> Option<usize> {
        self.max_reply_bytes
            .filter(|max| u128::from(self.bytes()) * 8 >= (*max as u128) * 7)
    }

    /// Whether insertion should run the estimator (OFF never traverses values).
    pub fn enforce_result_size(&self) -> bool {
        self.enforce_result_size
    }

    /// Undo a charge for bytes the read has dropped again.
    pub(crate) fn release_bytes(&self, n: u64) {
        if self.enforce_result_size {
            self.bytes.fetch_sub(n, Ordering::Relaxed);
        }
    }

    /// Charge bytes materialized, including intermediates.
    pub fn charge_bytes(&self, n: u64) -> Result<(), BatchError> {
        if !self.enforce_result_size {
            return Ok(());
        }
        // Budget only, not payload publication. Mirror W6's cold overflow path.
        let previous = self.bytes.fetch_add(n, Ordering::Relaxed);
        match previous.checked_add(n) {
            Some(actual) if actual <= self.limits.max_result_size as u64 => {
                if self
                    .cancel
                    .as_ref()
                    .is_some_and(|handle| !handle.cover_result_bytes(actual))
                {
                    return Err(BatchError::query_coded(
                        "",
                        "server_busy",
                        "the shared response byte budget is full",
                    ));
                }
                Ok(())
            }
            total => {
                if total.is_none() {
                    self.bytes.fetch_max(u64::MAX, Ordering::Relaxed);
                }
                Err(BatchError::LimitExceeded {
                    kind: shamir_query_types::batch::LimitKind::ResultBytes,
                    actual: total.unwrap_or(u64::MAX),
                    max: self.limits.max_result_size as u64,
                })
            }
        }
    }

    /// Bytes consumed so far, including the charge that exceeded the cap.
    pub fn bytes(&self) -> u64 {
        // Independent telemetry counter, not a payload publication mechanism.
        self.bytes.load(Ordering::Relaxed)
    }

    /// Asked before every operation: both deadlines, then cancellation, then
    /// whether anyone still waits for the request.
    pub fn check(&self) -> Result<(), BatchError> {
        self.deadline.check()?;
        if let Some((deadline, budget)) = self.deadline_cap {
            // #2596: `deadline_now()` is the std monotonic clock in every
            // production build and in every unarmed task — the original
            // `std::time::Instant::now()` baseline byte-for-byte. Only inside
            // the test-util scope below does it read the TOKIO clock instead.
            if deadline_now() >= deadline {
                return Err(BatchError::ExecutionTimedOut {
                    budget_secs: budget.as_secs(),
                });
            }
        }
        self.check_cancelled()?;
        if self
            .cancel_handle()
            .is_some_and(|handle| handle.is_abandoned())
        {
            return Err(BatchError::Cancelled);
        }
        Ok(())
    }
}

impl ReadVisibilityScope for ExecScope {
    fn read_visibility_budget(&self) -> Duration {
        Self::read_visibility_budget(self)
    }

    fn cancel_handle(&self) -> Option<&CancelHandle> {
        self.cancel.as_deref()
    }

    fn check_running(&self) -> Result<(), DbError> {
        // Io carries the typed refusal through `DbResult`.
        self.check()
            .map_err(|error| DbError::Io(std::io::Error::other(error)))
    }
}

impl ReadByteMeter for ScopeRowMeter<'_> {
    fn charge(&self, bytes: u64) -> Result<(), DbError> {
        Self::charge(self, bytes)
    }

    fn charge_record(&self, record: &QueryRecord) -> Result<(), DbError> {
        Self::charge_record(self, record)
    }

    fn credit_survivors(&self, records: &[QueryRecord]) {
        Self::credit_survivors(self, records);
    }

    fn release(&self, bytes: u64) {
        self.scope.release_bytes(bytes);
    }

    fn byte_policy_enabled(&self) -> bool {
        self.scope.enforce_result_size()
    }

    fn viewed(&self, rows: u64) {
        Self::viewed(self, rows);
    }

    fn finish_rows(&self, returned: u64) {
        Self::finish_rows(self, returned);
    }
}

/// Detect the typed wake error without relying on an I/O kind or message.
pub(in crate::query::batch) fn is_request_cancelled(error: &DbError) -> bool {
    match error {
        DbError::Io(io) => io
            .get_ref()
            .is_some_and(|source| source.is::<shamir_tx::RequestCancelled>()),
        _ => false,
    }
}

// ============================================================================
// #2596 test-util deadline clock: the caller-cap deadline (minted in
// `Authorized::with_deadline_cap`, consulted in `ExecScope::check`) reads ONE
// clock, `deadline_now`, below. Production and any unarmed task read the std
// monotonic clock — the untouched baseline. The interactive-tx budget tests
// arm the scope (via the server's `tx_execute`, which wraps the batch future
// so the arm travels with it into the detached mutation worker) and then
// advance a PAUSED tokio clock: both the cap mint and the check now follow
// that advance, deterministically, with no wall-clock sleep anywhere.
// ============================================================================

#[cfg(any(test, feature = "test-util"))]
tokio::task_local! {
    /// Armed by the interactive-tx budget tests: when `true`, deadline
    /// reads follow the tokio clock. Outside the scope this is unset.
    static DEADLINE_FOLLOWS_TOKIO_FOR_TEST: bool;
}

/// "Now" for the caller-cap deadline: the std monotonic clock unless the
/// test-util scope above arms the tokio clock.
#[cfg(any(test, feature = "test-util"))]
pub(in crate::query::batch) fn deadline_now() -> Instant {
    if DEADLINE_FOLLOWS_TOKIO_FOR_TEST
        .try_with(|follows| *follows)
        .unwrap_or(false)
    {
        tokio::time::Instant::now().into_std()
    } else {
        Instant::now()
    }
}

/// Unarmed builds: the original std baseline, verbatim.
#[cfg(not(any(test, feature = "test-util")))]
pub(in crate::query::batch) fn deadline_now() -> Instant {
    Instant::now()
}

/// #2596 test-util scope: run `fut` with the caller-cap deadline reading the
/// tokio clock (`follows_tokio`) or the std clock (`false`, the baseline).
#[cfg(any(test, feature = "test-util"))]
pub async fn in_tokio_deadline_clock_scope<F: std::future::Future>(
    follows_tokio: bool,
    fut: F,
) -> F::Output {
    DEADLINE_FOLLOWS_TOKIO_FOR_TEST
        .scope(follows_tokio, fut)
        .await
}
