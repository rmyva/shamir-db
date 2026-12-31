use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::session::Session;
use shamir_db::query::batch::{rollback_only_error, BatchError};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationAdminOp;
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchTreeEntry, BatchTreeVisitor, VisibilityWait,
};
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{
    decode_db_request, peek_query_version, RequestDecodeError,
};
use shamir_query_types::wire::{DbRequest, DbResponse, NESTING_LIMIT_MARKER};
use shamir_types::access::{Action, ResourcePath};

use super::admin::{check_destructive_hmacs, is_coarse_admin_gate_exempt, refused_admin_op};
use super::config::NodeMode;
use super::cursor_handlers::error_response;
use super::export_gate;
use super::handler::{session_actor, ShamirDbHandler};
use super::handlers::backup_handlers;
use super::handlers::guards::auth_keys;
use super::subscribe_prevalidate::delivers_writes;
use crate::tx_registry::{InteractiveTx, TxRegistryError};

/// Why a request body was refused before dispatch: the refusal label and a
/// server-owned message.
pub(in crate::engine::db_handler) struct RefusedBody {
    pub(in crate::engine::db_handler) label: &'static str,
    pub(in crate::engine::db_handler) message: String,
}

impl RefusedBody {
    fn too_deep(limit: u64) -> Self {
        Self {
            label: "nesting_too_deep",
            message: format!("request nesting exceeds the {NESTING_LIMIT_MARKER}{limit}"),
        }
    }
}

/// Database request bodies are gated at `MAX_RAW_WIRE_DEPTH` before numeric
/// validation or decoding.
pub(in crate::engine::db_handler) fn decode_request_gated(
    req: &[u8],
) -> Result<DbRequest, RefusedBody> {
    if shamir_connect::common::msgpack_extent::depth_exceeds(
        req,
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_INPUT,
        MAX_RAW_WIRE_DEPTH,
    ) {
        return Err(RefusedBody::too_deep(MAX_RAW_WIRE_DEPTH as u64));
    }
    decode_db_request(req).map_err(|e| {
        if let Some(limit) = e.nesting_limit() {
            return RefusedBody::too_deep(limit);
        }
        if matches!(e, RequestDecodeError::TooManyValues) {
            return RefusedBody {
                label: "limits",
                message: e.to_string(),
            };
        }
        // A newer language may have a shape this build cannot decode: the
        // version is what to name then.
        match peek_query_version(req).map(crate::version::check_query_lang) {
            Some(Err(unsupported)) => RefusedBody {
                label: "unsupported_query_version",
                message: unsupported.to_string(),
            },
            _ => RefusedBody {
                label: "invalid_request",
                message: e.to_string(),
            },
        }
    })
}

/// What a batch may carry only alone, by the name its refusals use.
fn control_operation(op: &BatchOp) -> Option<&'static str> {
    match op {
        BatchOp::ListActivity(_) => Some("ListActivity"),
        BatchOp::CancelRequest(_) => Some("CancelRequest"),
        BatchOp::CancelTx(_) => Some("CancelTx"),
        BatchOp::CancelCursorAdmin(_) => Some("CancelCursorAdmin"),
        // R4b step 4: a shape listing or wipe is never transactional and never
        // nested (it addresses node-local telemetry, not the batch's data
        // view).
        BatchOp::ListShapeStats(_) => Some("ListShapeStats"),
        BatchOp::ResetShapeStats(_) => Some("ResetShapeStats"),
        // The log, the audit log and the metrics are about the node.
        BatchOp::ReadLog(_) => Some("ReadLog"),
        BatchOp::ReadAudit(_) => Some("ReadAudit"),
        BatchOp::ServerMetrics(_) => Some("ServerMetrics"),
        _ => None,
    }
}

fn refuse_coded<T>(code: &str, message: &str) -> Result<T, Box<DbResponse>> {
    Err(Box::new(crate::db_handler::db_error_response(
        code, message,
    )))
}

