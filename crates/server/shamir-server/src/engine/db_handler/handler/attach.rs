use std::sync::Arc;
use std::time::Instant;

use shamir_connect::server::session::{Session, SessionStore};
use shamir_db::query::read::ReadQuery;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::CursorId;
use shamir_types::core::own_frame::on_heap;

use super::super::config::SlowQueryConfig;
use super::super::execute::ExecuteCtx;
use super::core::{DbResponse, ShamirDbHandler};
use super::export_activity::ExportActivityProjection;
use crate::boot::config::diagnostics::logical::export_online::OnlineExport;
use shamir_db::engine::db_instance::logical_export::MaintenanceGate;

/// One finished batch, as the slow-query line names it.
pub(in crate::engine::db_handler) struct SlowBatch<'a> {
    pub(in crate::engine::db_handler) measured_us: u64,
    pub(in crate::engine::db_handler) db: &'a str,
    pub(in crate::engine::db_handler) user: &'a str,
    pub(in crate::engine::db_handler) queries: usize,
    pub(in crate::engine::db_handler) request_exec_id: u64,
    pub(in crate::engine::db_handler) client_rid: Option<u32>,
    pub(in crate::engine::db_handler) outcome: &'a str,
}

/// Boot metadata captured at server launch (see `with_operator_boot`).
/// `pub(in crate::engine::db_handler)` on purpose (= `pub(in crate::engine::db_handler)`): only
/// the launcher attaches it and only the `operator_state` handler reads
/// it — no wider surface is needed (admin-shell PR3 review: minimal
/// visibility).
#[derive(Clone)]
pub(in crate::engine::db_handler) struct OperatorBootContext {
    /// `Instant::now()` at the very start of `launch_inner`.
    pub(in crate::engine::db_handler) started_at: std::time::Instant,
    /// Format epoch observed in the data directory at boot.
    pub(in crate::engine::db_handler) observed_format_epoch: u64,
    /// What the format-stamp check did (created/adopted/unchanged/...).
    pub(in crate::engine::db_handler) format_stamp: shamir_sync::format_stamp::StampOutcome,
    /// Configured replication node id, if any.
    pub(in crate::engine::db_handler) node_id: Option<String>,
}

impl ShamirDbHandler {
    pub(crate) fn with_online_export(mut self, service: Arc<OnlineExport>) -> Self {
        // Project the live export job into this handler's activity view
        // (same table, same scope/privacy rules as every other job). A
        // second attach attempt cannot overwrite the once-set projection.
        service.set_activity_projection(std::sync::Arc::new(ExportActivityProjection::new(
            std::sync::Arc::clone(&self.activity_requests),
        )));
        self.online_export = Some(service);
        self
    }

    /// R3-2b — install the shared server-wide maintenance gate. The gate
    /// is `Clone` and internally `Arc`-backed, so the boot path builds ONE
    /// instance and hands clones to the handler, the future online-export
    /// job and any other enrolled mutation entry point; a clone made from
    /// an already-built handler (the handler derives `Clone`) shares the
    /// same gate state. Until this is called (tests, minimal boots) the
    /// handler runs unenrolled: admission fast-paths and behaviour is
    /// byte-identical to the pre-gate code.
    pub(crate) fn with_maintenance_gate(mut self, gate: MaintenanceGate) -> Self {
        self.maintenance = Some(gate);
        self
    }

    /// Share the process-local session family store with the connection
    /// layer. Called once from the server boot path.
    pub fn with_session_family_store(
        mut self,
        store: Arc<shamir_connect::server::family::store::SessionFamilyStore>,
    ) -> Self {
        self.family_store = Some(store);
        self.watch_revocations();
        self
    }

    /// Give this handler access to the server-wide [`SessionStore`], so that
    /// logout, kick, revocations and `ChangePasswordVerify` (spec §12.5.3) can
    /// end sessions.
    /// Without this, `SessionStore` — which is owned by the connection/
    /// server layer and passed to `dispatch_request_view` as its own
    /// parameter, not through the `RequestHandler` trait — is unreachable
    /// from inside `handle`. Default `None`: the credential update in
    /// `ChangePasswordVerify` still lands, but the session-kill step is
    /// skipped.
    pub fn with_session_store(mut self, session_store: Arc<SessionStore>) -> Self {
        self.session_store = Some(session_store);
        self.watch_revocations();
        self
    }

    /// Attach operator boot metadata (launch instant, observed format
    /// epoch, stamp outcome, replication node id). Called once from the
    /// server boot path; `pub(crate)` so only the launcher can attach it.
    pub(crate) fn with_operator_boot(
        mut self,
        started_at: std::time::Instant,
        observed_format_epoch: u64,
        format_stamp: shamir_sync::format_stamp::StampOutcome,
        node_id: Option<String>,
    ) -> Self {
        self.operator_boot = Some(OperatorBootContext {
            started_at,
            observed_format_epoch,
            format_stamp,
            node_id,
        });
        self
    }

