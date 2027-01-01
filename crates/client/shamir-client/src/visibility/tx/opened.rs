use shamir_query_types::batch::IsolationLevel;

/// Reply to `tx_begin`: the handle of a transaction the server holds open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[must_use = "an open transaction must be committed or rolled back"]
pub struct TxOpened {
    /// Handle for `tx_execute`, `tx_commit` and `tx_rollback`; valid for this
    /// session only.
    pub tx_handle: u64,
    /// MVCC version the transaction reads at.
    pub snapshot_version: u64,
    /// Effective isolation level (`"snapshot"` | `"serializable"`).
    pub isolation: IsolationLevel,
    /// Effective server idle timeout in seconds; absent on old servers.
    pub idle_timeout_secs: Option<u64>,
    /// Effective server absolute lifetime in seconds; absent on old servers.
    pub lifetime_secs: Option<u64>,
}

impl TxOpened {
    /// Create a transaction-open reply returned by [`crate::Client::tx_begin`].
    pub const fn new(
        tx_handle: u64,
        snapshot_version: u64,
        isolation: IsolationLevel,
        idle_timeout_secs: Option<u64>,
        lifetime_secs: Option<u64>,
    ) -> Self {
        Self {
            tx_handle,
            snapshot_version,
            isolation,
            idle_timeout_secs,
            lifetime_secs,
        }
    }
}
