use shamir_connect::server::session::Session;
use shamir_db::query::batch::{BatchError, BatchOp, BatchRequest};
use shamir_query_types::batch::{BatchTreeVisitor, IsolationLevel, VisibilityWait};
use shamir_query_types::wire::WireFaultCode;
use shamir_types::access::{Action, ResourcePath};
use shamir_types::core::own_frame::on_heap;
use std::sync::Arc;

use crate::byte_budget::{
    run_with_guard_slot, stash_guard, stash_serialized_response, take_stashed_guard,
    take_stashed_serialized_response,
};
use crate::tx_registry::{InteractiveTx, TxAbortRelease, TxRegistryError};

use super::activity::server_busy_response;
use super::admin::{check_destructive_hmacs, is_coarse_admin_gate_exempt};
use super::handler::{
    abandon_with_session, DbResponse, DisconnectCancel, ParkedCommitCleanup, ShamirDbHandler,
    INTERACTIVE_TX_MAX_LIFETIME,
};
use super::scope_fence;

use crate::db_handler::config::NodeMode;

/// RV-SERVER-C73466A7: `execute`'s read-only replica gate applied to the
/// interactive path (same contract, same classifier). A `ReadOnly` node
/// still SERVES reads inside transactions — the card explicitly preserves
/// permitted reads (P0.md, "сохранении actor DAC и разрешённых reads") —
/// so a tx batch is rejected with the existing `read_only_replica` error
/// only when it contains a mutating operation, classified by the SAME
/// `BatchOp::is_write` visitor the non-transactional `execute` uses
/// (`handler.rs`). No-op for `ReadWrite`.
fn read_only_tx_write_gate(node_mode: NodeMode, batch: &BatchRequest) -> Option<DbResponse> {
    if node_mode != NodeMode::ReadOnly {
        return None;
    }
    for visit in BatchTreeVisitor::new(&batch.queries).filter(|visit| visit.body_depth().is_none())
    {
        let (alias, entry) = (visit.op.0.to_string(), visit.entry);
        if entry.op.is_write() {
            return Some(crate::db_handler::db_error_response(
                "read_only_replica",
                format!(
                    "query '{}' is a write; this node is a read-only replica",
                    alias
                ),
            ));
        }
    }
    None
}

impl ShamirDbHandler {
    /// The releaser a newly parked [`InteractiveTx`] must carry: it is bound to
    /// the repository RESOLVED for this handle, so a `RenameDb`/`RenameRepo`
    /// (or a `DropDb`) between `TxBegin` and the end of the transaction cannot
    /// make the release resolve nothing. `None` (the repository vanished
    /// between `tx_begin_as` and this insert) logs instead of dropping the
    /// locks silently.
    pub fn tx_abort_release(&self, db_name: &str, repo_name: &str) -> TxAbortRelease {
        let repo = self
            .db
            .get_db(db_name)
            .and_then(|db| db.get_repo(repo_name));
        super::activity::tx_abort_release(repo, Arc::clone(&self.background_jobs))
    }