/// The refusal of a transaction handle this session cannot use.
pub(super) fn tx_handle_refusal(error: &TxRegistryError, tx_handle: u64) -> DbResponse {
    match error {
        TxRegistryError::TxNotFound => crate::db_handler::db_error_response(
            "tx_not_found",
            format!("no open transaction for handle {tx_handle}"),
        ),
        _ => crate::db_handler::db_error_response(
            "tx_forbidden",
            "transaction handle does not belong to this session",
        ),
    }
}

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
    /// Version, form, admin, node-mode and HMAC rules of a batch in an
    /// interactive transaction, all before it is admitted. Returns the kind of
    /// its operations for the activity view.
    pub(super) fn tx_batch_form(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        batch: &BatchRequest,
    ) -> Result<&'static str, Box<DbResponse>> {
        if let Err(e) = crate::version::check_query_lang(query_version) {
            return refuse_coded("unsupported_query_version", &e.to_string());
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
                BatchOp::StartExport(_) | BatchOp::ExportStatus(_) | BatchOp::CancelExport(_)
            )
        }) {
            if let Some(refusal) = export_gate::scram_superuser_refusal(session) {
                return Err(Box::new(refusal));
            }
            return refuse_coded(
                "online_export_invalid_form",
                "online export operations require a standalone, \
                          nontransactional, top-level single-operation batch",
            );
        }

        if let Some(refusal) = read_only_tx_write_gate(self.node_mode, batch) {
            return Err(Box::new(refusal));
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
            if let Some(op) = control_operation(&visit.entry.op) {
                return refuse_coded(
                    "invalid_request",
                    &format!("{op} is not allowed inside a transactional batch"),
                );
            }
            let name = visit.entry.op.activity_name();
            match seen_op {
                None => seen_op = Some(name),
                Some(prev) if prev != name => uniform_ops = false,
                _ => {}
            }
            match &visit.entry.op {
                BatchOp::Batch(sub) => {
                    nested_visibility_wait |= sub.batch.visibility_wait.is_some();
                }
                BatchOp::ForEach(fe) => {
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
            return refuse_coded("validation", "visibility_wait is commit-only; use TxCommit");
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
                    return refuse_coded(
                        "permission_denied",
                        &format!("query '{}' requires superuser (admin/auth op)", alias),
                    );
                }
            }
        }

        // Destructive-op HMAC gate (same "did you mean it" guard as `execute`).
        if let Err((alias, code, message)) = check_destructive_hmacs(session, db_name, batch) {
            return refuse_coded(code, &format!("query '{}': {}", alias, message));
        }
        Ok(tx_batch_op_kind)
    }

    /// The form rules of one operation of a stateless batch: a control
    /// operation stands alone, and a nested body waits for visibility only
    /// where that is possible.
    pub(super) fn operation_form(
        &self,
        batch: &BatchRequest,
        visit: &BatchTreeEntry<'_>,
    ) -> Result<(), Box<DbResponse>> {
        let op = &visit.entry.op;
        if let Some(name) = control_operation(op) {
            let reason = if visit.depth > 0 {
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
                    // A reset mutates local registry state, so it carries the
                    // cancels' no-conditions rule; a listing follows
                    // `ListActivity` and may carry `when`/`after` like any
                    // other single op.
                    | BatchOp::ResetShapeStats(_)
                    // These run beside the engine, which alone judges conditions.
                    | BatchOp::ReadLog(_)
                    | BatchOp::ReadAudit(_)
                    | BatchOp::ServerMetrics(_)
            ) && (visit.entry.when.is_some() || !visit.entry.after.is_empty())
            {
                Some("does not support execution conditions or dependencies")
            } else {
                None
            };
            if let Some(reason) = reason {
                return refuse_coded("invalid_request", &format!("{name} {reason}"));
            }
        }
        let nested = match op {
            BatchOp::Batch(sub) => sub.batch.visibility_wait,
            BatchOp::ForEach(each) => each.batch.visibility_wait,
            _ => None,
        };
        let Some(nested) = nested else {
            return Ok(());
        };
        if let Err(error) = self.transactions.resolve_wait(nested) {
            return refuse_coded("visibility_wait_invalid", &error.to_string());
        }
        if batch.transactional && matches!(nested, VisibilityWait::Bounded { .. }) {
            let error = shamir_db::DbError::VisibilityWaitInvalid {
                reason: "bounded visibility is unsupported by nested Batch/ForEach bodies".into(),
            };
            return refuse_coded("visibility_wait_invalid", &error.to_string());
        }
        Ok(())
    }

    /// Read-only replica gate. A `ReadOnly` node rejects any client write —
    /// client writes must go to the leader. Read/introspection ops pass
    /// through. `is_write()` is exhaustive, so any new `BatchOp` variant is
    /// automatically classified and the author must decide read vs write. This
    /// is a no-op when `node_mode == ReadWrite` (the default). R1: include
    /// leader_addr for client redirect. R1c (§4.5): a follower has no
    /// consistent journal+schema view, so EVERY application-schema arm (status
    /// included) is refused first with the stable
    /// `schema_migration_follower_read_only` code.
    pub(super) fn follower_refusal(&self, batch: &BatchRequest) -> Option<DbResponse> {
        if self.node_mode != NodeMode::ReadOnly {
            return None;
        }
        for visit in
            BatchTreeVisitor::new(&batch.queries).filter(|visit| visit.body_depth().is_none())
        {
            let (alias, entry) = (visit.op.0.to_string(), visit.entry);
            if matches!(entry.op, BatchOp::ApplicationSchema(_)) {
                return Some(crate::db_handler::db_error_response(
                    "schema_migration_follower_read_only",
                    format!(
                        "query '{}': application-schema operations are refused on a \
                         follower/read replica (no consistent journal+schema view)",
                        alias
                    ),
                ));
            }
            if entry.op.is_write() || delivers_writes(&entry.op) {
                return Some(backup_handlers::follower_write_refusal(&entry.op, &alias));
            }
        }
        None
    }

    /// The refusal a batch gets before any of its operations runs, as far as
    /// that does not depend on field ids. A listener that registers field names
    /// for its caller asks first, so that a refused request registers none.
    pub(in crate::engine) async fn refused_before_names(
        &self,
        session: &Session,
        request: &DbRequest,
    ) -> Option<DbResponse> {
        let (form, db, batch) = match request {
            DbRequest::Execute {
                query_version,
                db,
                batch,
            } => {
                let form = self.batch_form(session, *query_version, db, batch).await;
                (form.map(|()| None), db, batch)
            }
            DbRequest::TxExecute {
                query_version,
                db,
                tx_handle,
                batch,
            } => {
                let form = match self.tx_batch_form(session, *query_version, db, batch) {
                    Ok(_) => {
                        let tx = self.usable_tx(session, db, *tx_handle, batch).await;
                        tx.map(Some)
                    }
                    Err(refusal) => Err(refusal),
                };
                (form, db, batch)
            }
            _ => return None,
        };
        let tx = match form {
            Ok(tx) => tx,
            Err(refusal) => return Some(*refusal),
        };
        let rights = self
            .db
            .check_batch_rights(batch, session_actor(session), db)
            .await;
        if let Err(error) = rights {
            return Some(error_response(&error));
        }
        // While another batch runs in the transaction nobody can tell; this one is
        // then judged in its turn.
        let only_rolls_back = |tx: Arc<InteractiveTx>| {
            let parked = tx.ctx().try_lock();
            parked.is_ok_and(|parked| parked.as_ref().is_some_and(|tx| tx.is_rollback_only()))
        };
        tx.is_some_and(only_rolls_back)
            .then(|| error_response(&rollback_only_error()))
    }

    /// The refusal of a migration whose caller may not manage the database. The
    /// server gives it when the operation has its turn, after the ones before it. So
    /// ask only for a request that is refused in any case.
    pub(in crate::engine) async fn refused_migration(
        &self,
        session: &Session,
        request: &DbRequest,
    ) -> Option<DbResponse> {
        let (DbRequest::Execute { db, batch, .. } | DbRequest::TxExecute { db, batch, .. }) =
            request
        else {
            return None;
        };
        let migrates = BatchTreeVisitor::new(&batch.queries).any(|visit| {
            matches!(
                &visit.entry.op,
                BatchOp::ApplicationSchema(
                    SchemaMigrationAdminOp::ApplicationSchemaPlan(_)
                        | SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(_)
                )
            )
        });
        if !migrates {
            return None;
        }
        let database = ResourcePath::database(db.clone());
        let allowed = self
            .db
            .authorize_access(&session_actor(session), &database, Action::Manage)
            .await;
        let denied = allowed.err()?.to_string();
        let error = BatchError::query_coded("", "access_denied", denied);
        Some(error_response(&error))
    }

    /// The rules of `execute` in its order, each by the same function.
    async fn batch_form(
        &self,
        session: &Session,
        query_version: u32,
        db_name: &str,
        batch: &BatchRequest,
    ) -> Result<(), Box<DbResponse>> {
        if let Err(unsupported) = crate::version::check_query_lang(query_version) {
            return refuse_coded("unsupported_query_version", &unsupported.to_string());
        }
        export_gate::export_dispatch(session, batch, db_name)?;
        if let Err(error) = self.transactions.resolve_commit_wait(batch.visibility_wait) {
            return refuse_coded("visibility_wait_invalid", &error.to_string());
        }
        for visit in BatchTreeVisitor::new(&batch.queries) {
            self.operation_form(batch, &visit)?;
        }
        if let Some(slot) = refused_admin_op(&self.db, session, batch).await {
            let message = format!("query '{slot}' requires superuser (admin/auth op)");
            return refuse_coded("permission_denied", &message);
        }
        if let Some(refusal) = self.follower_refusal(batch) {
            return Err(Box::new(refusal));
        }
        if let Err((slot, code, message)) = check_destructive_hmacs(session, db_name, batch) {
            return refuse_coded(code, &format!("query '{slot}': {message}"));
        }
        Ok(())
    }

    /// The transaction this session has open with this handle in `db_name`, if it
    /// is one of the repository of the batch.
    async fn usable_tx(
        &self,
        session: &Session,
        db_name: &str,
        tx_handle: u64,
        batch: &BatchRequest,
    ) -> Result<Arc<InteractiveTx>, Box<DbResponse>> {
        let tx = self
            .tx_registry
            .get_owned(tx_handle, &session.session_id)
            .map_err(|error| Box::new(tx_handle_refusal(&error, tx_handle)))?;
        if tx.db() != db_name {
            let message = format!("handle pinned to db '{}', got '{db_name}'", tx.db());
            return refuse_coded("tx_wrong_db", &message);
        }
        let refused = self.tx_binding_refusal(db_name, tx_handle, &tx, batch);
        match refused.await {
            Some(refusal) => Err(Box::new(refusal)),
            None => Ok(tx),
        }
    }

    /// Whether the request administers login keys and the session is too old
    /// for that. The wire has no word for it, so a listener whose callers know
    /// nothing of sessions says it itself.
    pub(in crate::engine) fn needs_new_login(session: &Session, request: &DbRequest) -> bool {
        let administers = matches!(
            request,
            DbRequest::ListAuthKeys { .. }
                | DbRequest::BeginAuthKeyEnrollment { .. }
                | DbRequest::AddAuthKey { .. }
                | DbRequest::RevokeAuthKey { .. }
        );
        administers
            && UnixNanos::try_now().is_ok_and(|now| !auth_keys::is_fresh_login(session, now.0))
    }
}
