//! How many bytes of rows one write may hold.

use shamir_storage::error::{DbError, DbResult};
use shamir_tx::TxContext;

/// Counts the rows a write collects, on top of the rows already staged, against
/// [`TxContext::staged_limit`]. Charged before anything is staged.
pub struct RowBudget {
    used: usize,
    limit: usize,
}

impl RowBudget {
    pub fn of(tx: &TxContext) -> Self {
        Self {
            used: tx.staged_row_bytes(),
            limit: tx.staged_limit(),
        }
    }

    /// Refuses with `tx_too_large` once the total passes the limit.
    pub fn charge(&mut self, bytes: usize) -> DbResult<()> {
        self.used = self.used.saturating_add(bytes);
        if self.used > self.limit {
            return Err(DbError::TransactionTooLarge {
                bytes: self.used,
                limit: self.limit,
            });
        }
        Ok(())
    }
}
