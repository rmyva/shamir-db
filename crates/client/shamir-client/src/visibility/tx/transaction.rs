use shamir_query_types::batch::{BatchRequest, BatchResponse, IsolationLevel, VisibilityWait};
use shamir_query_types::wire::WireFaultCode;

use super::TxOpened;
use crate::{Client, ClientError, CommitResult, LostOutcome};

/// An open interactive transaction. End it with [`Transaction::commit`] or
/// [`Transaction::rollback`].
///
/// Dropped without either (an early `?`, a panic, a cancelled future) it is
/// rolled back on a best-effort basis: `drop` cannot await, so the client
/// sends the rollback before its next request, or in [`Client::close`]. Until
/// then the server keeps the transaction and its locks, bounded by its
/// lifetime limit; so it does if the connection is lost.
#[must_use = "a dropped transaction is rolled back"]
pub struct Transaction<'c> {
    client: &'c Client,
    db: String,
    opened: TxOpened,
    finished: bool,
}

impl<'c> Transaction<'c> {
    pub(crate) fn new(client: &'c Client, db: &str, opened: TxOpened) -> Self {
        Self {
            client,
            db: db.into(),
            opened,
            finished: false,
        }
    }

    /// The server's handle of this transaction.
    pub fn handle(&self) -> u64 {
        self.opened.tx_handle
    }

    /// MVCC version the transaction reads at.
    pub fn snapshot_version(&self) -> u64 {
        self.opened.snapshot_version
    }

    /// Effective isolation level.
    pub fn isolation(&self) -> IsolationLevel {
        self.opened.isolation
    }

    /// Run a batch inside the transaction; see [`Client::tx_execute`].
    pub async fn execute(&self, batch: BatchRequest) -> Result<BatchResponse, ClientError> {
        self.client
            .tx_execute(&self.db, self.opened.tx_handle, batch)
            .await
    }

    /// Commit. `Ok` is committed; [`ClientError::TransactionOutcome`] carries
    /// an abort with its reason or an indeterminate result;
    /// [`ClientError::is_outcome_unknown`] tells whether the writes may have
    /// landed. Never retried. A rollback follows only a refusal that was given
    /// before the commit itself was reached.
    ///
    /// cancel-safe: NO — see [`Client::tx_commit`].
    pub async fn commit(
        mut self,
        visibility_wait: Option<VisibilityWait>,
    ) -> Result<CommitResult, ClientError> {
        // Set before the send: a rollback must never race a commit in flight.
        self.finished = true;
        let mut result = self
            .client
            .tx_commit(&self.db, self.opened.tx_handle, visibility_wait)
            .await;
        // A transaction-scoped attempt knows its handle; these checks mean
        // this commit did not apply the staged write set. Preserve the handle
        // for the same best-effort rollback path as the rollback-only refusal.
        let precommit_refusal = matches!(
            &result,
            Err(ClientError::Db { code, .. })
                if matches!(
                    WireFaultCode::from_label(code),
                    Some(WireFaultCode::TxNotFound | WireFaultCode::AccessDenied | WireFaultCode::TxWrongDb)
                )
        );
        if precommit_refusal {
            self.finished = false;
            if let Err(ClientError::Db { outcome, .. }) = &mut result {
                *outcome = LostOutcome::NothingApplied;
            }
        } else {
            match &result {
                Err(ClientError::Db { outcome, .. }) => {
                    self.finished = *outcome == LostOutcome::Unknown;
                }
                Err(ClientError::NotSent(_)) => self.finished = false,
                _ => {}
            }
        }
        result
    }

    /// Discard the transaction and everything it staged.
    pub async fn rollback(mut self) -> Result<(), ClientError> {
        let result = self
            .client
            .tx_rollback(&self.db, self.opened.tx_handle)
            .await;
        self.finished = result.is_ok();
        result
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.client
                .abandoned
                .push(self.opened.tx_handle, std::mem::take(&mut self.db));
        }
    }
}
