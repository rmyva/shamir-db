use shamir_query_types::batch::{BatchRequest, BatchResponse, IsolationLevel, VisibilityWait};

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

    /// Effective server idle timeout in seconds, if advertised.
    pub fn idle_timeout_secs(&self) -> Option<u64> {
        self.opened.idle_timeout_secs
    }

    /// Effective server absolute lifetime in seconds, if advertised.
    pub fn lifetime_secs(&self) -> Option<u64> {
        self.opened.lifetime_secs
    }

    /// Run a batch inside the transaction; see [`Client::tx_execute`].
    pub async fn execute(&self, batch: BatchRequest) -> Result<BatchResponse, ClientError> {
        self.client
            .tx_execute(&self.db, self.opened.tx_handle, batch)
            .await
    }

    /// Commit. `Ok` is committed; [`ClientError::TransactionOutcome`] carries
    /// an abort with its reason or an indeterminate result. A refusal that is
    /// known to precede this transaction's only commit attempt leaves its
    /// write set unapplied and the handle is rolled back on drop.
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
        // A refusal can leave the transaction open on the server, unless its
        // commit was reached and only the end of it is not known.
        match &mut result {
            Err(ClientError::Db { code, outcome, .. }) => {
                if matches!(
                    code.as_str(),
                    "tx_not_found" | "access_denied" | "tx_wrong_db"
                ) {
                    *outcome = LostOutcome::NothingApplied;
                }
                self.finished = *outcome == LostOutcome::Unknown;
            }
            Err(ClientError::NotSent(_)) => self.finished = false,
            _ => {}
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