    /// Phase B BEGIN — open an interactive tx, park it in the registry bound
    /// to this session, reply with the minted handle + snapshot version.
    ///
    /// R4b-1 — the `tx_open` unit of work is registered in the in-flight
    /// activity table (RAII guard) after every cheap fast-reject gate and
    /// BEFORE the engine open wait (`db.tx_begin_as`), so a BEGIN stuck
    /// waiting on the engine stays visible as `Running`; `client_rid` is the
    /// OPTIONAL transport request id carried alongside the minted
    /// [`RequestExecId`].
    pub(super) async fn tx_begin_with_rid(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        repo_name: &str,
        isolation: Option<IsolationLevel>,
        client_rid: Option<u32>,
    ) -> DbResponse {
        if let Err(e) = crate::version::check_query_lang(query_version) {
            return crate::db_handler::db_error_response(
                "unsupported_query_version",
                e.to_string(),
            );
        }
        // R4b-1 — in-flight registration, one insert + one RAII removal
        // (the guard owns the entry AND the per-session request slot).
        // Per-session cap (R4b-1 follow-up): a stamped session must
        // acquire a slot under `QueryLimitsCap::
        // max_in_flight_requests_per_session` HERE, before the engine
        // open wait; an exhausted session is rejected with the fixed
        // `server_busy` wire text (same code/message as the HTTP REST
        // executor and the serialized launcher overload frame) with no
        // side effect. Skipped ONLY for the stateless (handle-0)
        // fallback. The op-kind is the static discriminant name
        // `tx_open`; no query value ever enters the summary (privacy,
        // D3).
        // Visible in activity; interactive transaction rollback via operator
        // cancellation is deferred to R4b step 3.
        let _in_flight = match self.try_track_activity_request_with_cancellability(
            session, db_name, "tx_open", client_rid, false,
        ) {
            Ok(guard) => guard,
            Err(()) => return server_busy_response(),
        };

        // R3-2b — maintenance-gate enrollment for TxBegin. BEGIN can trigger
        // lazy recovery / fresh snapshot registration on the engine side, so
        // it enrolls unconditionally: admission is taken AFTER the version
        // check and the in-flight registration (a server-busy reject never
        // queues behind the gate) and BEFORE `db.tx_begin_as` touches any
        // transaction state; the guard is retained to the end of the call.
        let _maintenance = self.maintenance_admission().await;

        // RV-SERVER-C73466A7: TxBegin is NOT mode-gated — opening a
        // snapshot transaction is read-capable and a read-only replica must
        // keep serving reads inside interactive transactions. Writes are
        // refused per-op at TxExecute and at commit (below).
        let iso = isolation.unwrap_or(IsolationLevel::Snapshot);

        let actor = super::handler::session_actor(session);
        if let Err(e) = self
            .db
            .authorize_access(
                &actor,
                &ResourcePath::Database {
                    db: db_name.to_string(),
                },
                Action::Read,
            )
            .await
        {
            let err = BatchError::query_coded("", "access_denied", e.to_string());
            return crate::db_handler::db_error_response(
                super::handler::error_code(&err).to_string(),
                err.to_string(),
            );
        }
        // `IsolationLevel::as_str` is exactly that vocabulary (v4 enum).
        let begin = self
            .db
            .tx_begin_as(actor, db_name, repo_name, iso.as_str())
            .await;
        #[cfg(test)]
        self.begin_pause.pause().await;
        let (tx, guard, repo) = match begin {
            Ok(pair) => pair,
            Err(e) => {
                return crate::db_handler::db_error_response(
                    super::handler::error_code(&e).to_string(),
                    e.to_string(),
                )
            }
        };

        let handle = tx.tx_id.0;
        let snapshot_version = tx.snapshot_version;
        let it = InteractiveTx::new(
            tx,
            guard,
            session.session_id,
            session.user_id,
            db_name.to_string(),
            repo_name.to_string(),
            INTERACTIVE_TX_MAX_LIFETIME,
            super::activity::tx_abort_release(
                Some(repo.clone()),
                Arc::clone(&self.background_jobs),
            ),
        )
        .with_bound_repo(repo);
        // The release-tail owner is bound by the registry at registration
        // (`TxRegistry::register_activity`), never by the caller.
        match self.tx_registry.register_activity(
            handle,
            it,
            session.activity_handle(),
            Arc::from(session.username.as_str()),
        ) {
            // On reject the just-opened tx (`it`) drops = RAII rollback.
            Err(TxRegistryError::TxAlreadyOpen) => crate::db_handler::db_error_response(
                "tx_already_open",
                "session already has an open transaction",
            ),
            // R4b-1: tx ids are minted per repo; a collision with a tx from
            // another repo fails closed (the just-opened tx drops = rollback).
            Err(TxRegistryError::TxHandleCollision) => crate::db_handler::db_error_response(
                "tx_handle_conflict",
                "transaction handle already in use; retry (per-repo tx id collision)",
            ),
            Err(_) => {
                crate::db_handler::db_error_response("tx_error", "could not register transaction")
            }
            // The session ended while the transaction was opening.
            Ok(_) if session.is_ended() => {
                drop(self.tx_registry.remove_for_session(&session.session_id));
                crate::db_handler::db_error_response("access_denied", "the session ended")
            }
            Ok(_) => DbResponse::TxOpened {
                tx_handle: handle,
                snapshot_version,
                isolation: iso.as_str().to_string(),
            },
        }
    }

    /// Legacy test entry point: the pre-R4b-1 5-argument `tx_begin` (no
    /// transport request id). Test-only forwarding — identical semantics to
    /// `tx_begin_with_rid(..., None)`; the production caller (`handler.rs`)
    /// passes the transport `rid` via `tx_begin_with_rid`.
    #[cfg(test)]
    pub(super) async fn tx_begin(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        repo_name: &str,
        isolation: Option<IsolationLevel>,
    ) -> DbResponse {
        self.tx_begin_with_rid(session, query_version, db_name, repo_name, isolation, None)
            .await
    }

