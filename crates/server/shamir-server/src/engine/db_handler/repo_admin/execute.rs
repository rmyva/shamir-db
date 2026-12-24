//! Admitted batch dispatch, activity tracking, and response budgeting.

use shamir_types::core::own_frame::on_heap;
use std::sync::Arc;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;

use shamir_db::query::batch::{BatchError, BatchOp, BatchRequest};
use shamir_query_types::admin::activity::{ListActivityReq, RequestExecId};
use shamir_query_types::admin::shape_stats::{ListShapeStatsReq, ResetShapeStatsReq};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationAdminOp;
use shamir_query_types::batch::BatchTreeVisitor;
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::CursorId;
use shamir_query_types::wire::DbResponse;
use shamir_sync::subscriptions::SubscriptionRegistry;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::boot::config::diagnostics::logical::export_online::ServiceError;
use crate::byte_budget::{RESPONSE_BUDGET_WAIT, RESULT_BUDGET_FLOOR};
use crate::tables_registry::TablesRegistry;

use super::activity::server_busy_response;
use super::admin::{check_destructive_hmacs, refused_admin_op};
use super::config::NodeMode;
use super::cursor_handlers::error_response;
use super::handler::{abandon_with_session, SlowBatch};
use super::handlers::backup_handlers;
use super::operator_state::table_unavailable_response;
use super::repo_audit;
use super::scope_fence;
use super::subscribe_handler::{
    self, activate_subscriptions, activation_request, SubscriptionActivation,
};
use super::subscribe_prevalidate as subpre;
use super::ShamirDbHandler;

/// Whether an op can write durable state, even one the protocol classifies as
/// a read: it runs on an owned task and takes maintenance admission.
pub(super) fn op_needs_maintenance_admission(op: &BatchOp) -> bool {
    // Status and plan can backfill the migration identity, persisting the
    // system interner and WAL. Keep this separate from read-only policy.
    op.is_write()
        || matches!(
            op,
            BatchOp::ApplicationSchema(
                SchemaMigrationAdminOp::ApplicationSchemaStatus(_)
                    | SchemaMigrationAdminOp::ApplicationSchemaPlan(_)
            )
        )
}

/// Stateless Execute treats a batch with a mutating leaf as a write, except
/// when every leaf is backup status/cancel. Cancel must remain callable while export
/// drains an active backup. Container operations are not leaves, and export
/// operations are dispatched before this check.
fn batch_needs_maintenance_admission(batch: &BatchRequest) -> bool {
    let mut needs_admission = false;
    let mut pure_backup_control = true;
    for visit in BatchTreeVisitor::new(&batch.queries) {
        let op = &visit.entry.op;
        if matches!(op, BatchOp::Batch(_) | BatchOp::ForEach(_)) {
            continue;
        }
        if op_needs_maintenance_admission(op) {
            needs_admission = true;
        }
        if !matches!(op, BatchOp::BackupStatus(_) | BatchOp::CancelBackup(_)) {
            pure_backup_control = false;
        }
    }
    needs_admission && !pure_backup_control
}

/// Per-request dispatch context for [`ShamirDbHandler::execute_with_rid`]
/// (WIRE-DICT-2.4c): groups the transport-scoped parameters that ride
/// unchanged through the request path.
pub(super) struct ExecuteCtx<'a> {
    session: &'a Session,
    conn: &'a ConnectionServices,
    client_rid: Option<u32>,
}

impl<'a> ExecuteCtx<'a> {
    pub(super) fn new(
        session: &'a Session,
        conn: &'a ConnectionServices,
        client_rid: Option<u32>,
    ) -> Self {
        Self {
            session,
            conn,
            client_rid,
        }
    }

    /// The OPTIONAL transport request id.
    pub(super) fn client_rid(&self) -> Option<u32> {
        self.client_rid
    }
}

