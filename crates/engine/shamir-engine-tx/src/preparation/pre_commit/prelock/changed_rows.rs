//! Which staged rows another commit changed since this transaction began.

use shamir_tx::TxContext;

use crate::table::TableManager;
use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

/// Rows whose current value is not the one the staged index entries were
/// planned from. Asked under the row or table lock of the row.
pub(in crate::tx) struct ChangedRows {
    snapshot: u64,
    /// No version was handed out since the snapshot: nothing can have changed.
    quiet: bool,
}

impl ChangedRows {
    pub(super) async fn since_snapshot(tx: &TxContext, repo: &RepoCore) -> Result<Self, TxError> {
        let gate = repo.tx_gate().await?;
        Ok(Self {
            snapshot: tx.snapshot_version,
            quiet: gate.version_allocation_high_water_mark() <= tx.snapshot_version,
        })
    }

    /// A row's version leaves memory only when it is older than every live
    /// snapshot, so an unknown version means an unchanged row.
    pub(in crate::tx) fn contains(&self, table: &TableManager, row: &[u8]) -> bool {
        !self.quiet
            && table
                .mvcc_store_ref()
                .is_none_or(|versions| versions.version_of(row) > self.snapshot)
    }

    /// Whether any staged row of the table changed.
    pub(in crate::tx) fn touch(&self, tx: &TxContext, table: &TableManager, token: u64) -> bool {
        !self.quiet
            && tx
                .write_set
                .get(&token)
                .is_some_and(|staging| staging.keys().any(|k| self.contains(table, k.as_slice())))
    }
}