    /// Phase B EXECUTE — run one batch inside an open interactive tx (no
    /// commit). Applies the same per-batch gates as [`Self::execute`]
    /// (version, limits cap, admin, destructive-HMAC), then threads the
    /// parked `TxContext` through the engine glue.
    ///
    /// After a maintenance-admitted batch is handed off, dropping the request
    /// stops waiting for the reply, not execution or registry cleanup.
    ///
    /// R4b-1 — the batch is registered in the in-flight activity table
    /// (RAII guard) after every cheap fast-reject gate and BEFORE the
    /// registry acquire and the ctx-lock wait, so an execute stuck waiting
    /// for the parked context stays visible as `Running`. The op-kind is
    /// the static discriminant summary of the batch (homogeneous batches
    /// keep their `activity_name`; heterogeneous ones are conservatively
    /// `write`), derived in the same pre-flight visitor pass that rejects
    /// `ListActivity`, `CancelRequest`, `CancelTx`, `CancelCursorAdmin`,
    /// `ListShapeStats`, `ResetShapeStats`, `ReadLog`, `ReadAudit` and
    /// `ServerMetrics` —
    /// never from arguments (privacy, D3).
    pub(super) async fn tx_execute_with_rid(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        tx_handle: u64,
        batch: BatchRequest,
        ctx: &super::execute::ExecuteCtx<'_>,
    ) -> DbResponse {
        on_heap(|| {
            self.tx_execute_inner(
                session,
                query_version,
                db_name,
                tx_handle,
                batch,
                ctx.client_rid(),
            )
        })
        .await
    }

