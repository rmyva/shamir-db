use shamir_query_types::batch::IsolationLevel;
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::{Transaction, TxOpened};
use crate::{Client, ClientError};

impl Client {
    /// Open an interactive transaction over one `repo` of `db`; `None`
    /// isolation is the server's default (snapshot). A session holds at most
    /// one open transaction. Prefer [`Client::transaction`], which cannot
    /// forget the handle.
    ///
    /// cancel-safe: NO — a cancelled or timed-out call may leave a transaction
    /// open with no handle, until the server's lifetime limit.
    pub async fn tx_begin(
        &self,
        db: &str,
        repo: &str,
        isolation: Option<IsolationLevel>,
    ) -> Result<TxOpened, ClientError> {
        let request = DbRequest::TxBegin {
            query_version: u32::from(self.server_query_version()),
            db: db.into(),
            repo: repo.into(),
            isolation,
        };
        match self.roundtrip(&request).await? {
            DbResponse::TxOpened {
                tx_handle,
                snapshot_version,
                isolation,
                idle_timeout_secs,
                lifetime_secs,
                ..
            } => Ok(TxOpened::new(
                tx_handle,
                snapshot_version,
                parse_isolation(&isolation)?,
                idle_timeout_secs,
                lifetime_secs,
            )),
            other => Err(ClientError::Protocol(format!(
                "expected TxOpened, got {other:?}"
            ))),
        }
    }

    /// Discard an open transaction and everything it staged.
    pub async fn tx_rollback(&self, db: &str, tx_handle: u64) -> Result<(), ClientError> {
        let request = DbRequest::TxRollback {
            db: db.into(),
            tx_handle,
        };
        match self.roundtrip(&request).await? {
            DbResponse::TxRolledBack { .. } => Ok(()),
            other => Err(ClientError::Protocol(format!(
                "expected TxRolledBack, got {other:?}"
            ))),
        }
    }

    /// [`Client::tx_begin`] as a scope that rolls back when dropped without
    /// commit or rollback; see [`Transaction`].
    pub async fn transaction(
        &self,
        db: &str,
        repo: &str,
        isolation: Option<IsolationLevel>,
    ) -> Result<Transaction<'_>, ClientError> {
        let opened = self.tx_begin(db, repo, isolation).await?;
        Ok(Transaction::new(self, db, opened))
    }
}

fn parse_isolation(name: &str) -> Result<IsolationLevel, ClientError> {
    [
        IsolationLevel::Snapshot,
        IsolationLevel::Serializable,
        IsolationLevel::Pessimistic,
    ]
    .into_iter()
    .find(|level| level.as_str() == name)
    .ok_or_else(|| ClientError::Protocol(format!("unknown isolation level {name:?}")))
}