impl ShamirDbHandler {
    /// Run the version and admin checks, then execute the batch. A batch that
    /// writes runs on a task shutdown waits for.
    ///
    /// R4b-1 — the batch is registered in the in-flight activity table
    /// (RAII) after every cheap fast-reject gate and BEFORE the RI-15
    /// byte-budget wait, so an operator can see a request stuck waiting
    /// for budget; `client_rid` is the OPTIONAL transport request id
    /// carried alongside the minted [`RequestExecId`].
    ///
    /// The three cancel operations (`CancelRequest`, `CancelTx`,
    /// `CancelCursorAdmin`) bypass admission entirely, so a cancel reaches
    /// saturated work (or a registry row) even when its session has no
    /// in-flight slot left.
    ///
    /// cancel-safe: a write goes on when this future is dropped (and is asked to
    /// cancel); any other batch is dropped with it.
    pub(super) async fn execute_with_rid(
        &self,
        ctx: &ExecuteCtx<'_>,
        query_version: u32,
        db_name: &str,
        mut batch: BatchRequest,
    ) -> DbResponse {
        let session = ctx.session;
        let conn = ctx.conn;
        let client_rid = ctx.client_rid;
        // Query-language version dispatch — fast reject before any DB work.
        if let Err(e) = crate::version::check_query_lang(query_version) {
            return crate::db_handler::db_error_response(
                "unsupported_query_version",
                e.to_string(),
            );
        }

        // R3-2b — online-export dispatch (replaces the fail-closed
        // refusal). Atomic wire preflight in `repo_admin/export_gate.rs`:
        // SCRAM + superuser first (a non-privileged caller learns nothing
        // about form or configuration), then the standalone form check,
        // then the envelope equality — all BEFORE any admission, budget
        // or maintenance interaction. `Err` is an atomic static refusal;
        // `Ok(Some(dispatch))` is a valid standalone export request, run
        // by the standalone worker below and never enrolled in the
        // maintenance gate or the response-byte budget (start/status/
        // cancel must stay callable while the gate is held — `start`
        // arbitrates the gate itself, inside the service).
        match super::export_gate::export_dispatch(session, &batch, db_name) {
            Err(refusal) => return *refusal,
            Ok(Some(dispatch)) => {
                return on_heap(|| {
                    self.dispatch_online_export(session, db_name, &batch, dispatch, conn)
                })
                .await
            }
            Ok(None) => {}
        }

        // R4b-1 — form validation for the `ListActivity` operation. A
        // listing is ONLY valid as a standalone, nontransactional
        // single-op batch; every other form is rejected here, in the same
        // single pre-execution visitor pass that resolves nested
        // visibility waits AND derives the batch's op-kind summary —
        // BEFORE admission, the budget wait and any writes, and without
        // scanning the tree a second time.
        enum PreFlightError {
            Db(shamir_db::DbError),
            ActivityForm(&'static str, &'static str),
        }
        let mut single_activity: Option<ListActivityReq> = None;
        let mut single_cancel: Option<RequestExecId> = None;
        let mut single_cancel_tx: Option<u64> = None;
        let mut single_cancel_cursor: Option<CursorId> = None;
        // R4b step 4 — the shape-statistics control ops ride the same
        // standalone, non-transactional form rules as the activity listing
        // and the cancels.
        let mut single_list_shapes: Option<ListShapeStatsReq> = None;
        let mut single_reset_shapes: Option<ResetShapeStatsReq> = None;
        // R4b-1 — classification rides the same walk: static
        // discriminant names only. Vocabulary: a homogeneous batch keeps
        // its exact `activity_name` (`read` / `write` / `admin:<op>`);
        // a heterogeneous batch is conservatively `write` (it may
        // mutate); there is no generic `batch` string and no query value
        // ever enters the summary.
        let mut seen_op: Option<&'static str> = None;
        let mut uniform_ops = true;
        let policy = (|| {
            let wait = self
                .transactions
                .resolve_commit_wait(batch.visibility_wait)
                .map_err(PreFlightError::Db)?;
            for visit in BatchTreeVisitor::new(&batch.queries) {
                // R4b-1 — classification rides the same walk: static
                // discriminant names only.
                let name = visit.entry.op.activity_name();
                match seen_op {
                    None => seen_op = Some(name),
                    Some(prev) if prev != name => uniform_ops = false,
                    _ => {}
                }
                let op = &visit.entry.op;
                let control_op = match op {
                    BatchOp::ListActivity(_) => Some("ListActivity"),
                    BatchOp::CancelRequest(_) => Some("CancelRequest"),
                    BatchOp::CancelTx(_) => Some("CancelTx"),
                    BatchOp::CancelCursorAdmin(_) => Some("CancelCursorAdmin"),
                    // R4b step 4: a shape listing or wipe is never
                    // transactional and never nested (it addresses
                    // node-local telemetry, not the batch's data view).
                    BatchOp::ListShapeStats(_) => Some("ListShapeStats"),
                    BatchOp::ResetShapeStats(_) => Some("ResetShapeStats"),
                    _ => None,
                };
                if let Some(name) = control_op {
                    let reason = if visit.body_depth().is_some() {
                        Some("cannot be nested inside a Batch/ForEach body")
                    } else if batch.transactional {
                        Some("is not allowed inside a transactional batch")
                    } else if batch.queries.len() != 1 {
                        Some("must be the ONLY operation of its batch")
                    } else if matches!(
                        op,
                        BatchOp::CancelRequest(_)
                            | BatchOp::CancelTx(_)
                            | BatchOp::CancelCursorAdmin(_)
                            // A reset mutates local registry state, so it
                            // carries the cancels' no-conditions rule; a
                            // listing follows `ListActivity` and may carry
                            // `when`/`after` like any other single op.
                            | BatchOp::ResetShapeStats(_)
                    ) && (visit.entry.when.is_some() || !visit.entry.after.is_empty())
                    {
                        Some("does not support execution conditions or dependencies")
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        return Err(PreFlightError::ActivityForm(name, reason));
                    }
                }
                // Visit container bodies separately.
                let nested = match op {
                    BatchOp::ListActivity(req) => {
                        single_activity = Some(req.clone());
                        None
                    }
                    BatchOp::CancelRequest(id) => {
                        single_cancel = Some(*id);
                        None
                    }
                    BatchOp::CancelTx(handle) => {
                        single_cancel_tx = Some(*handle);
                        None
                    }
                    BatchOp::CancelCursorAdmin(id) => {
                        single_cancel_cursor = Some(*id);
                        None
                    }
                    BatchOp::ListShapeStats(req) => {
                        single_list_shapes = Some(req.clone());
                        None
                    }
                    BatchOp::ResetShapeStats(req) => {
                        single_reset_shapes = Some(req.clone());
                        None
                    }
                    BatchOp::Batch(sub) => sub.batch.visibility_wait,
                    BatchOp::ForEach(fe) => fe.batch.visibility_wait,
                    _ => None,
                };
                if let Some(nested) = nested {
                    self.transactions
                        .resolve_wait(nested)
                        .map_err(PreFlightError::Db)?;
                    if batch.transactional
                        && matches!(
                            nested,
                            shamir_query_types::batch::VisibilityWait::Bounded { .. }
                        )
                    {
                        return Err(PreFlightError::Db(
                            shamir_db::DbError::VisibilityWaitInvalid {
                                reason:
                                    "bounded visibility is unsupported by nested Batch/ForEach bodies"
                                        .into(),
                            },
                        ));
                    }
                }
            }
            Ok(wait)
        })();
        match policy {
            Ok(wait) => batch.visibility_wait = Some(wait),
            Err(PreFlightError::Db(e)) => {
                return crate::db_handler::db_error_response(
                    "visibility_wait_invalid",
                    e.to_string(),
                );
            }
            Err(PreFlightError::ActivityForm(name, reason)) => {
                return crate::db_handler::db_error_response(
                    "invalid_request",
                    format!("{name} {reason}"),
                );
            }
        }

        // Admin / auth gate. Ops it lets through for a non-superuser still run
        // their own per-resource authorization further down the stack.
        if let Some(alias) = on_heap(|| refused_admin_op(&self.db, session, &batch)).await {
            return crate::db_handler::db_error_response(
                "permission_denied",
                format!("query '{}' requires superuser (admin/auth op)", alias),
            );
        }

        // Read-only replica gate. A `ReadOnly` node rejects any client write
        // — client writes must go to the leader. Read/introspection ops pass
        // through. `is_write()` is exhaustive, so any new `BatchOp` variant
        // is automatically classified and the author must decide read vs
        // write. This is a no-op when `node_mode == ReadWrite` (the default).
        // R1: include leader_addr for client redirect. R1c (§4.5): a
        // follower has no consistent journal+schema view, so EVERY
        // application-schema arm (status included) is refused first with
        // the stable `schema_migration_follower_read_only` code.
        if self.node_mode == NodeMode::ReadOnly {
            for visit in
                BatchTreeVisitor::new(&batch.queries).filter(|visit| visit.body_depth().is_none())
            {
                let (alias, entry) = (visit.op.0.to_string(), visit.entry);
                if matches!(entry.op, BatchOp::ApplicationSchema(_)) {
                    return crate::db_handler::db_error_response(
                        "schema_migration_follower_read_only",
                        format!(
                            "query '{}': application-schema operations are refused on a \
                             follower/read replica (no consistent journal+schema view)",
                            alias
                        ),
                    );
                }
                if entry.op.is_write() || subpre::delivers_writes(&entry.op) {
                    return backup_handlers::follower_write_refusal(&entry.op, &alias);
                }
            }
        }

        // HMAC policy gate. Every operation classified as gated by the
        // canonical HMAC policy must carry a tag covering its canonical
        // bytes, keyed by the per-session derived key. This is not an
        // authentication gate — TLS+SCRAM already proves the caller — it's
        // a "did you mean it" guard: the client could not produce the tag
        // by accident. BatchTreeVisitor checks static ForEach template bodies
        // before execution; signatures cover unresolved template operations,
        // not per-iteration values injected through bind_row.
        if let Err((alias, code, message)) = check_destructive_hmacs(session, db_name, &batch) {
            return crate::db_handler::db_error_response(
                code,
                format!("query '{}': {}", alias, message),
            );
        }

        let actor = super::handler::session_actor(session);
        let fenced = match on_heap(|| scope_fence::prepare(&self.db, db_name, &actor, &batch)).await
        {
            Ok(fenced) => fenced,
            Err(refusal) => return *refusal,
        };
        // Shared, not copied, with the task that runs a write.
        let batch = Arc::new(batch);
        let engine_batch = fenced.map_or_else(|| Arc::clone(&batch), Arc::new);

        let reserve_bytes = batch
            .limits
            .max_result_size
            .min(self.query_limits.max_result_size_bytes);
        let mut budget_guard = None;
        // What the running batch holds beyond its first reservation.
        let mut budget_growth = None;
        // Fixed error headroom is reserved together with the ordinary caller
        // reservation before DB execution. It is a hard serialized-byte bound,
        // not permission to grow a live guard after execution.
        const FIXED_ERROR_ALLOWANCE: usize = 512;
        let reservation_bytes = reserve_bytes
            .saturating_add(FIXED_ERROR_ALLOWANCE)
            .min(self.query_limits.max_result_size_bytes);
        let control_op =
            single_cancel.is_some() || single_cancel_tx.is_some() || single_cancel_cursor.is_some();
        // Keep the request slot through response encoding on tracked paths.
        let mut in_flight;
        let mut typed_canonical_refusal = false;
        // The held subscription activation (grants, reservations, gate), resolved against
        // the real ack serialization below (release_ok on acceptance, abort otherwise).
        let mut pending_activation: Option<SubscriptionActivation> = None;
        let final_response = if let Some(id) = single_cancel {
            // Cancel must reach saturated work even if its session has no slots
            // — true for all three cancel operations, which skip admission.
            on_heap(|| self.cancel_request(session, id)).await
        } else if let Some(handle) = single_cancel_tx {
            on_heap(|| self.cancel_tx(session, handle)).await
        } else if let Some(cursor_id) = single_cancel_cursor {
            on_heap(|| self.cancel_cursor_admin(session, cursor_id)).await
        } else {
            let op_kind = match (seen_op, uniform_ops) {
                (Some(name), true) => name,
                _ => "write",
            };
            let registration =
                self.try_track_activity_request(session, db_name, op_kind, client_rid);
            in_flight = match registration {
                Ok(guard) => guard,
                Err(()) => return server_busy_response(),
            };
            let exec_id = in_flight.id();
            let started = std::time::Instant::now();
            let cancel = std::sync::Arc::clone(in_flight.cancel_handle());

            // Listing is tracked but never parks behind the shared byte budget.
            // Other requests register first so operators can see and wake them.
            // R4b step 4: the shape listing and the shape reset follow the
            // same rule — both address node-local telemetry (a bounded
            // in-memory snapshot, or one atomic wipe) and neither may be
            // held behind a saturated data-path budget. Only the cancel
            // family is a `control_op` for the encoded-result cap, because
            // its refusal envelope must reach saturated work; a shape page
            // stays bounded by the caller's own `max_result_size` exactly
            // like `ListActivity`.
            let needs_budget = single_activity.is_none()
                && single_list_shapes.is_none()
                && single_reset_shapes.is_none()
                && self.byte_budget.cap().is_some();
            if needs_budget {
                // Reserve little and let the reply grow. A batch that reads
                // and writes keeps the full reservation: it must not fail
                // for the budget after its effects.
                let writes = batch.queries.values().any(|entry| entry.op.is_write());
                let full = !self.execution_policy().enforce_result_size
                    || (writes
                        && BatchTreeVisitor::new(&batch.queries)
                            .any(|visit| matches!(visit.entry.op, BatchOp::Read(_))));
                let upfront = if full {
                    reservation_bytes
                } else {
                    reservation_bytes.min(RESULT_BUDGET_FLOOR)
                };
                let reservation = self.byte_budget.acquire_cancellable(upfront, &cancel);
                budget_guard = match tokio::time::timeout(RESPONSE_BUDGET_WAIT, reservation).await {
                    Ok(guard) => guard,
                    Err(_) => return server_busy_response(),
                };
                if let Some(guard) = budget_guard.as_ref() {
                    if upfront < reservation_bytes {
                        budget_growth = self.byte_budget.growth(guard, reservation_bytes, !writes);
                    }
                }
                if let Some(growth) = budget_growth.clone() {
                    cancel.meter_results(move |produced| {
                        growth.cover(
                            usize::try_from(produced)
                                .unwrap_or(usize::MAX)
                                .saturating_add(FIXED_ERROR_ALLOWANCE),
                        )
                    });
                }
            }
            if needs_budget && budget_guard.is_none() {
                error_response(&BatchError::Cancelled)
            } else if let Some(req) = single_activity {
                let response =
                    on_heap(|| self.list_activity(session, db_name, &req, Some(exec_id))).await;
                if in_flight.finish() {
                    response
                } else {
                    error_response(&BatchError::Cancelled)
                }
            } else if let Some(req) = single_list_shapes {
                // Read-only, local: no node-mode gate (the registry is
                // in-memory per-repository telemetry, `is_write() == false`),
                // exactly like `ListActivity`.
                let response = on_heap(|| self.list_shape_stats(session, db_name, &req)).await;
                if in_flight.finish() {
                    response
                } else {
                    error_response(&BatchError::Cancelled)
                }
            } else if let Some(req) = single_reset_shapes {
                // One in-memory wipe, gated by the same completion shape as
                // the listing above: the reset claims the commit slot before
                // it touches the registry, so a cancellation that already
                // won is answered `cancelled` and nothing is wiped, while a
                // cancellation arriving after the claim loses to
                // `finish()`. No node-mode gate for the same reason as the
                // listing above.
                let response = on_heap(|| {
                    self.reset_shape_stats(session, db_name, &req, in_flight.cancel_handle())
                })
                .await;
                if in_flight.finish() {
                    response
                } else {
                    error_response(&BatchError::Cancelled)
                }
            } else {
                // Always await the DB; dropping it can interrupt a commit.
                let repo_observer = self
                    .audit
                    .as_ref()
                    .map(|audit| repo_audit::repo_audit_observer(audit.clone(), session));
                // A write runs on a task shutdown waits for: the connection's
                // request task is aborted on shutdown and on disconnect.
                let exec_result = if batch_needs_maintenance_admission(&batch) {
                    // Acquire before spawning, then move the admission, the
                    // byte-budget guard and the in-flight activity guard (with
                    // its per-session request slot) into the detachable worker:
                    // on disconnect the waiter's future drops, and the worker
                    // must keep the request tracked, cancellable and charged
                    // for its whole execution.
                    let Ok(admission) = on_heap(|| self.admit_write()).await else {
                        return server_busy_response();
                    };
                    abandon_with_session(&cancel, self.session_store.as_ref(), session);
                    let db = self.db.clone();
                    let worker_db_name = db_name.to_owned();
                    let worker_batch = Arc::clone(&engine_batch);
                    let worker_actor = actor.clone();
                    let worker_policy = self.execution_policy();
                    let worker_cancel = std::sync::Arc::clone(&cancel);
                    let worker_options = shamir_db::AdminExecOptions {
                        policy: worker_policy,
                        repo_admin_observer: repo_observer,
                        cancel: Some(worker_cancel),
                    };
                    let worker_in_flight = in_flight;
                    let worker_budget = budget_guard.take();
                    // Boot-replay registry (item 5): the lifecycle record
                    // must happen INSIDE the owned operation — the reply
                    // side can be dropped by a
                    // disconnect while the worker's DropTable already
                    // succeeded, which would leave the table in the
                    // registry and let a restart recreate it.
                    let worker_registry = self
                        .admin
                        .as_ref()
                        .and_then(|admin| admin.tables_registry.clone());
                    let worker = self.owned_mutation_tasks().spawn(
                        async move {
                            let (_admission, _in_flight, budget) =
                                (admission, worker_in_flight, worker_budget);
                            let result = on_heap(|| {
                                db.execute_with_admin_options(
                                    worker_actor,
                                    &worker_db_name,
                                    &worker_batch,
                                    worker_options,
                                )
                            })
                            .await;
                            if result.is_ok() {
                                persist_table_lifecycle(
                                    worker_registry.as_deref(),
                                    &worker_db_name,
                                    &worker_batch,
                                );
                            }
                            (result, _in_flight, budget)
                        }
                        .in_current_span(),
                    );
                    // Explicit disconnect cancellation: if this waiter (the
                    // connection's request future) is dropped mid-execution,
                    // the shared cancel handle fires through the guard below.
                    // The guard is DISARMED on every normal exit of the
                    // await (worker result, worker panic, spawn refusal):
                    // the engine does not necessarily leave the handle
                    // terminal — a batch rejected during authorization or
                    // planning returns while it is still `Running` — so an
                    // armed drop there would mask the real error with
                    // `cancelled`.
                    let disconnect_cancel =
                        crate::db_handler::DisconnectCancel::new(std::sync::Arc::clone(&cancel));
                    let exec_result = match worker {
                        Some(worker) => match worker.await {
                            Ok((result, returned, budget)) => {
                                in_flight = returned;
                                budget_guard = budget;
                                disconnect_cancel.disarm();
                                result
                            }
                            Err(error) => {
                                tracing::error!(
                                    panicked = error.is_panic(),
                                    request_exec_id = exec_id.0,
                                    "mutation worker failed",
                                );
                                disconnect_cancel.disarm();
                                return static_error(
                                    "internal_error",
                                    "cannot complete database request",
                                );
                            }
                        },
                        // Shutdown closed worker admission; refuse instead of
                        // starting work the flush cannot wait for. No worker
                        // exists, so the guard must not fire on the drop.
                        None => {
                            disconnect_cancel.disarm();
                            return server_busy_response();
                        }
                    };
                    drop(disconnect_cancel);
                    exec_result
                } else {
                    on_heap(|| {
                        self.db.execute_with_admin_options(
                            actor.clone(),
                            db_name,
                            &engine_batch,
                            shamir_db::AdminExecOptions {
                                policy: self.execution_policy(),
                                repo_admin_observer: repo_observer,
                                cancel: Some(cancel.clone()),
                            },
                        )
                    })
                    .await
                };
                if !in_flight.finish() {
                    error_response(&BatchError::Cancelled)
                } else {
                    match exec_result {
                        Ok(mut response) => {
                            // Slow-query logging: WARN line for batches whose total
                            // execution time exceeds the configured threshold. Useful
                            // for spotting unindexed queries in production. Threshold
                            // = 0 disables (e.g. in unit tests). R4b-1: the minted
                            // [`RequestExecId`] and the OPTIONAL client `rid` ride
                            // along (ids only — no token, no prefix, no new lines).
                            // The pinned test seam overrides the measured
                            // duration for the decision AND the field; the
                            // response itself is untouched.
                            self.warn_slow_batch(SlowBatch {
                                measured_us: response.execution_time_us,
                                db: db_name,
                                user: &session.username,
                                queries: batch.queries.len(),
                                request_exec_id: exec_id.0,
                                client_rid: in_flight.client_rid(),
                                outcome: "ok",
                            });
                            subpre::fill_subscribe_placeholders(&batch, &mut response);
                            // The bridges of this request die with the session:
                            // a revoked/kicked session stops its pushes.
                            let liveness = self.session_store.as_ref().map(|store| {
                                crate::subscriptions::bridge::BridgeLiveness::new(
                                    Arc::clone(store),
                                    ctx.session,
                                )
                            });
                            let activation = on_heap(|| {
                                activate_subscriptions(
                                    activation_request(
                                        conn,
                                        &self.db,
                                        db_name,
                                        &batch,
                                        actor.clone(),
                                        self.execution_policy(),
                                        liveness,
                                    ),
                                    &mut response,
                                )
                            })
                            .await;
                            if activation.failed() {
                                typed_canonical_refusal = true;
                                table_unavailable_response()
                            } else {
                                pending_activation = Some(activation);
                                DbResponse::Batch { response }
                            }
                        }
                        Err(e) => {
                            self.warn_slow_batch(SlowBatch {
                                measured_us: u64::try_from(started.elapsed().as_micros())
                                    .unwrap_or(u64::MAX),
                                db: db_name,
                                user: &session.username,
                                queries: batch.queries.len(),
                                request_exec_id: exec_id.0,
                                client_rid: in_flight.client_rid(),
                                outcome: e.code().unwrap_or("error"),
                            });
                            typed_canonical_refusal = is_typed_canonical_refusal(&e);
                            if typed_canonical_refusal {
                                table_unavailable_response()
                            } else if is_typed_server_busy_refusal(&e) {
                                typed_canonical_refusal = true;
                                server_busy_response()
                            } else if let BatchError::WalOutcomeUnknown { commit_version, .. } = &e
                            {
                                // Preserve the typed outcome so its stable code survives caller caps;
                                // bounded server-owned text fits fixed headroom and claims only the attempted version.
                                typed_canonical_refusal = true;
                                crate::db_handler::db_error_response("wal_requires_reopen".to_string(), format!(
                                        "WAL outcome indeterminate (commit_version {commit_version}); repository must be reopened"))
                            } else {
                                error_response(&e)
                            }
                        }
                    }
                }
            }
        };

        if let (Some(guard), Some(growth)) = (budget_guard.as_mut(), budget_growth.as_ref()) {
            guard.absorb(growth);
        }

        // Fixed cancellation error remains a fixed-limit exception, but its
        // bytes are covered by the pre-execution allowance above.
        //
        // OWNER DECISION PENDING (FK-PROD-FOLLOWUP): the 14-code `WireFault`
        // namespace has no `Cancelled` code, so `db_fault_label` can never
        // yield the legacy "cancelled" string — this guard is currently
        // dead and the abort path below is unreachable until the owner
        // picks a mapping (an existing code such as
        // `WireFaultCode::UnsupportedOperation`, or a new namespace entry).
        // The surrounding structure is kept so the mapping is a one-line
        // change when decided; do not fold this arm into another branch.
        if matches!(
            &final_response,
            DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == shamir_query_types::wire::error_code::CANCELLED
        ) {
            if let Some(activation) = pending_activation.as_mut() {
                activation.abort();
            }
            drop(budget_guard);
            return final_response;
        }

        // B6: the caller-cap exceptions are typed unknown-table and server_busy
        // refusals with server-owned fixed text. Their possible bytes were reserved
        // before execution as part of FIXED_ERROR_ALLOWANCE; never grow a live guard.
        // All other replies, including resync/as-of errors with contextual
        // fields, are caller-capped. The guard is stashed until writer completion.
        // Lane 4: the reply carries the typed grant unions when the opted-in cohort selected
        // the numeric triple; the gate is released only after the real ack serialization,
        // per-alias cap, envelope feasibility and stash acceptance — on cancel, failed encode
        // or oversize ALL of this request's reservations are removed and no Event/Closed is emitted.
        let size_cap = if typed_canonical_refusal {
            reserve_bytes
                .saturating_add(FIXED_ERROR_ALLOWANCE)
                .min(self.query_limits.max_result_size_bytes)
        } else {
            reserve_bytes
        };
        if let Some(refusal) = subscribe_handler::finalize_reply(
            &final_response,
            pending_activation.as_mut(),
            control_op,
            size_cap,
            budget_guard,
        ) {
            return refusal;
        }

        final_response
    }

