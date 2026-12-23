use shamir_query_types::batch::IsolationLevel;

/// Reply to `tx_begin`: the handle of a transaction the server holds open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "an open transaction must be committed or rolled back"]
pub struct TxOpened {
    /// Handle for `tx_execute`, `tx_commit` and `tx_rollback`; valid for this
    /// session only.
    pub tx_handle: u64,
    /// MVCC version the transaction reads at.
    pub snapshot_version: u64,
    /// Effective isolation level.
    pub isolation: IsolationLevel,
}
