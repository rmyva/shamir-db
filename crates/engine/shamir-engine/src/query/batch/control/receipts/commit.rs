use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::query::batch::BatchError;
use crate::tx::ack::commit_tx_with_kind;
use crate::tx::CommitError;
use crate::tx::RepoCore;
use shamir_query_types::batch::{TransactionInfo, VisibilityWait};
use shamir_tx::visibility_metrics::PendingKind;
use shamir_tx::CancelHandle;

/// #2196: result of a probed implicit-batch commit — the canonical
/// [`BatchError`] mapping of [`commit_implicit_with_cancel`] PLUS, when the
/// underlying commit failed with [`CommitError::UniqueViolation`], the exact
/// violating unique-index key bytes (byte-identical to what the commit
/// pipeline's Phase 2.6 prelock walk reported — see `TxError::UniqueViolation`
/// in `tx/preparation/pre_commit/prelock.rs`). The key is what lets the
/// insert-on-conflict / upsert arms decide whether the violation is the
/// RETRYABLE target-key race (get-or-create closure, task #2196) or a
/// different index's violation that must surface untouched.
pub(in crate::query::batch) struct ImplicitCommitOutcome {
    pub(in crate::query::batch) result: Result<TransactionInfo, BatchError>,
    pub(in crate::query::batch) unique_key: Option<bytes::Bytes>,
}

pub(crate) fn commit_implicit<'a>(
    repo: &'a RepoCore,
    tx: shamir_tx::TxContext,
    alias: &'a str,
    wait: VisibilityWait,
) -> Pin<Box<dyn Future<Output = Result<TransactionInfo, BatchError>> + Send + 'a>> {
    commit_implicit_with_cancel(repo, tx, alias, wait, None)
}

/// Preserve known publication, including durability warnings, as metadata.
/// The commit itself is never raced against an execution deadline.
///
/// Boxed on purpose: the commit pipeline future is large and this is awaited
/// from four write arms of the per-op runner, which recurses through nested
/// batches; inlining it would multiply the runner's stack footprint.
/// The unchanged, canonical one-shot commit used by every arm today: the
/// probed outcome below, with its unique-key detail discarded.
pub(crate) fn commit_implicit_with_cancel<'a>(
    repo: &'a RepoCore,
    tx: shamir_tx::TxContext,
    alias: &'a str,
    wait: VisibilityWait,
    cancel: Option<Arc<CancelHandle>>,
) -> Pin<Box<dyn Future<Output = Result<TransactionInfo, BatchError>> + Send + 'a>> {
    Box::pin(async move {
        commit_implicit_with_cancel_probed(repo, tx, alias, wait, cancel)
            .await
            .result
    })
}

/// #2196: like [`commit_implicit_with_cancel`], but also reports the exact
/// `UniqueViolation` key bytes (when that is the failure). Behavior (receipts,
/// error mapping, coding, cancellation) is otherwise byte-identical — the
/// probe only OBSERVES the failure kind, it never changes it.
pub(in crate::query::batch) fn commit_implicit_with_cancel_probed<'a>(
    repo: &'a RepoCore,
    tx: shamir_tx::TxContext,
    alias: &'a str,
    wait: VisibilityWait,
    cancel: Option<Arc<CancelHandle>>,
) -> Pin<Box<dyn Future<Output = ImplicitCommitOutcome> + Send + 'a>> {
    Box::pin(commit_implicit_inner(repo, tx, alias, wait, cancel))
}