    /// R3-2b — the standalone online-export worker. Reached only through
    /// [`super::export_gate::export_dispatch`] (a valid standalone,
    /// nontransactional, top-level single-op export batch from a SCRAM
    /// superuser); runs OUTSIDE the maintenance gate and the response-byte
    /// budget: status/cancel must stay callable while a freeze drains, and
    /// `start` arbitrates the gate itself inside the service (a busy gate
    /// is a typed receipt-time refusal, not a queue). The receipt travels
    /// as a typed result under the batch's own alias (the existing batch
    /// convention — see the export-gate module docs).
    async fn dispatch_online_export(
        &self,
        session: &Session,
        db_name: &str,
        batch: &BatchRequest,
        dispatch: super::export_gate::ExportDispatch<'_>,
        conn: &ConnectionServices,
    ) -> DbResponse {
        let Some(service) = self.online_export.as_ref() else {
            // Stable no-configured code — the same static refusal for
            // start, status and cancel (never a configuration detail).
            return super::export_gate::not_configured_refusal();
        };
        // The single entry's alias (the form validator guaranteed exactly
        // one top-level entry); the receipt result is keyed under its op slot.
        let slot = BatchTreeVisitor::new(&batch.queries)
            .next()
            .map(|visit| *visit.op);
        match dispatch {
            super::export_gate::ExportDispatch::Start(op) => {
                // The supervisor binds the job's cancellation to the
                // session's connection lifetime. A transport without the
                // production lifetime source refuses with a static code
                // (test seams construct the registry directly).
                let Some(connection_closed) = connection_closed_token(conn) else {
                    return static_error(
                        "online_export_unavailable",
                        "online export requires a connection-scoped lifetime, \
                         unavailable on this transport",
                    );
                };
                match service.start(session, op.clone(), connection_closed).await {
                    Ok(receipt) => receipt_response(
                        batch,
                        slot,
                        super::export_gate::typed_receipt(
                            shamir_query_types::read::TypedReplyDto::ExportStartReceipt(receipt),
                        ),
                    ),
                    Err(e) => service_error_response(e),
                }
            }
            super::export_gate::ExportDispatch::Status => {
                match service.status_for(session, db_name) {
                    Some(receipt) => receipt_response(
                        batch,
                        slot,
                        super::export_gate::typed_receipt(
                            shamir_query_types::read::TypedReplyDto::ExportStatusReceipt(receipt),
                        ),
                    ),
                    None => static_error(
                        "online_export_not_found",
                        "no online export job is visible for this session",
                    ),
                }
            }
            super::export_gate::ExportDispatch::Cancel => {
                match service.cancel_for(session, db_name) {
                    Some(receipt) => receipt_response(
                        batch,
                        slot,
                        super::export_gate::typed_receipt(
                            shamir_query_types::read::TypedReplyDto::ExportCancelReceipt(receipt),
                        ),
                    ),
                    None => static_error(
                        "online_export_not_found",
                        "no online export job is visible for this session",
                    ),
                }
            }
        }
    }
}