    /// The tx-execute body, parameterized directly: the rid-carrying entry
    /// (above) reads the transport request id from the dispatch ctx, the
    /// legacy test entry passes none.
    async fn tx_execute_inner(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        tx_handle: u64,
        batch: BatchRequest,
        client_rid: Option<u32>,
    ) -> DbResponse {
        if let Err(e) = crate::version::check_query_lang(query_version) {
            return crate::db_handler::db_error_response(
                "unsupported_query_version",
                e.to_string(),
            );
        }

        // R3-2b — an online-export operation is NEVER valid inside an
        // interactive transaction. Reject EVERY form (standalone, mixed
        // with other ops, or nested inside a Batch/ForEach body at any
        // depth) HERE, before the read-only gate, before the in-flight
        // registration and before any admission lock or partial mutation —
        // and reject unauthorized callers before reporting the invalid form.
        if BatchTreeVisitor::new(&batch.queries).any(|visit| {
            matches!(
                visit.entry.op,
                shamir_query_types::batch::BatchOp::StartExport(_)
                    | shamir_query_types::batch::BatchOp::ExportStatus(_)
                    | shamir_query_types::batch::BatchOp::CancelExport(_)
            )
        }) {
            if let Some(refusal) = super::export_gate::scram_superuser_refusal(session) {
                return refusal;
            }
            return crate::db_handler::db_error_response(
                "online_export_invalid_form",
                "online export operations require a standalone, \
                          nontransactional, top-level single-operation batch",
            );
        }

        if let Some(resp) = read_only_tx_write_gate(self.node_mode, &batch) {
            return resp;
        }

        // R4b-1 — a listing is never transactional. Reject EVERY form
        // (nested in a Batch/ForEach body, mixed with other ops, or
        // standalone) here, BEFORE admission and before the ctx lock is
        // taken, mirroring the `execute` pre-flight. The snapshot of an
        // interactive tx must never serve an operator view that is
        // explicitly nontransactional. The SAME walk derives the batch's
        // op-kind summary (static discriminant names only) AND detects a
        // nested visibility_wait (folded walk, R4b-1 follow-up);
        // precedence is preserved — an activity control op anywhere in the tree
        // is rejected DURING the walk, before the post-walk
        // visibility_wait check runs.
        let mut seen_op: Option<&'static str> = None;
        let mut uniform_ops = true;
        let mut nested_visibility_wait = false;
        for visit in BatchTreeVisitor::new(&batch.queries) {
            let control_op = match &visit.entry.op {
                BatchOp::ListActivity(_) => Some("ListActivity"),
                BatchOp::CancelRequest(_) => Some("CancelRequest"),
                BatchOp::CancelTx(_) => Some("CancelTx"),
                BatchOp::CancelCursorAdmin(_) => Some("CancelCursorAdmin"),
                // R4b step 4: a shape listing or wipe is never transactional
                // (node-local telemetry outside the snapshot), and a reset
                // must never be applied under an open transaction's view of
                // the repository.
                BatchOp::ListShapeStats(_) => Some("ListShapeStats"),
                BatchOp::ResetShapeStats(_) => Some("ResetShapeStats"),
                // The log, the audit log and the metrics are about the node.
                BatchOp::ReadLog(_) => Some("ReadLog"),
                BatchOp::ReadAudit(_) => Some("ReadAudit"),
                BatchOp::ServerMetrics(_) => Some("ServerMetrics"),
                _ => None,
            };
            if let Some(op) = control_op {
                return crate::db_handler::db_error_response(
                    "invalid_request",
                    format!("{op} is not allowed inside a transactional batch"),
                );
            }
            let name = visit.entry.op.activity_name();
            match seen_op {
                None => seen_op = Some(name),
                Some(prev) if prev != name => uniform_ops = false,
                _ => {}
            }
            match &visit.entry.op {
                shamir_query_types::batch::BatchOp::Batch(sub) => {
                    nested_visibility_wait |= sub.batch.visibility_wait.is_some();
                }
                shamir_query_types::batch::BatchOp::ForEach(fe) => {
                    nested_visibility_wait |= fe.batch.visibility_wait.is_some();
                }
                // Only container operations carry nested BatchRequest options.
                _ => {}
            }
        }
        let tx_batch_op_kind = match (seen_op, uniform_ops) {
            (Some(name), true) => name,
            _ => "write",
        };
        if batch.visibility_wait.is_some() || nested_visibility_wait {
            return crate::db_handler::db_error_response(
                "validation",
                "visibility_wait is commit-only; use TxCommit",
            );
        }

        // Admin / auth gate. An explicit 4-op allowlist (`List`,
        // `AccessTree`, `DescribeTable`, `GetTableSchema` — task #553, see
        // `is_coarse_admin_gate_exempt`) is exempted from this coarse
        // block; each still runs its own real per-table/per-path
        // authorization further down the stack.
        if !session.permissions.is_superuser {
            for visit in
                BatchTreeVisitor::new(&batch.queries).filter(|visit| visit.body_depth().is_none())
            {
                let (alias, entry) = (visit.op.0.to_string(), visit.entry);
                if entry.op.is_admin() && !is_coarse_admin_gate_exempt(&entry.op) {
                    return crate::db_handler::db_error_response(
                        "permission_denied",
                        format!("query '{}' requires superuser (admin/auth op)", alias),
                    );
                }
            }
        }

        // Destructive-op HMAC gate (same "did you mean it" guard as `execute`).
        if let Err((alias, code, message)) = check_destructive_hmacs(session, db_name, &batch) {
            return crate::db_handler::db_error_response(
                code,
                format!("query '{}': {}", alias, message),
            );
        }

        // Missing scopes are refused before any admission.
        let actor = super::handler::session_actor(session);
        if let Some(refusal) = scope_fence::preflight(&self.db, db_name, &actor, &batch).await {
            return refusal;
        }
        let batch = scope_fence::with_control_fences(&batch, None).unwrap_or(batch);

        // R4b-1 — in-flight registration, one insert + one RAII removal
        // (the guard owns the entry AND the per-session request slot),
        // after every cheap gate (visibility, admin/auth, HMAC) and
        // before the registry acquire / ctx-lock waits. The per-session
        // cap (see `tx_begin_with_rid`) rejects an exhausted session with
        // the fixed `server_busy` text before any execution.
        // Visible in activity; interactive transaction rollback via operator
        // cancellation is deferred to R4b step 3.
        let _in_flight = match self.try_track_activity_request_with_cancellability(
            session,
            db_name,
            tx_batch_op_kind,
            client_rid,
            false,
        ) {
            Ok(guard) => guard,
            Err(()) => return server_busy_response(),
        };

        // Look up the handle and verify it belongs to this session.
        let (it, _lease) = match self
            .tx_registry
            .acquire_owned(tx_handle, &session.session_id)
        {
            Ok(acquired) => acquired,
            Err(TxRegistryError::TxNotFound) => {
                return crate::db_handler::db_error_response(
                    "tx_not_found",
                    format!("no open transaction for handle {}", tx_handle),
                );
            }
            Err(_) => {
                return crate::db_handler::db_error_response(
                    "tx_forbidden",
                    "transaction handle does not belong to this session",
                )
            }
        };

        // The lease prevents idle reap only. Never follow a reused handle.
        let registry = Arc::clone(&self.tx_registry);
        let sid = session.session_id;
        let revalidate = move |original: &Arc<InteractiveTx>| {
            if !registry
                .get_owned(tx_handle, &sid)
                .is_ok_and(|current| Arc::ptr_eq(&current, original))
            {
                return Some(crate::db_handler::db_error_response(
                    "tx_not_found",
                    format!("no open transaction for handle {}", tx_handle),
                ));
            }
            if original.remaining_lifetime().is_zero() {
                registry.remove_owned(tx_handle, original);
                return Some(crate::db_handler::db_error_response(
                    "tx_expired",
                    "interactive transaction exceeded its absolute lifetime",
                ));
            }
            None
        };
        if let Some(refusal) = revalidate(&it) {
            return refusal;
        }

        // The handle is pinned to one (db, repo); every TxExecute must match.
        if it.db() != db_name {
            return crate::db_handler::db_error_response(
                "tx_wrong_db",
                format!("handle pinned to db '{}', got '{}'", it.db(), db_name),
            );
        }
        if let Some(refusal) = self.tx_repo_refusal(db_name, tx_handle, &it, &batch).await {
            return refusal;
        }
        if let Some(refusal) = revalidate(&it) {
            return refusal;
        }

        let cancel = Arc::clone(_in_flight.cancel_handle());
        abandon_with_session(&cancel, self.session_store.as_ref(), session);
        if cancel.is_abandoned() {
            return super::cursor_handlers::error_response(&BatchError::Cancelled);
        }
        // Every wait below ends with the transaction, so a parked request never
        // keeps the record locks and the snapshot of one that is over.
        let ended = move || {
            crate::db_handler::db_error_response(
                "tx_not_found",
                format!("no open transaction for handle {}", tx_handle),
            )
        };
        let reservation = tokio::select! {
            biased;
            () = it.ended() => return revalidate(&it).unwrap_or_else(ended),
            reservation = self.reserve_batch_reply(session, &batch, &cancel) => reservation,
        };
        // Timeout and cancellation must not mask an ended transaction.
        if let Some(refusal) = revalidate(&it) {
            return refusal;
        }
        let (mut budget, growth) = match reservation {
            Ok(reservation) => reservation,
            Err(refusal) => return refusal,
        };
        if cancel.is_abandoned() {
            return super::cursor_handlers::error_response(&BatchError::Cancelled);
        }
        let (size_cap, error_cap) = self.batch_reply_caps(&batch);

        // Share the leaf classification with stateless Execute, not its
        // backup-control exemption: TxExecute previously enrolled CancelBackup.
        // Commit takes its own admission when staged writes land.
        let writes = BatchTreeVisitor::new(&batch.queries)
            .any(|visit| super::execute::op_needs_maintenance_admission(&visit.entry.op));
        let admission = if writes {
            let admitted = tokio::select! {
                biased;
                () = it.ended() => return revalidate(&it).unwrap_or_else(ended),
                admitted = self.admit_write() => admitted,
            };
            if let Some(refusal) = revalidate(&it) {
                return refusal;
            }
            match admitted {
                Ok(admission) => Some(admission),
                Err(()) => return server_busy_response(),
            }
        } else {
            None
        };
        // The repository may have been replaced during the waits.
        if budget.is_some() || writes {
            if let Some(refusal) = self.tx_repo_refusal(db_name, tx_handle, &it, &batch).await {
                return refusal;
            }
        }

        let engine_cancel = Arc::clone(&cancel);
        let repo_observer = self
            .audit
            .as_ref()
            .map(|audit| super::repo_audit::repo_audit_observer(audit.clone(), session));
        let db = Arc::clone(&self.db);
        let tx_registry = Arc::clone(&self.tx_registry);
        let policy = self.execution_policy();
        let max_tx_bytes = self.tx_limits.max_tx_bytes;
        let execute = async move {
            let (_admission, _in_flight, _lease) = (admission, _in_flight, _lease);
            let mut guard = tokio::select! {
                biased;
                () = it.ended() => return revalidate(&it).unwrap_or_else(ended),
                guard = it.ctx().lock() => guard,
            };
            if let Some(refusal) = revalidate(&it) {
                return refusal;
            }
            let Some(tx) = guard.as_mut() else {
                return ended();
            };
            let remaining = it.remaining_lifetime();
            let exec = if engine_cancel.is_abandoned() {
                Err(BatchError::Cancelled)
            } else if remaining.is_zero() {
                Err(BatchError::ExecutionTimedOut { budget_secs: 0 })
            } else {
                tx.set_staged_limit(max_tx_bytes);
                on_heap(|| {
                    db.tx_execute_with_options(
                        actor,
                        it.db(),
                        &batch,
                        tx,
                        shamir_db::TxExecOptions {
                            policy,
                            deadline_cap: Some(remaining),
                            repo_admin_observer: repo_observer,
                            cancel: Some(engine_cancel),
                        },
                    )
                })
                .await
            };
            if let (Some(held), Some(growth)) = (budget.as_mut(), growth.as_ref()) {
                held.absorb(growth);
            }

            // A queued commit may already own a lease. Clear the context before
            // releasing its lock if this batch cannot safely be committed.
            let refusal = match exec {
                Ok(response) => {
                    let staged_bytes = guard.as_ref().map_or(0, |tx| tx.staged_bytes());
                    if staged_bytes > max_tx_bytes {
                        crate::db_handler::db_error_response(
                            "tx_too_large",
                            format!(
                                "interactive transaction exceeded max_tx_bytes ({} > {})",
                                staged_bytes, max_tx_bytes
                            ),
                        )
                    } else {
                        let reply = DbResponse::TxBatch { response };
                        let Some(refusal) = super::execute::finalize_batch_reply(
                            &reply, None, false, size_cap, budget,
                        ) else {
                            return reply;
                        };
                        if !writes
                            && matches!(&refusal, DbResponse::Error { fault } if fault.code == WireFaultCode::ServerBusy)
                        {
                            return refusal;
                        }
                        refusal
                    }
                }
                Err(e) => {
                    // Disposition follows the engine error, not an encoding refusal.
                    let (reply, canonical) = super::execute::engine_error_reply(&e);
                    let cap = if canonical { error_cap } else { size_cap };
                    let response =
                        super::execute::finalize_batch_reply(&reply, None, false, cap, budget)
                            .unwrap_or(reply);
                    if !matches!(
                        e,
                        BatchError::ExecutionTimedOut { .. }
                            | BatchError::LimitExceeded { .. }
                            | BatchError::Cancelled
                    ) {
                        return response;
                    }
                    response
                }
            };
            let cleanup = ParkedCommitCleanup::new(guard.take(), Arc::clone(it.abort_release()));
            tx_registry.remove_owned(tx_handle, &it);
            drop(guard);
            drop(cleanup);
            refusal
        };

        // #2596 (test-only): a write batch runs on a DETACHED mutation
        // worker (below), and task-locals are NOT inherited across a spawn.
        // The armed statement pause and tokio-following deadline clock are
        // therefore wrapped around `execute` HERE, so the scopes travel with
        // the future into the worker task. Unarmed test and production
        // builds keep `execute` byte-for-byte unchanged (both scopes inert).
        #[cfg(test)]
        let execute = {
            let seams = self.begin_pause.tx_budget_seams.clone();
            async move { seams.run(execute).await }
        };

        if writes {
            // The response budget and serialized bytes must cross the detached
            // worker boundary explicitly; task-locals do not cross tokio::spawn.
            let worker = run_with_guard_slot(async move {
                let response = execute.await;
                (
                    response,
                    take_stashed_guard(),
                    take_stashed_serialized_response(),
                )
            });
            let Some(worker) = self.owned_mutation_tasks().spawn(worker) else {
                return server_busy_response();
            };
            let disconnect_cancel = DisconnectCancel::new(cancel);
            let joined = worker.await;
            disconnect_cancel.disarm();
            let Ok((response, guard, bytes)) = joined else {
                return crate::db_handler::db_error_response(
                    "internal_error",
                    "cannot complete database request",
                );
            };
            if let Some(guard) = guard {
                stash_guard(guard);
            }
            if let Some(bytes) = bytes {
                stash_serialized_response(bytes);
            }
            response
        } else {
            execute.await
        }
    }

