use shamir_query_types::batch::{BatchRequest, BatchResponse, VisibilityState, VisibilityWait};
use shamir_query_types::wire::DbRequest;

use super::CommitResult;
use crate::receipts::Refusal;
use crate::{Client, ClientError};

impl Client {
    /// Observe settlement, not the commit decision of an unknown write.
    /// Reconcile only against the same repository incarnation; then open a new snapshot.
    pub async fn wait_for_visibility(
        &self,
        db: &str,
        repo: &str,
        version: u64,
        wait: VisibilityWait,
    ) -> Result<VisibilityState, ClientError> {
        crate::receipts::wait_for_visibility_via(
            |req| async move { self.roundtrip(&req).await },
            u32::from(self.server_query_version()),
            db,
            repo,
            version,
            wait,
        )
        .await
    }

    /// No replay or rollback on pending, durability warnings or unknown acknowledgements.
    /// cancel-safe: NO — cancellation after send leaves the commit acknowledgement unknown.
    pub async fn tx_commit(
        &self,
        db: &str,
        tx_handle: u64,
        visibility_wait: Option<VisibilityWait>,
    ) -> Result<CommitResult, ClientError> {
        let request = DbRequest::TxCommit {
            query_version: u32::from(self.server_query_version()),
            visibility_wait,
            db: db.into(),
            tx_handle,
        };
        super::commit_once(&request, self.roundtrip(&request)).await
    }

    /// Execute an explicit transactional batch without discarding its receipt or rows.
    ///
    /// An abort is [`ClientError::TransactionOutcome`]. If the batch also holds an
    /// administrative operation, which no rollback undoes, it is a
    /// [`ClientError::Db`] with an unknown outcome.
    pub async fn execute_transactional(
        &self,
        db: &str,
        mut batch: BatchRequest,
        visibility_wait: Option<VisibilityWait>,
    ) -> Result<(BatchResponse, CommitResult), ClientError> {
        batch.transactional = true;
        batch.visibility_wait = visibility_wait;
        let refusal = Refusal::of_batch(&batch);
        let response = self.execute(db, batch).await?;
        let transaction = response
            .transaction
            .clone()
            .ok_or_else(|| ClientError::Protocol("missing transactional receipt".into()))?;
        let receipt = CommitResult::from_transaction(transaction)
            .map_err(|error| refusal.apply_to_abort(error))?;
        Ok((response, receipt))
    }
}
