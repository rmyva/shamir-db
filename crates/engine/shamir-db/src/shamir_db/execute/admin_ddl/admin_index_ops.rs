//! Admin index lifecycle handlers: DropIndex, RenameIndex. Split from
//! `admin_table_index.rs` for the 1000-line layout limit.

use crate::access::{Action, ResourcePath};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::{DdlOpKind, DdlOpState, DdlOpStatus, QueryResult};
use crate::types::value::QueryValue;
use log::error;
use shamir_types::core::bounded_text::log_text;
use shamir_types::mpack;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, admin_result_with_op_id};
use super::scope_pin::NameHeld;

impl ShamirAdminExecutor {
    pub(super) async fn handle_drop_index(
        &self,
        op: &crate::query::admin::DropIndexOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth runs BEFORE the if_exists existence probe: an unauthorized
        // caller must not be able to learn whether an index/table/db they have
        // no rights to query exists, by toggling if_exists and observing the
        // distinguishable outcomes (silent {"existed": false} no-op vs
        // access_denied). This is a pre-auth existence oracle otherwise.
        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.table);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.table.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        // if_exists early-exit: missing db, table, or index → no-op.
        //
        // Existence is checked across ALL FOUR index mechanisms (base_index
        // regular, base_index unique, sorted, index2) — `DROP INDEX <name>` has
        // no `index_type` hint on the wire (see `DropIndexOp`), so the name
        // alone must be resolved. Before this, an index2 / sorted index of
        // the same name would be reported as "does not exist" and silently
        // no-op'd even though it does.
        if op.if_exists {
            let db_opt = self.shamir.get_db(&self.db_name);
            let table_opt = match &db_opt {
                Some(db) => db.get_table(&op.repo, &op.table).await.ok(),
                None => None,
            };
            held.require(self.live_repo(&op.repo), &op.table)?;
            let index_exists = match &table_opt {
                Some(table) => {
                    table.index_exists(&op.drop_index).await
                        || table.unique_index_exists(&op.drop_index).await
                        || table.sorted_index_exists(&op.drop_index).await
                        || table.index2_exists(&op.drop_index).await
                }
                None => false,
            };
            if !index_exists {
                return Ok(admin_result(mpack!({
                    "dropped_index": @(QueryValue::Str(op.drop_index.clone())),
                    "existed": false,
                })))?;
            }
        }

        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.table)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(self.live_repo(&op.repo), &op.table)?;

        // R0-C (#1010, #1025): refuse instead of silently resolving when
        // `op.drop_index` is a PRE-EXISTING cross-family collision. Index names
        // are now globally unique per table across all four families (regular
        // hash, unique hash, sorted, index2), so a name can exist in at most one
        // family. This guard detects and refuses legacy collisions (only
        // reachable on tables that acquired them before #1010's CREATE-time
        // preflight landed). Mirrors TableManager::rename_index's exact
        // classification pattern.
        let is_regular = table.index_exists(&op.drop_index).await;
        let is_unique = table.unique_index_exists(&op.drop_index).await;
        let is_sorted = table.sorted_index_exists(&op.drop_index).await;
        let is_index2 = table.index2_exists(&op.drop_index).await;
        let matching_families = [is_regular, is_unique, is_sorted, is_index2]
            .iter()
            .filter(|&&m| m)
            .count();
        if matching_families > 1 {
            return Err(err_code(
                "cross_family_collision",
                format!(
                    "index '{}' exists in {matching_families} different index families \
                     on table '{}' (a pre-existing cross-family name collision) — DROP \
                     INDEX cannot safely resolve which one to drop. Run \
                     TableManager::verify() to see the affected families, then drop the \
                     colliding sibling(s) individually.",
                    op.drop_index, op.table
                ),
            ));
        }

        // Defect 4 (#1069): Use client-supplied request_id as op_id if present,
        // otherwise mint a new one. This enables idempotent retry and correlation
        // even if the response is lost (crash or disconnect).
        let op_id = op.request_id.unwrap_or_default();

        // Defect 1 (#1069): Idempotent retry check — if a status record already
        // exists for this op_id (from a previous send of the same request),
        // short-circuit and return the existing status instead of re-executing.
        if let Ok(Some(existing_status)) = table.info_store_read_view().read_op_status(&op_id).await
        {
            // An existing status means this op_id was already processed.
            // Return a response with the existing op_id and let polling determine the outcome.
            return admin_result_with_op_id(
                mpack!({
                    "dropped_index": @(QueryValue::Str(op.drop_index.clone())),
                    "existed": @(QueryValue::Bool(matches!(existing_status.state,
                        DdlOpState::Succeeded { .. } |
                        DdlOpState::SucceededViaCrashRecovery { .. }))),
                }),
                op_id,
            );
        }

        // Determine the operation kind for status logging.
        // We need to know the family before the mutation for the InProgress write.
        let kind = if is_unique {
            DdlOpKind::DropUniqueHashIndex {
                index_name: op.drop_index.clone(),
            }
        } else if is_index2 {
            DdlOpKind::DropIndex2 {
                index_name: op.drop_index.clone(),
            }
        } else if is_regular {
            DdlOpKind::DropHashIndex {
                index_name: op.drop_index.clone(),
            }
        } else if is_sorted {
            DdlOpKind::DropSortedIndex {
                index_name: op.drop_index.clone(),
            }
        } else {
            // No index exists in any family — if_exists is false (otherwise
            // the early-exit guard above would have returned), so this is a
            // hard error, mirroring DROP TABLE's semantics.
            return Err(err_code(
                "index_not_found",
                format!(
                    "index '{}' not found on table '{}'",
                    op.drop_index, op.table
                ),
            ));
        };

        // As CREATE INDEX: a backup must not copy the index half removed.
        let _change = self
            .shamir
            .hold_off_backup("drop index")
            .map_err(|e| err_code("tx_conflict", e.to_string()))?;

        // Defect 1 (#1069): Write InProgress status BEFORE the first mutating step.
        // This is the crash-safe contract: if the process crashes after this write
        // and before the mutation completes, recovery will finish the op.
        let in_progress_status = DdlOpStatus {
            op_id,
            kind: kind.clone(),
            state: DdlOpState::InProgress,
        };
        let repo_instance = db
            .get_repo(&op.repo)
            .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
        let permit = repo_instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        if let Err(e) = table
            .write_ddl_op_status_admitted(&in_progress_status, &permit)
            .await
        {
            // If we can't write InProgress, we have no choice but to continue:
            // the mutation will happen, and we'll try to write Succeeded after.
            // Log the error loudly so operators know the crash-safety contract is weakened.
            error!(
                "DDL op #1069: failed to write InProgress status for DROP INDEX '{}': {}. \
                 Crash-safety contract weakened — if this process crashes before Succeeded \
                 is written, polling will not find the op.",
                log_text(&op.drop_index),
                log_text(&e)
            );
        }
        // Release repo admission BEFORE the DDL itself re-admits — the
        // repository write mutex is non-reentrant (tokio::sync::Mutex).
        drop(permit);

        // Dispatch to the ONE matching family's drop call — the server now
        // resolves the index family from the catalog, not from the client's
        // `op.unique` hint. This matches TableManager::rename_index's pattern.
        // Safe to short-circuit: the guard above already refused if MORE THAN
        // ONE family matched, so at most one of these can be true.
        let removed = if is_regular {
            table
                .drop_index(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else if is_unique {
            table
                .drop_unique_index(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else if is_sorted {
            table
                .drop_sorted_index(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else if is_index2 {
            table
                .drop_index2(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else {
            // Unreachable: the `kind` determination block above already
            // returned early when no family matched. If we reach here,
            // it's a programmer bug.
            unreachable!("drop_index dispatch reached else branch despite kind match");
        };

        // #1069 round 2: Terminal status is now written INSIDE IndexManager BEFORE
        // tombstone clear. No redundant write needed here — drop_index/drop_unique_index/
        // drop_index2 already wrote it durably before their own clear_from_dropping call.
        // #1067: the sorted family now follows the same pattern — its terminal
        // status is written inside SortedIndexManager::drop_index, BEFORE its
        // own tombstone clear, using the DropSortedIndex DdlOpKind classified
        // above (no more DropHashIndex fallback).

        admin_result_with_op_id(
            mpack!({
                "dropped_index": @(QueryValue::Str(op.drop_index.clone())),
                "existed": @(QueryValue::Bool(removed)),
            }),
            op_id,
        )
    }

    pub(super) async fn handle_rename_index(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::RenameIndex(op) = batch_op else {
            unreachable!("handle_rename_index called with non-RenameIndex op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth runs BEFORE the if_exists existence probe: an unauthorized
        // caller must not be able to learn whether an index/table/db they have
        // no rights to query exists, by toggling if_exists and observing the
        // distinguishable outcomes (silent {"existed": false} no-op vs
        // access_denied). This is a pre-auth existence oracle otherwise.
        // Write on the parent table (rename mutates the index's identity).
        // Mirrors the index create/drop auth path.
        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.table);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.table.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        // if_exists early-exit: missing db, table, or source index → no-op.
        //
        // Mirrors handle_drop_index's early-exit guard.
        // Existence is checked across ALL FOUR index mechanisms (base_index
        // regular, base_index unique, sorted, index2) because RenameIndexOp
        // carries no index_type hint — the source name alone must be
        // resolved before deciding to short-circuit.
        if op.if_exists {
            let db_opt = self.shamir.get_db(&self.db_name);
            let table_opt = match &db_opt {
                Some(db) => db.get_table(&op.repo, &op.table).await.ok(),
                None => None,
            };
            held.require(self.live_repo(&op.repo), &op.table)?;
            let index_exists = match &table_opt {
                Some(table) => {
                    table.index_exists(&op.rename_index).await
                        || table.unique_index_exists(&op.rename_index).await
                        || table.sorted_index_exists(&op.rename_index).await
                        || table.index2_exists(&op.rename_index).await
                }
                None => false,
            };
            if !index_exists {
                return Ok(admin_result(mpack!({
                    "renamed_index": @(QueryValue::Str(op.rename_index.clone())),
                    "existed": false,
                })))?;
            }
        }

        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.table)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(self.live_repo(&op.repo), &op.table)?;

        // Defect 4 (#1069): Use client-supplied request_id as op_id if present,
        // otherwise mint a new one. This enables idempotent retry and correlation
        // even if the response is lost (crash or disconnect).
        let op_id = op.request_id.unwrap_or_default();

        // Defect 1 (#1069): Idempotent retry check — if a status record already
        // exists for this op_id (from a previous send of the same request),
        // short-circuit and return the existing status instead of re-executing.
        if let Ok(Some(existing_status)) = table.info_store_read_view().read_op_status(&op_id).await
        {
            // An existing status means this op_id was already processed.
            // Return a response with the existing op_id and let polling determine the outcome.
            return admin_result_with_op_id(
                mpack!({
                    "renamed_index": @(QueryValue::Str(op.rename_index.clone())),
                    "to": @(QueryValue::Str(op.to.clone())),
                    "table": @(QueryValue::Str(op.table.clone())),
                    "repo": @(QueryValue::Str(op.repo.clone())),
                    "existed": @(QueryValue::Bool(matches!(existing_status.state,
                        DdlOpState::Succeeded { .. } |
                        DdlOpState::SucceededViaCrashRecovery { .. }))),
                }),
                op_id,
            );
        }

        // Determine the operation kind BEFORE the mutation.
        //
        // #1067: resolve ALL FOUR families the same way `handle_drop_index`
        // does a few dozen lines above (via the catalog, not just
        // `is_unique`) — before this fix, `is_regular`/`is_sorted`/
        // `is_index2` all silently collapsed into the `RenameHashIndex`
        // fallback, misreporting a sorted or index2 rename as a hash rename.
        // Mirrors `handle_drop_index`'s cross-family-collision guard
        // reasoning: at most one of these can be true for a name that isn't
        // a pre-existing legacy collision (R0-C, #1010/#1025).
        let is_regular = table.index_exists(&op.rename_index).await;
        let is_unique = table.unique_index_exists(&op.rename_index).await;
        let is_sorted = table.sorted_index_exists(&op.rename_index).await;
        let is_index2 = table.index2_exists(&op.rename_index).await;
        let matching_families = [is_regular, is_unique, is_sorted, is_index2]
            .iter()
            .filter(|&&m| m)
            .count();
        if matching_families > 1 {
            return Err(err_code(
                "cross_family_collision",
                format!(
                    "index '{}' exists in {matching_families} different index families \
                     on table '{}' (a pre-existing cross-family name collision) — RENAME \
                     INDEX cannot safely resolve which one to rename. Run \
                     TableManager::verify() to see the affected families, then rename or \
                     drop the colliding sibling(s) individually.",
                    op.rename_index, op.table
                ),
            ));
        }
        let kind = if is_unique {
            DdlOpKind::RenameUniqueHashIndex {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        } else if is_sorted {
            DdlOpKind::RenameSortedIndex {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        } else if is_index2 {
            DdlOpKind::RenameIndex2 {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        } else {
            // Falls back to RenameHashIndex only for the actual hash family
            // (is_regular) — or when NONE of the four families match, which
            // means `table.rename_index` below will itself error with "index
            // not found" (matching the pre-existing behavior: this dispatch
            // handler doesn't special-case that case, `rename_index` does).
            DdlOpKind::RenameHashIndex {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        };

        // A rename rewrites the index: refused while a backup runs, as CREATE.
        let _change = self
            .shamir
            .hold_off_backup("rename index")
            .map_err(|e| err_code("tx_conflict", e.to_string()))?;

        // Defect 1 (#1069): Write InProgress status BEFORE the first mutating step.
        // This is the crash-safe contract: if the process crashes after this write
        // and before the mutation completes, recovery will finish the op.
        let in_progress_status = DdlOpStatus {
            op_id,
            kind: kind.clone(),
            state: DdlOpState::InProgress,
        };
        let repo_instance = db
            .get_repo(&op.repo)
            .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
        let permit = repo_instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        if let Err(e) = table
            .write_ddl_op_status_admitted(&in_progress_status, &permit)
            .await
        {
            // If we can't write InProgress, we have no choice but to continue:
            // the mutation will happen, and we'll try to write Succeeded after.
            // Log the error loudly so operators know the crash-safety contract is weakened.
            error!(
                "DDL op #1069: failed to write InProgress status for RENAME INDEX '{} → '{}': {}. \
                 Crash-safety contract weakened — if this process crashes before Succeeded \
                 is written, polling will not find the op.",
                log_text(&op.rename_index),
                log_text(&op.to),
                log_text(&e)
            );
        }
        // Release repo admission BEFORE the DDL itself re-admits — the
        // repository write mutex is non-reentrant (tokio::sync::Mutex).
        drop(permit);

        table
            .rename_index(&op.rename_index, &op.to, Some(op_id))
            .await
            .map_err(|e| err_code("rename_index_failed", e.to_string()))?;

        // #1069 round 2: Terminal status is now written INSIDE TableManager::rename_index
        // BEFORE tombstone clear (clear_from_renaming). No redundant write needed here.

        admin_result_with_op_id(
            mpack!({
                "renamed_index": @(QueryValue::Str(op.rename_index.clone())),
                "to": @(QueryValue::Str(op.to.clone())),
                "table": @(QueryValue::Str(op.table.clone())),
                "repo": @(QueryValue::Str(op.repo.clone())),
                "existed": @(QueryValue::Bool(true)),
            }),
            op_id,
        )
    }
}