    /// Refuse a batch whose transaction belongs to a repository that was
    /// replaced or that the batch does not target. A transaction that can never
    /// serve again is removed (identity-checked).
    async fn tx_repo_refusal(
        &self,
        db_name: &str,
        tx_handle: u64,
        it: &Arc<InteractiveTx>,
        batch: &BatchRequest,
    ) -> Option<DbResponse> {
        // Before the binding check: a client holding the replaced repository's
        // dictionary must learn that it is stale.
        if let Some((refusal, repo_gone)) = scope_fence::stale_tx_scope(
            &self.db,
            db_name,
            it.repo(),
            &batch.scopes,
            it.bound_repo(),
        ) {
            if repo_gone {
                self.tx_registry.remove_owned(tx_handle, it);
            }
            return Some(refusal);
        }
        let reason = super::tx_binding::tx_execute_binding_refusal(
            &self.db,
            db_name,
            it.repo(),
            shamir_query_types::batch::distinct_repos(&batch.queries),
            it.bound_repo(),
        )
        .await?;
        self.tx_registry.remove_owned(tx_handle, it);
        Some(crate::db_handler::db_error_response(
            "tx_wrong_repo",
            reason,
        ))
    }

    /// Phase B COMMIT — remove the handle from the registry, run the Phase-A
    /// commit pipeline on its `TxContext`, reply with the `TransactionInfo`.
    /// The owning `Arc` (and thus the `SnapshotGuard`) is held alive until
    /// commit returns, so the MVCC snapshot stays pinned through commit.
    pub(super) async fn tx_commit(
        &self,
        session: &Session,
        db_name: &str,
        tx_handle: u64,
    ) -> DbResponse {
        self.tx_commit_with_options(session, db_name, tx_handle, None)
            .await
    }