    /// Set the slow-query threshold (use [`SlowQueryConfig::from_ms`]).
    /// Returns `self` so the call can be chained after `with_admin`.
    pub fn with_slow_query(mut self, slow_query: SlowQueryConfig) -> Self {
        self.slow_query = slow_query;
        self
    }

    /// Test-only: pin the `elapsed_us` the slow-query decision sees, so a
    /// WARN assertion never depends on how long the real read happened to
    /// take (see [`Self::slow_query_elapsed`]).
    #[cfg(any(test, feature = "test-util"))]
    pub fn with_slow_query_elapsed(mut self, elapsed_us: u64) -> Self {
        self.slow_query_elapsed_override = Some(elapsed_us);
        self
    }

    /// The `elapsed_us` every slow-query decision compares and logs: the
    /// pinned test seam when present, the measured value otherwise. The
    /// `#[cfg]` lives here alone so production has no seam surface.
    pub(in crate::engine::db_handler) fn slow_query_elapsed(&self, measured: u64) -> u64 {
        #[cfg(any(test, feature = "test-util"))]
        if let Some(pinned) = self.slow_query_elapsed_override {
            return pinned;
        }
        measured
    }

    /// WARN line of a batch over the threshold, whatever its outcome.
    pub(in crate::engine::db_handler) fn warn_slow_batch(&self, batch: SlowBatch<'_>) {
        let elapsed_us = self.slow_query_elapsed(batch.measured_us);
        if self.slow_query.threshold_us == 0 || elapsed_us <= self.slow_query.threshold_us {
            return;
        }
        tracing::warn!(
            elapsed_us = elapsed_us,
            threshold_us = self.slow_query.threshold_us,
            db = batch.db,
            user = batch.user,
            queries = batch.queries,
            request_exec_id = batch.request_exec_id,
            client_rid = ?batch.client_rid,
            outcome = batch.outcome,
            "slow query",
        );
    }
}

/// One finished request, as its slow-query line names it.
struct SlowRequest<'a> {
    request: &'static str,
    started: Instant,
    /// Empty for a fetch: the request names only the cursor.
    db: &'a str,
    user: &'a str,
    queries: usize,
    client_rid: Option<u32>,
}

impl ShamirDbHandler {
    fn warn_slow_request(&self, slow: SlowRequest<'_>, response: &DbResponse) {
        let measured = u64::try_from(slow.started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let elapsed_us = self.slow_query_elapsed(measured);
        if self.slow_query.threshold_us == 0 || elapsed_us <= self.slow_query.threshold_us {
            return;
        }
        let outcome = match response {
            DbResponse::Error { fault } => crate::db_handler::db_fault_label(fault),
            _ => "ok".to_string(),
        };
        tracing::warn!(
            elapsed_us = elapsed_us,
            threshold_us = self.slow_query.threshold_us,
            request = slow.request,
            db = slow.db,
            user = slow.user,
            queries = slow.queries,
            client_rid = ?slow.client_rid,
            outcome = outcome.as_str(),
            "slow query",
        );
    }

    pub(in crate::engine::db_handler) async fn tx_execute_timed(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        tx_handle: u64,
        batch: BatchRequest,
        ctx: &ExecuteCtx<'_>,
    ) -> DbResponse {
        let started = Instant::now();
        let queries = batch.queries.len();
        let response = on_heap(|| {
            self.tx_execute_with_rid(session, query_version, db_name, tx_handle, batch, ctx)
        })
        .await;
        let slow = SlowRequest {
            request: "tx_execute",
            started,
            db: db_name,
            user: &session.username,
            queries,
            client_rid: ctx.client_rid(),
        };
        self.warn_slow_request(slow, &response);
        response
    }

    pub(in crate::engine::db_handler) async fn create_cursor_timed(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        query: ReadQuery,
        page_size: u32,
        scopes: Vec<ScopeTable>,
    ) -> DbResponse {
        let started = Instant::now();
        let response = on_heap(|| {
            self.create_cursor(session, query_version, db_name, query, page_size, scopes)
        })
        .await;
        let slow = SlowRequest {
            request: "create_cursor",
            started,
            db: db_name,
            user: &session.username,
            queries: 1,
            client_rid: None,
        };
        self.warn_slow_request(slow, &response);
        response
    }

    pub(in crate::engine::db_handler) async fn fetch_next_timed(
        &self,
        session: &Session,
        cursor_id: CursorId,
        page_size: Option<u32>,
    ) -> DbResponse {
        let started = Instant::now();
        let response = on_heap(|| self.fetch_next(session, cursor_id, page_size)).await;
        let slow = SlowRequest {
            request: "fetch_next",
            started,
            db: "",
            user: &session.username,
            queries: 1,
            client_rid: None,
        };
        self.warn_slow_request(slow, &response);
        response
    }
}
