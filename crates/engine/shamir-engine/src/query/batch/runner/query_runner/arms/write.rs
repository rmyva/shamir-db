use shamir_types::access::{trace_access, Action};

use super::super::super::param_subst::resolve_insert_records;
use super::super::helpers::{row_error, write_error};
use super::super::nested::write_value_error_to_batch_error;
use super::super::runner::{DataArm, QueryRunner};
use crate::query::batch::param_subst::resolve_write_value;

use super::super::fk_isolation::{
    commit_unique_retry_cause, implicit_tx_isolation_for_fk_parent,
    insert_on_conflict_target_index_ids, require_footprint_if_fk_child, retry_on_tx_conflict,
    retry_on_unique_violation, FkParentOpKind,
};
use crate::query::batch::receipts::write_result_to_query_result_with_encoding;
use crate::query::batch::{BatchError, BatchOp};
// Test builds only: the row meter feeds the deterministic deadline trigger
// of the mid-collection timeout test. Production scans keep their behavior.
#[cfg(test)]
use crate::query::filter::read_budget::ReadByteMeter;
use crate::query::read::QueryResult;
impl<'a> QueryRunner<'a> {
    pub(in crate::query::batch::runner::query_runner) async fn run_insert_arm(
        &mut self,
        arm: DataArm<'_>,
    ) -> Result<QueryResult, BatchError> {
        let DataArm {
            alias,
            entry,
            table_ref,
            resource,
            table,
            interner,
            ctx,
            wait,
        } = arm;
        let BatchOp::Insert(op) = &entry.op else {
            unreachable!()
        };
        // #641/§8: resolve reserved markers AND EXT +1 insert-record
        // templates ($param/$query/$fn/$cond/$expr) against this scope's
        // FilterContext BEFORE the tx begins or anything is staged — the
        // table layer's INSERT preflight admits only literal rows.
        let subst_records;
        let op: &shamir_query_types::write::InsertOp =
            match resolve_insert_records(&op.records_idmsgpack, &ctx)
                .map_err(|e| write_value_error_to_batch_error(alias, e))?
            {
                Some(records) => {
                    subst_records = shamir_query_types::write::InsertOp {
                        insert_into: op.insert_into.clone(),
                        records_idmsgpack: records,
                        select: op.select.clone(),
                        on_conflict: op.on_conflict.clone(),
                    };
                    &subst_records
                }
                None => op,
            };
        // Observability trace only — see `trace_access`'s doc
        // comment. Real enforcement already ran in execute_as /
        // tx_execute_as before this runner was reached.
        trace_access(&self.actor, &resource, Action::Write).map_err(|e| {
            BatchError::QueryError {
                alias: alias.to_string(),
                message: e.to_string(),
                code: None,
            }
        })?;
        // FK1 §A: resolve the request scope slot (R) for this table's
        // repo BEFORE any table DML (explicit tx or implicit retry
        // closure). Unknown scope fails closed — no slot is ever
        // synthesized. Nested bodies share this `ExecScope`, so no
        // extra propagation is needed.
        let repo_scope = self.scope.repo_scope_slot(&table_ref.repo).ok_or_else(|| {
            BatchError::query_coded(
                alias,
                "unknown_repo_scope",
                "repo scope is not present in the request scope table".to_string(),
            )
        })?;
        let wr = match self.tx.as_deref_mut() {
            Some(tx) => {
                // F-28 Step 5 (S3-C): child-side hook — if this table
                // is an FK child, this tx's footprint must be
                // published regardless of isolation, so a concurrent
                // Serializable FK-parent-delete's phantom check has
                // something to conflict against.
                require_footprint_if_fk_child(self.resolver, table_ref, table.table_token(), tx)
                    .await;
                table
                    .execute_insert_tx(
                        op,
                        tx,
                        entry.return_result,
                        Some(self.resolver),
                        &self.actor,
                        repo_scope,
                    )
                    .await
                    .map_err(|e| {
                        if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                            return BatchError::Cancelled;
                        }
                        // #2196 review fix: preserve the stage error's
                        // `DbError::code()` (e.g. "validation") so it reaches
                        // the wire as its coded kind instead of an uncoded
                        // generic error.
                        write_error(alias, &e)
                    })?
            }
            // Non-tx INSERT publishes one implicit commit and retains its receipt.
            None => {
                let repo = self
                    .resolver
                    .resolve_repo(&table_ref.repo)
                    .await
                    .map_err(|e| BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("resolve_repo({}): {}", table_ref.repo, e),
                        code: None,
                    })?;
                let return_result = entry.return_result;
                // F-28 Step 1: straight-line begin/execute/commit —
                // no HRTB closure, so `self.resolver` can be borrowed
                // normally (this also fixes D2: the implicit path was
                // wrongly passing `None` instead of the resolver,
                // causing every FK-constrained autocommit insert to
                // be rejected regardless of whether the referenced
                // row existed).
                //
                // #2196 — implicit get-or-create race closure. The target
                // unique index ids of this op's `on_conflict select` clause
                // are derived ONCE from the resolved op (the target field
                // names are deterministic in the op). The whole attempt —
                // begin → stage → commit — then runs inside
                // `retry_on_unique_violation`, so a commit-time
                // `UniqueViolation` whose violated index id (parsed from
                // the key's namespace + index-id prefix by
                // `commit_unique_retry_cause`) equals one of those target
                // index ids (a concurrent writer committed the same
                // get-or-create key first) re-runs everything against the
                // fresh snapshot: the re-run finds the committed owner row
                // and returns it with zero further writes. At most 3 FULL
                // attempts; a violation on any OTHER unique index (exact
                // field-set matching in
                // `insert_on_conflict_target_index_ids` excludes
                // subset/superset/unrelated indexes — a foreign index id
                // maps to no retry cause), any other error, and any
                // stage-time validation error is never retried.
                // SINGLE-OP ONLY by construction (this
                // implicit arm is one insert op in its own batch tx —
                // see `retry_on_unique_violation`'s scope doc); the
                // explicit-tx branch above is NEVER retried (its commit
                // still surfaces `unique_violation` for the client to
                // handle).
                let target_index_ids = insert_on_conflict_target_index_ids(table, interner, op);
                let attempt = || async {
                    let (mut tx, _guard) = crate::query::batch::begin_implicit_batch_tx(
                        &repo,
                        self.actor.clone(),
                        alias,
                    )
                    .await
                    .map_err(|e| (e, None))?;
                    // F-28 Step 5 (S3-C): child-side hook, implicit path —
                    // see the identical comment on the explicit-tx arm
                    // above.
                    require_footprint_if_fk_child(
                        self.resolver,
                        table_ref,
                        table.table_token(),
                        &mut tx,
                    )
                    .await;
                    let wr = table
                        .execute_insert_tx(
                            op,
                            &mut tx,
                            return_result,
                            Some(self.resolver),
                            &self.actor,
                            repo_scope,
                        )
                        .await
                        .map_err(|e| {
                            // Stage-time failure (validation, resolver,
                            // FK, cancellation) — never a retry candidate:
                            // reported with no unique key attached.
                            let err = if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                                BatchError::Cancelled
                            } else {
                                write_error(alias, &e)
                            };
                            (err, None)
                        })?;
                    let out = crate::query::batch::receipts::commit_implicit_with_cancel_probed(
                        &repo,
                        tx,
                        alias,
                        wait.unwrap_or_else(|| repo.commit_visibility_wait()),
                        self.scope.cancel_handle().cloned(),
                    )
                    .await;
                    match out.result {
                        Ok(receipt) => {
                            Ok(crate::query::batch::receipts::attach(wr, interner, receipt)
                                .map_err(|e| (e, None))?)
                        }
                        Err(e) => Err((
                            e,
                            commit_unique_retry_cause(out.unique_key.as_deref(), &target_index_ids),
                        )),
                    }
                };
                // A conflict means that a parent row changed after its check.
                return retry_on_tx_conflict(
                    &repo,
                    table,
                    alias,
                    self.scope.cancel_handle().map(|cancel| &**cancel),
                    || retry_on_unique_violation(attempt),
                )
                .await;
            }
        };
        write_result_to_query_result_with_encoding(wr, interner)
    }

    pub(in crate::query::batch::runner::query_runner) async fn run_update_arm(
        &mut self,
        arm: DataArm<'_>,
    ) -> Result<QueryResult, BatchError> {
        let DataArm {
            alias,
            entry,
            table_ref,
            resource,
            table,
            interner,
            ctx,
            wait,
        } = arm;
        // The scan for the rows stops at the deadline and on cancellation.
        // (test builds only) the row meter counts the examined collection
        // rows and feeds the deterministic deadline trigger.
        #[cfg(test)]
        let meter = crate::query::batch::exec_scope::ScopeRowMeter::new(self.scope, None);
        #[cfg(test)]
        let ctx = ctx.with_row_byte_meter(meter.as_ref().map(|m| m as &dyn ReadByteMeter));
        let ctx = ctx.with_read_visibility_scope(self.scope);
        let BatchOp::Update(op) = &entry.op else {
            unreachable!()
        };
        // Observability trace only — see `trace_access`'s doc
        // comment. Real enforcement already ran in execute_as /
        // tx_execute_as before this runner was reached.
        trace_access(&self.actor, &resource, Action::Write).map_err(|e| {
            BatchError::QueryError {
                alias: alias.to_string(),
                message: e.to_string(),
                code: None,
            }
        })?;
        // Phase ②.2b — ON UPDATE referential-action enforcement.
        //
        // F-28 Step 2: the fan-out plan is now built AFTER a `tx` is
        // available (explicit tx, or the implicit tx begun below),
        // and its row-level probes read via `list_stream_tx(Some(tx),
        // ..)` — read-your-own-writes against this transaction's own
        // staged writes. The plan still carries pre-resolved child
        // `TableManager` handles + the old→new value pairs; an empty
        // plan (the common case — update does not touch a referenced
        // parent field) is a fast no-op.
        //
        // TOCTOU caveat: see fk_on_update.rs docs — the in-tx RYOW gap
        // (D1) is closed. F-28 Step 5 closes the cross-transaction
        // race for the IMPLICIT path (see below); see this file's
        // module docs for the residual scope.
        // #641: resolve reserved markers ($param/$query/$fn/$cond/
        // $expr) inside the `set` document. `resolve_write_value` has
        // a fast path (clone) when no marker nodes exist.
        let subst_set = resolve_write_value(&op.set, &ctx)
            .map_err(|e| write_value_error_to_batch_error(alias, e))?;
        let subst_op;
        let op: &shamir_query_types::write::UpdateOp = if subst_set == op.set {
            op
        } else {
            subst_op = shamir_query_types::write::UpdateOp {
                update: op.update.clone(),
                where_clause: op.where_clause.clone(),
                set: subst_set,
                select: op.select.clone(),
                expected_version: op.expected_version,
            };
            &subst_op
        };
        // FK1 §A: request scope slot (R) resolved before any table DML
        // (explicit tx or implicit retry closure); unknown scope fails
        // closed. See the identical comment in `run_insert_arm`.
        let repo_scope = self.scope.repo_scope_slot(&table_ref.repo).ok_or_else(|| {
            BatchError::query_coded(
                alias,
                "unknown_repo_scope",
                "repo scope is not present in the request scope table".to_string(),
            )
        })?;
        let wr = match self.tx.as_deref_mut() {
            Some(tx) => {
                // F-28 Step 5 (S3-C): child-side hook — if this table
                // is itself an FK child of some OTHER table, this
                // tx's footprint must be published regardless of its
                // own isolation, so a concurrent Serializable
                // FK-parent-delete/update elsewhere has something to
                // conflict against.
                require_footprint_if_fk_child(self.resolver, table_ref, table.table_token(), tx)
                    .await;
                // The rows are picked once, before the fan-out: in a self-referencing
                // table it stages rows of this very command.
                let rows = table
                    .select_rows_for_write(op.where_clause.as_ref(), &ctx, tx)
                    .await
                    .map_err(|e| row_error(alias, &e))?;
                let fk_update_plan = crate::query::batch::fk_on_update::plan_fk_on_update(
                    self.resolver,
                    table_ref,
                    &op.set,
                    &rows,
                    alias,
                    tx,
                )
                .await?;
                // Apply child fan-out (cascade/setnull) inside the
                // explicit tx, BEFORE the parent update. Child rows
                // reference parent *values* (not row identity), so
                // re-keying them first keeps the tx consistent.
                crate::query::batch::fk_on_update::apply_fk_update_plan(fk_update_plan, tx, alias)
                    .await?;
                table
                    .update_rows_tx(op, rows, tx, Some(self.resolver), &self.actor, repo_scope)
                    .await
                    .map_err(|e| {
                        if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                            return BatchError::Cancelled;
                        }
                        write_error(alias, &e)
                    })?
            }
            // F4b-2: "everything is a transaction" — a non-tx update
            // routes through the implicit single-op BATCH transaction
            // (same pattern as INSERT in F4b-1).
            //
            // F-28 Step 1: straight-line begin/execute/commit — no
            // HRTB closure, so `self.resolver`/`ctx` can be borrowed
            // normally (this also fixes D2: the implicit path was
            // wrongly passing `None` instead of the resolver).
            //
            // F-28 Step 5 (S3-C): PARENT-side hook — an implicit
            // update against a table flagged as an FK parent with a
            // non-NoAction on_update action opens Serializable
            // instead of Snapshot, for the SAME reason as the DELETE
            // arm below: `plan_fk_on_update` runs the identical
            // `list_stream_tx(Some(tx), ..)` child-table scans
            // (RESTRICT/CASCADE/SET NULL) that DELETE's
            // `fk_restrict`/`fk_actions` run, reading child tables to
            // decide fan-out before the parent update commits. A
            // concurrent tx inserting a new child row referencing the
            // OLD parent value between this plan and commit exposes
            // the identical race (RESTRICT could wrongly allow the
            // rename past a reference that now dangles; CASCADE/SET
            // NULL could miss re-keying/nulling the new row). Same
            // bounded retry as DELETE.
            None => {
                let repo = self
                    .resolver
                    .resolve_repo(&table_ref.repo)
                    .await
                    .map_err(|e| BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("resolve_repo({}): {}", table_ref.repo, e),
                        code: None,
                    })?;
                let isolation = implicit_tx_isolation_for_fk_parent(
                    self.resolver,
                    table_ref,
                    FkParentOpKind::Update,
                )
                .await;
                let attempt = || async {
                    let (mut tx, _guard) =
                        crate::query::batch::begin_implicit_batch_tx_with_isolation(
                            &repo,
                            self.actor.clone(),
                            alias,
                            isolation,
                        )
                        .await?;
                    // F-28 Step 5: child-side hook, implicit path.
                    require_footprint_if_fk_child(
                        self.resolver,
                        table_ref,
                        table.table_token(),
                        &mut tx,
                    )
                    .await;
                    // Picked once, as in the explicit arm.
                    let rows = table
                        .select_rows_for_write(op.where_clause.as_ref(), &ctx, &tx)
                        .await
                        .map_err(|e| row_error(alias, &e))?;
                    let fk_update_plan = crate::query::batch::fk_on_update::plan_fk_on_update(
                        self.resolver,
                        table_ref,
                        &op.set,
                        &rows,
                        alias,
                        &tx,
                    )
                    .await?;
                    // Apply child fan-out inside the implicit tx
                    // BEFORE the parent update. The plan carries
                    // pre-resolved child handles (no resolver needed
                    // here).
                    crate::query::batch::fk_on_update::apply_fk_update_plan(
                        fk_update_plan,
                        &mut tx,
                        alias,
                    )
                    .await?;
                    let wr = table
                        .update_rows_tx(
                            op,
                            rows,
                            &mut tx,
                            Some(self.resolver),
                            &self.actor,
                            repo_scope,
                        )
                        .await
                        .map_err(|e| {
                            if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                                return BatchError::Cancelled;
                            }
                            write_error(alias, &e)
                        })?;
                    let receipt = crate::query::batch::receipts::commit_implicit_with_cancel(
                        &repo,
                        tx,
                        alias,
                        wait.unwrap_or_else(|| repo.commit_visibility_wait()),
                        self.scope.cancel_handle().cloned(),
                    )
                    .await?;
                    crate::query::batch::receipts::attach(wr, interner, receipt)
                };
                return retry_on_tx_conflict(
                    &repo,
                    table,
                    alias,
                    self.scope.cancel_handle().map(|cancel| &**cancel),
                    attempt,
                )
                .await;
            }
        };
        write_result_to_query_result_with_encoding(wr, interner)
    }

    pub(in crate::query::batch::runner::query_runner) async fn run_delete_arm(
        &mut self,
        arm: DataArm<'_>,
    ) -> Result<QueryResult, BatchError> {
        let DataArm {
            alias,
            entry,
            table_ref,
            resource,
            table,
            interner,
            ctx,
            wait,
        } = arm;
        // The scan for the rows stops at the deadline and on cancellation.
        // (test builds only) the row meter counts the examined collection
        // rows and feeds the deterministic deadline trigger.
        #[cfg(test)]
        let meter = crate::query::batch::exec_scope::ScopeRowMeter::new(self.scope, None);
        #[cfg(test)]
        let ctx = ctx.with_row_byte_meter(meter.as_ref().map(|m| m as &dyn ReadByteMeter));
        let ctx = ctx.with_read_visibility_scope(self.scope);
        let BatchOp::Delete(op) = &entry.op else {
            unreachable!()
        };
        // Observability trace only — see `trace_access`'s doc
        // comment. Real enforcement already ran in execute_as /
        // tx_execute_as before this runner was reached.
        trace_access(&self.actor, &resource, Action::Delete).map_err(|e| {
            BatchError::QueryError {
                alias: alias.to_string(),
                message: e.to_string(),
                code: None,
            }
        })?;

        // Phase D.1 — ON DELETE RESTRICT gate.
        // Phase D.2 — ON DELETE CASCADE + SET NULL.
        //
        // Both are planned from the rows this command picked, inside its
        // transaction. See `fk_restrict` for two transactions at once.
        // FK1 §A: request scope slot (R) resolved before any
        // table DML (explicit tx or implicit retry closure);
        // unknown scope fails closed. See `run_insert_arm`.
        let repo_scope = self.scope.repo_scope_slot(&table_ref.repo).ok_or_else(|| {
            BatchError::query_coded(
                alias,
                "unknown_repo_scope",
                "repo scope is not present in the request scope table".to_string(),
            )
        })?;
        let wr = match self.tx.as_deref_mut() {
            Some(tx) => {
                // The rows are picked once, before the actions: in a self-referencing
                // table SET NULL stages rows of this very command.
                let rows = table
                    .select_rows_for_write(Some(&op.where_clause), &ctx, tx)
                    .await
                    .map_err(|e| row_error(alias, &e))?;
                crate::query::batch::fk_restrict::check_fk_restrict(
                    self.resolver,
                    table_ref,
                    &rows,
                    alias,
                    tx,
                )
                .await?;
                let cascade_plan = crate::query::batch::fk_actions::plan_cascade(
                    self.resolver,
                    table_ref,
                    &rows,
                    alias,
                    tx,
                )
                .await?;
                // Apply cascade/setnull inside the explicit tx BEFORE
                // the parent delete (child rows reference parent values,
                // not parent row existence at mutation time; ordering
                // is cleaner this way).
                crate::query::batch::fk_actions::apply_cascade_plan(cascade_plan, tx, alias)
                    .await?;
                table
                    .delete_rows_tx(op, rows, tx, Some(self.resolver), &self.actor, repo_scope)
                    .await
                    .map_err(|e| {
                        if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                            return BatchError::Cancelled;
                        }
                        write_error(alias, &e)
                    })?
            }
            // F4b-3: "everything is a transaction" — a non-tx delete
            // routes through the implicit single-op BATCH transaction
            // (same pattern as INSERT in F4b-1 and UPDATE in F4b-2).
            //
            // F-28 Step 1: straight-line begin/execute/commit — no
            // HRTB closure, so `self.resolver`/`ctx` can be borrowed
            // normally (this also fixes D2: the implicit path was
            // wrongly passing `None` instead of the resolver).
            //
            // F-28 Step 5 (S3-C): PARENT-side hook — an implicit
            // delete against a table flagged as an FK parent with a
            // non-NoAction on_delete action opens Serializable
            // instead of Snapshot, so the RESTRICT/CASCADE/SET NULL
            // child scans below record a real SSI predicate (closing
            // the cross-transaction race). Wrapped in a small bounded
            // retry (`retry_on_tx_conflict`) so an already-resolved
            // race doesn't surface as a client-visible error for what
            // looks like an ordinary single delete — see that
            // function's doc for the full rationale.
            None => {
                let repo = self
                    .resolver
                    .resolve_repo(&table_ref.repo)
                    .await
                    .map_err(|e| BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("resolve_repo({}): {}", table_ref.repo, e),
                        code: None,
                    })?;
                let isolation = implicit_tx_isolation_for_fk_parent(
                    self.resolver,
                    table_ref,
                    FkParentOpKind::Delete,
                )
                .await;
                let attempt = || async {
                    let (mut tx, _guard) =
                        crate::query::batch::begin_implicit_batch_tx_with_isolation(
                            &repo,
                            self.actor.clone(),
                            alias,
                            isolation,
                        )
                        .await?;
                    // Picked once, as in the explicit arm.
                    let rows = table
                        .select_rows_for_write(Some(&op.where_clause), &ctx, &tx)
                        .await
                        .map_err(|e| row_error(alias, &e))?;
                    crate::query::batch::fk_restrict::check_fk_restrict(
                        self.resolver,
                        table_ref,
                        &rows,
                        alias,
                        &tx,
                    )
                    .await?;
                    let cascade_plan = crate::query::batch::fk_actions::plan_cascade(
                        self.resolver,
                        table_ref,
                        &rows,
                        alias,
                        &tx,
                    )
                    .await?;
                    // Apply cascade/setnull inside the implicit tx
                    // BEFORE the parent delete. The plan carries
                    // pre-resolved child handles (no resolver needed
                    // here).
                    crate::query::batch::fk_actions::apply_cascade_plan(
                        cascade_plan,
                        &mut tx,
                        alias,
                    )
                    .await?;
                    let wr = table
                        .delete_rows_tx(
                            op,
                            rows,
                            &mut tx,
                            Some(self.resolver),
                            &self.actor,
                            repo_scope,
                        )
                        .await
                        .map_err(|e| {
                            if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                                return BatchError::Cancelled;
                            }
                            write_error(alias, &e)
                        })?;
                    let receipt = crate::query::batch::receipts::commit_implicit_with_cancel(
                        &repo,
                        tx,
                        alias,
                        wait.unwrap_or_else(|| repo.commit_visibility_wait()),
                        self.scope.cancel_handle().cloned(),
                    )
                    .await?;
                    crate::query::batch::receipts::attach(wr, interner, receipt)
                };
                return retry_on_tx_conflict(
                    &repo,
                    table,
                    alias,
                    self.scope.cancel_handle().map(|cancel| &**cancel),
                    attempt,
                )
                .await;
            }
        };
        write_result_to_query_result_with_encoding(wr, interner)
    }
}