/// Record top-level table lifecycle operations in the optional boot-replay
/// registry. Preserve the existing best-effort semantics on registry errors.
pub(in crate::engine::db_handler) fn persist_table_lifecycle(
    registry: Option<&TablesRegistry>,
    db_name: &str,
    batch: &BatchRequest,
) {
    let Some(reg) = registry else { return };
    for entry in batch.queries.values() {
        let updated = match &entry.op {
            BatchOp::CreateTable(op) => reg.add(db_name, &op.repo, &op.create_table),
            BatchOp::DropTable(op) => reg.remove(db_name, &op.repo, &op.drop_table),
            BatchOp::DropRepo(op) => reg.remove_repo(db_name, &op.drop_repo),
            BatchOp::DropDb(op) => reg.remove_database(&op.drop_db),
            _ => continue,
        };
        if let Err(e) = updated {
            tracing::warn!(?e, "tables_registry update failed");
        }
    }
}

/// Only the engine's canonical typed refusal is eligible; do not infer it from
/// rendered Display text, which may contain caller-derived diagnostics.
fn is_typed_canonical_refusal(error: &BatchError) -> bool {
    matches!(error,
        BatchError::QueryError { alias, message, code: Some(code) }
            if alias.is_empty() && code == "unknown_table" && message == "table is unavailable")
}

