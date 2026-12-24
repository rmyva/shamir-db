use bytes::Bytes;
use shamir_query_types::write::SetOp;
use shamir_storage::error::DbError;
use shamir_tx::TxContext;
use shamir_types::access::{trace_access, Action};
use shamir_types::types::record_id::RecordId;

use super::super::fk_isolation::{
    commit_unique_retry_cause, implicit_tx_isolation_for_fk_parent, require_footprint_if_fk_child,
    retry_on_tx_conflict, retry_set_on_unique_violation, set_target_index_ids,
    stage_unique_retry_cause, FkParentOpKind, UniqueRetryCause,
};
use super::super::helpers::row_error;
use super::super::nested::write_value_error_to_batch_error;
use super::super::runner::{DataArm, QueryRunner};
use crate::query::batch::fk_on_update::{apply_fk_update_plan, plan_fk_on_update};
use crate::query::batch::param_subst::resolve_write_value;
use crate::query::batch::receipts::write_result_to_query_result_with_encoding;
use crate::query::batch::{BatchError, BatchOp, BatchResolver};
use crate::query::read::QueryResult;
use crate::query::TableRef;

impl<'a> QueryRunner<'a> {
    pub(in crate::query::batch::runner::query_runner) async fn run_set_arm(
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
        let BatchOp::Set(op) = &entry.op else {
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
        // #641: resolve reserved markers ($param/$query/$fn/$cond/
        // $expr) inside the upsert `key` and `value`.
        // `resolve_write_value` has a fast path (clone) when no
        // marker nodes exist.
        let subst_key = resolve_write_value(&op.key, &ctx)
            .map_err(|e| write_value_error_to_batch_error(alias, e))?;
        let subst_value = resolve_write_value(&op.value, &ctx)
            .map_err(|e| write_value_error_to_batch_error(alias, e))?;
        let subst_op;
        let op: &shamir_query_types::write::SetOp =
            if subst_key == op.key && subst_value == op.value {
                op
            } else {
                subst_op = shamir_query_types::write::SetOp {
                    set: op.set.clone(),
                    key: subst_key,
                    value: subst_value,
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
        let mut wr = match self.tx.as_deref_mut() {
            Some(tx) => {
                // F-28 Step 5 (S3-C): child-side hook — see the
                // identical comment on the Insert/Update arms above.
                require_footprint_if_fk_child(self.resolver, table_ref, table.table_token(), tx)
                    .await;
                let row = table
                    .find_row_for_set(op, tx)
                    .await
                    .map_err(|e| row_error(alias, &e))?;
                write_child_keys(self.resolver, table_ref, op, row.as_slice(), alias, tx).await?;
                table
                    .set_row_tx(op, row, tx, Some(self.resolver), &self.actor, repo_scope)
                    .await
                    .map_err(|e| row_error(alias, &e))?
            }
            // W3d-2: non-tx SET routes through the implicit single-op
            // batch transaction (same pattern as DELETE in F5a, INSERT
            // in F4b-1, UPDATE in F4b-2).
            //
            // F-28 Step 1: straight-line begin/execute/commit — no
            // HRTB closure, so `self.resolver` can be borrowed
            // normally (this also fixes D2: the implicit path was
            // wrongly passing `None` instead of the resolver).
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
                // #2196 — implicit get-or-create race closure for the
                // upsert. The target unique index ids are derived ONCE from
                // the resolved key document: EXACT field-set matching in
                // `set_target_index_ids` means only a unique index whose
                // path set is precisely the key doc's field set can enter
                // the retry set — unique constraints populated by the VALUE
                // document (or subset/superset indexes) are never retried
                // (see `set_target_index_ids`'s doc for the derivation
                // rules and why a mismatch degrades to no retry).
                // The whole attempt — begin → stage → commit — runs
                // inside `retry_set_on_unique_violation`: a commit-time
                // `UniqueViolation` whose violated index ID (parsed from
                // the key's namespace + index-id prefix by
                // `commit_unique_retry_cause`) equals one of the
                // pre-attempt target index ids (a concurrent upsert of the
                // same NEW key committed first, taking the insert branch
                // in both) re-runs everything against the fresh snapshot,
                // where the lookup finds the committed row and the op
                // merges into it. Unlike the INSERT wrapper, the SET retry
                // first awaits the repo's contiguous visible prefix through
                // the current allocation high-water mark, so the fresh
                // snapshot cannot miss a winner whose version was already
                // allocated (see `wait_for_retry_snapshot`). At most 3 FULL
                // attempts; a violation on any OTHER unique index (including
                // the value document populating a different unique index),
                // any other error, and any stage-time error is never
                // retried.
                // SINGLE-OP ONLY by construction (one upsert op in its
                // own implicit batch tx — see
                // `retry_on_unique_violation`'s scope doc); the
                // explicit-tx branch above is NEVER retried (its commit
                // still surfaces `unique_violation` for the client to
                // handle).
                // Both the target unique index ids are derived ONCE, BEFORE
                // the first attempt — so the DuplicateKey error path below
                // does only a straight parse (`unique_violation_index`) and
                // an in-memory set comparison, with no table/interner/index
                // lookup after the error. The same pre-attempt
                // `target_index_ids` also classifies the COMMIT-time
                // `UniqueViolation` key (`commit_unique_retry_cause`), so no
                // read/lookup runs after a commit error either.
                let target_index_ids = set_target_index_ids(table, interner, op);
                // As for an UPDATE: children may refer to the key it changes.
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
                        .await
                        .map_err(|e| (e, None))?;
                    #[cfg(test)]
                    super::super::fk_isolation::fire_set_after_begin_hook().await;
                    // F-28 Step 5 (S3-C): child-side hook, implicit path.
                    require_footprint_if_fk_child(
                        self.resolver,
                        table_ref,
                        table.table_token(),
                        &mut tx,
                    )
                    .await;
                    let refused = |e: DbError| {
                        // Stage-time errors are no retry candidates, with
                        // two exceptions: the row found is newer than the
                        // snapshot, or another upsert stored the same new
                        // key first (#2196 item B: told by the id of the
                        // violated unique index, never by names).
                        let cause = match &e {
                            DbError::ImplicitSetSnapshotRace => {
                                Some(UniqueRetryCause::StaleSnapshotTarget)
                            }
                            DbError::DuplicateKey(detail) => {
                                stage_unique_retry_cause(detail, &target_index_ids)
                            }
                            _ => None,
                        };
                        (row_error(alias, &e), cause)
                    };
                    let row = table.find_row_for_set(op, &tx).await.map_err(refused)?;
                    write_child_keys(self.resolver, table_ref, op, row.as_slice(), alias, &mut tx)
                        .await
                        .map_err(|e| (e, None))?;
                    let mut wr = table
                        .set_row_tx(
                            op,
                            row,
                            &mut tx,
                            Some(self.resolver),
                            &self.actor,
                            repo_scope,
                        )
                        .await
                        .map_err(refused)?;
                    self.scope
                        .limit_set_reply(op, interner, &mut wr)
                        .map_err(|e| (e, None))?;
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
                        Err(error) => Err((
                            error,
                            // #2196 item B2: COMMIT-time classification is
                            // by violated index ID ONLY — the key's
                            // namespace + index-id prefix (verified
                            // IndexRecordKey v2 wire layout) is parsed and
                            // matched against the pre-attempt
                            // `target_index_ids`; identity/value bytes are
                            // never compared. A FOREIGN id (or an
                            // unparseable key) maps to no cause — exactly
                            // one attempt, the original `unique_violation`
                            // code surfaces unchanged.
                            commit_unique_retry_cause(out.unique_key.as_deref(), &target_index_ids),
                        )),
                    }
                };
                // A conflict means that a parent or a child row changed meanwhile.
                return retry_on_tx_conflict(
                    &repo,
                    table,
                    alias,
                    self.scope.cancel_handle().map(|cancel| &**cancel),
                    || {
                        retry_set_on_unique_violation(
                            attempt,
                            &repo,
                            alias,
                            self.scope.cancel_handle().cloned(),
                        )
                    },
                )
                .await;
            }
        };
        self.scope.limit_set_reply(op, interner, &mut wr)?;
        write_result_to_query_result_with_encoding(wr, interner)
    }
}

/// `ON UPDATE` for the row an upsert is about to change.
async fn write_child_keys(
    resolver: &dyn BatchResolver,
    table_ref: &TableRef,
    op: &SetOp,
    row: &[(RecordId, Bytes)],
    alias: &str,
    tx: &mut TxContext,
) -> Result<(), BatchError> {
    let plan = plan_fk_on_update(resolver, table_ref, &op.value, row, alias, tx).await?;
    apply_fk_update_plan(plan, tx, alias).await
}