    pub(super) async fn tx_commit_with_options(
        &self,
        session: &Session,
        db_name: &str,
        tx_handle: u64,
        wait: Option<VisibilityWait>,
    ) -> DbResponse {
        // R3-2b — maintenance-gate enrollment for TxCommit. A commit can
        // land staged writes, and whether it did cannot be known without
        // taking the ctx lock, so the admission is taken UNCONDITIONALLY at
        // the top — before `get_owned`, `begin_commit` or any ctx lock —
        // and retained through the commit pipeline (the guard drops at the
        // end of this fn, after `tx_commit_as_with_options` returned). A
        // snapshot-only commit therefore also queues behind a freeze; the
        // wait is bounded by the export job's ceiling and the tx's own
        // absolute lifetime (INTERACTIVE_TX_MAX_LIFETIME) still bounds the
        // parked handle on the registry side.
        let _maintenance = self.maintenance_admission().await;

        let it = match self.tx_registry.get_owned(tx_handle, &session.session_id) {
            Ok(it) => it,
            Err(TxRegistryError::TxNotFound) => {
                return crate::db_handler::db_error_response(
                    "tx_not_found",
                    format!("no open transaction for handle {}", tx_handle),
                );
            }
            Err(_) => {
                return crate::db_handler::db_error_response(
                    "tx_forbidden",
                    "transaction handle does not belong to this session",
                )
            }
        };
        if it.db() != db_name {
            return crate::db_handler::db_error_response(
                "tx_wrong_db",
                format!("handle pinned to db '{}', got '{}'", it.db(), db_name),
            );
        }

        // RV-SERVER-C73466A7: a read-only node must never land staged
        // writes. The commit is refused ONLY when the tx actually staged a
        // write; a read-only (snapshot) tx commits normally.
        let (staged_bytes, rollback_only) = {
            let guard = it.ctx().lock().await;
            guard
                .as_ref()
                .map_or((0, false), |tx| (tx.staged_bytes(), tx.is_rollback_only()))
        };
        // Refused while still parked, so the client can roll the handle back.
        if rollback_only {
            return super::cursor_handlers::error_response(
                &shamir_db::query::batch::rollback_only_error(),
            );
        }
        if self.node_mode == NodeMode::ReadOnly && staged_bytes > 0 {
            return crate::db_handler::db_error_response(
                "read_only_replica",
                format!(
                    "transaction has staged writes ({} bytes); this node is a read-only replica",
                    staged_bytes
                ),
            );
        }

        // Commit observation guard (R4b-1): the handle leaves `open` here —
        // no concurrent TxExecute, re-register or reap can find it, so the tx
        // is no longer executable — but the activity-mirror row stays visible
        // as `AwaitingCommit` until `commit_guard` drops, i.e. until the
        // commit pipeline returned (success or failure). The guard holds no
        // ctx lock and never makes the tx executable. `None` = raced the
        // reaper between `get_owned` and now.
        let _commit_guard = match self.tx_registry.begin_commit(tx_handle, &it) {
            Some(guard) => guard,
            None => {
                return crate::db_handler::db_error_response(
                    "tx_not_found",
                    format!("no open transaction for handle {}", tx_handle),
                );
            }
        };

        // Invalid commit policy consumes a correctly addressed owned handle too.
        // Dropping `it` releases the snapshot and rolls back staged writes.
        let wait = match self.transactions.resolve_commit_wait(wait) {
            Ok(wait) => wait,
            Err(e) => {
                drop(it);
                return crate::db_handler::db_error_response(
                    "visibility_wait_invalid",
                    e.to_string(),
                );
            }
        };
        let actor = super::handler::session_actor(session);
        let tx = it.ctx().lock().await.take();
        let staged = tx
            .as_ref()
            .map(|tx| tx.staged_access.clone())
            .unwrap_or_default();
        let mut cleanup = ParkedCommitCleanup::new(tx, Arc::clone(it.abort_release()));
        #[cfg(test)]
        self.pause_commit_after_take(tx_handle).await;
        if let Err(e) = self.db.authorize_tx_commit(&actor, db_name, &staged).await {
            let err = BatchError::query_coded("", "access_denied", e.to_string());
            cleanup.release_now().await;
            return crate::db_handler::db_error_response(
                super::handler::error_code(&err).to_string(),
                err.to_string(),
            );
        }
        let release = Arc::clone(&cleanup.release);
        let commit = match cleanup.disarm() {
            Some(tx) => {
                drop(cleanup);
                self.db
                    .tx_commit_parked_as(
                        db_name,
                        it.repo(),
                        it.bound_repo(),
                        tx,
                        release,
                        Some(wait),
                    )
                    .await
            }
            None => Err(BatchError::QueryError {
                alias: String::new(),
                message: "transaction is already committed or rolled back".into(),
                code: None,
            }),
        };
        // `it` (holding the SnapshotGuard) drops here, AFTER commit returned —
        // the snapshot stayed pinned through commit.
        drop(it);
        match commit {
            Ok(transaction) => DbResponse::TxCommitted { transaction },
            Err(e) => crate::db_handler::db_error_response(
                super::handler::error_code(&e).to_string(),
                e.to_string(),
            ),
        }
    }