/// Wire `code` for a failed implicit-batch commit, surfaced through
/// `BatchError::QueryError` and passed verbatim to `DbResponse::Error` by the
/// server's `error_code` mapper.
pub(crate) fn receipt_error_code(error: &CommitError) -> Option<&'static str> {
    match error {
        CommitError::RenameFrozen { .. } => Some("table_rename_in_progress"),
        CommitError::UniqueViolation { .. } => Some("unique_violation"),
        CommitError::CasConflict { .. } => Some("version_conflict"),
        CommitError::PhantomConflict { .. }
        | CommitError::SsiConflict { .. }
        | CommitError::Wounded { .. } => Some("tx_conflict"),
        CommitError::WalRequiresReopen => Some("wal_requires_reopen"),
        CommitError::RollbackOnly => Some("tx_rollback_only"),
        // Attempted commit, outcome unknown — the client must reopen and
        // reconcile, never blind-retry.
        CommitError::WalOutcomeUnknown { .. } => Some("wal_requires_reopen"),
        // S5c-X: commit admission refused while the retained sealed WAL exceeds
        // `durability.wal_retention_max_bytes` under mode `refuse_writes`.
        // RETRYABLE: the refusal clears by itself once the drainer truncates
        // the WAL back under the cap; a retried commit then succeeds.
        CommitError::WalRetentionExceeded => Some("wal_retention_exceeded"),
        // R2a 1c: admission gate refused (closed past the bounded reopen cap,
        // or ACTIVE overflow). RETRYABLE: acquisition precedes `tx_gate` /
        // prelock, so nothing was mutated; a retried commit succeeds once the
        // capture barrier reopens the gate.
        CommitError::CommitAdmissionRefused => Some("commit_admission_refused"),
        CommitError::Storage(error) => match error {
            shamir_storage::error::DbError::Validation(_)
            | shamir_storage::error::DbError::ValidatorRejected(_)
            | shamir_storage::error::DbError::ValidatorInvalid(_) => Some("validation"),
            shamir_storage::error::DbError::Storage(_) | shamir_storage::error::DbError::Io(_) => {
                Some("wal_durability")
            }
            shamir_storage::error::DbError::RepoRequiresReopen(_) => Some("wal_requires_reopen"),
            shamir_storage::error::DbError::NotFound(_) => Some("not_found"),
            shamir_storage::error::DbError::AtomicBatchUnsupported(_) => {
                Some("atomic_batch_unsupported")
            }
            other => other.code(),
        },
        CommitError::Expired { .. } | CommitError::Cancelled => None,
        CommitError::WalDurability { .. } => Some("wal_durability"),
    }
}

async fn commit_implicit_inner(
    repo: &RepoCore,
    tx: shamir_tx::TxContext,
    alias: &str,
    wait: VisibilityWait,
    cancel: Option<Arc<CancelHandle>>,
) -> ImplicitCommitOutcome {
    let tx_id = tx.tx_id.0;
    let snapshot = tx.snapshot_version;
    match commit_tx_with_kind(tx, repo, wait, PendingKind::ImplicitBatch, cancel).await {
        Ok(outcome) => ImplicitCommitOutcome {
            result: Ok(TransactionInfo::committed(
                outcome.tx_id,
                outcome.snapshot_version,
                outcome.commit_version,
                outcome.materialized(),
            )
            .with_visibility(outcome.visibility)),
            unique_key: None,
        },
        Err(error @ CommitError::WalDurability { .. }) => ImplicitCommitOutcome {
            result: Ok(
                crate::query::batch::query_runner::commit_error_transaction_info(
                    error, tx_id, snapshot,
                ),
            ),
            unique_key: None,
        },
        Err(CommitError::WalOutcomeUnknown { commit_version }) => ImplicitCommitOutcome {
            result: Err(BatchError::WalOutcomeUnknown {
                alias: alias.into(),
                commit_version,
            }),
            unique_key: None,
        },
        Err(CommitError::Cancelled) => ImplicitCommitOutcome {
            result: Err(BatchError::Cancelled),
            unique_key: None,
        },
        Err(error) => {
            let code = receipt_error_code(&error);
            // #2196: capture the exact key ONLY for the unique-violation
            // failure kind — every other CommitError variant carries no
            // retry-target key, and its mapping below is unchanged.
            let unique_key = match &error {
                CommitError::UniqueViolation { key } => Some(key.clone()),
                _ => None,
            };
            ImplicitCommitOutcome {
                result: Err(BatchError::QueryError {
                    alias: alias.into(),
                    message: error.to_string(),
                    code: code.map(str::to_owned),
                }),
                unique_key,
            }
        }
    }
}