/// Argon2 admission is identified by its stable typed code, never by its
/// rendered diagnostic; the client receives fixed server-owned refusal text.
fn is_typed_server_busy_refusal(error: &BatchError) -> bool {
    matches!(error,
        BatchError::QueryError { alias, code: Some(code), .. }
            if alias.is_empty() && code == "server_busy")
}

/// R3-2b — the session's connection-lifetime token, extracted from the
/// connection's extension surface (the subscription registry installed it
/// there at accept time). `None` on transports without the production
/// lifetime source: `StartExport` refuses with a static code (the
/// supervisor would otherwise have nothing to bind the job's cancellation
/// to); status/cancel never consult this.
fn connection_closed_token(conn: &ConnectionServices) -> Option<CancellationToken> {
    conn.extensions
        .as_ref()?
        .downcast_ref::<SubscriptionRegistry>()
        .map(|registry| registry.connection_closed())
}

/// A fixed error carrying no alias, database name, or peer text.
fn static_error(code: &str, message: &str) -> DbResponse {
    crate::db_handler::db_error_response(code.to_string(), message.to_string())
}

/// R3-2b — typed mapping of [`ServiceError`] onto stable wire codes.
/// Only the missing `online_export` option (the caller's early return)
/// maps onto `online_export_not_configured`; a runtime `Disabled`
/// refusal surfaces as `online_export_unavailable`. Every variant is a
/// fixed code/message pair with no path, secret or peer text.
fn service_error_response(e: ServiceError) -> DbResponse {
    let (code, message) = match e {
        ServiceError::Disabled => (
            "online_export_unavailable",
            "the online export job is disabled on this server",
        ),
        ServiceError::Shutdown => ("server_shutting_down", "the server is shutting down"),
        ServiceError::AlreadyRunning => (
            "online_export_already_running",
            "an online export job is already running on this server",
        ),
        ServiceError::Denied => ("export_scope_denied", "the export scope was denied"),
        ServiceError::InvalidScope => (
            "online_export_invalid_scope",
            "the requested export scope is invalid",
        ),
        ServiceError::Unsupported => (
            "online_export_unsupported",
            "the requested export scope is not supported",
        ),
        ServiceError::Unavailable => (
            "online_export_scope_unavailable",
            "the export scope is temporarily unavailable",
        ),
    };
    static_error(code, message)
}

/// Construct one export receipt batch record. The typed carrier chooses the
/// named projection or strict numeric envelope when the reply is encoded.
fn receipt_response(
    batch: &BatchRequest,
    slot: Option<shamir_query_types::read::OpSlot>,
    record: shamir_query_types::read::QueryRecord,
) -> DbResponse {
    let slot = slot.unwrap_or(shamir_query_types::read::OpSlot(0));
    let mut results = shamir_collections::TMap::default();
    results.insert(
        slot,
        QueryResult {
            records: vec![record],
            ..QueryResult::default()
        },
    );
    DbResponse::Batch {
        response: shamir_query_types::batch::BatchResponse {
            id: batch.id,
            results,
            execution_plan: vec![vec![slot]],
            edge_provenance: shamir_collections::TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::TMap::default(),
        },
    }
}