    /// Phase B ROLLBACK — remove the handle and drop the parked tx (RAII
    /// rollback, no storage side effects).
    pub(super) async fn tx_rollback(
        &self,
        session: &Session,
        db_name: &str,
        tx_handle: u64,
    ) -> DbResponse {
        let it = match self.tx_registry.get_owned(tx_handle, &session.session_id) {
            Ok(it) => it,
            Err(TxRegistryError::TxNotFound) => {
                return crate::db_handler::db_error_response(
                    "tx_not_found",
                    format!("no open transaction for handle {}", tx_handle),
                );
            }
            Err(_) => {
                return crate::db_handler::db_error_response(
                    "tx_forbidden",
                    "transaction handle does not belong to this session",
                )
            }
        };
        if it.db() != db_name {
            return crate::db_handler::db_error_response(
                "tx_wrong_db",
                format!("handle pinned to db '{}', got '{}'", it.db(), db_name),
            );
        }
        // Identity-checked removal (R4b-1): if the reaper already took the
        // tx and another one was re-registered under the same per-repo id,
        // the fresh transaction survives (this rollback drops only OUR
        // parked tx). `None` = raced; the response is unchanged.
        self.tx_registry.remove_owned(tx_handle, &it);
        // Last ref drops here → InteractiveTx drops → TxContext drops (RAII
        // rollback) and the SnapshotGuard releases the GC pin.
        drop(it);
        DbResponse::TxRolledBack { tx_handle }
    }
}

#[cfg(test)]
impl ShamirDbHandler {
    /// Legacy test entry points: the pre-R4b-1 signatures without a
    /// transport request id. Test-only forwarding — identical semantics to
    /// the `*_with_rid(..., None)` forms; the production caller
    /// (`handler.rs`) passes the transport `rid` through the `_with_rid`
    /// methods.
    pub(super) async fn tx_execute(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        tx_handle: u64,
        batch: BatchRequest,
    ) -> DbResponse {
        self.tx_execute_inner(session, query_version, db_name, tx_handle, batch, None)
            .await
    }
}
