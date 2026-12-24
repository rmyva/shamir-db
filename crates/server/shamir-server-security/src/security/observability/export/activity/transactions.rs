//! Transaction and history-cleanup counters of each open repository.

use shamir_tx::TxMetricsSnapshot;

pub(crate) fn register_transactions_metrics() {
    for (name, help) in GAUGES {
        metrics::describe_gauge!(name, metrics::Unit::Count, help);
    }
    for (name, help) in COUNTERS {
        metrics::describe_counter!(name, metrics::Unit::Count, help);
    }
}

const GAUGES: [(&str, &str); 7] = [
    ("shamir_tx_started_total", "Transactions started"),
    ("shamir_tx_committed_total", "Transactions committed"),
    ("shamir_tx_aborted_ssi_total", "SSI conflict aborts"),
    ("shamir_tx_aborted_expired_total", "Expired tx aborts"),
    ("shamir_tx_aborted_storage_total", "Storage error aborts"),
    ("shamir_gc_runs_total", "GC runs"),
    ("shamir_gc_entries_deleted_total", "GC entries deleted"),
];

const COUNTERS: [(&str, &str); 4] = [
    (
        "shamir_tx_aborted_unique_total",
        "Transactions aborted by unique constraint conflicts",
    ),
    (
        "shamir_tx_aborted_phantom_total",
        "Transactions aborted by phantom conflicts",
    ),
    (
        "shamir_tx_materialization_deferred_total",
        "Committed transactions with deferred materialization",
    ),
    (
        "shamir_tx_post_wal_orphans_total",
        "Post-WAL orphaned transaction operations",
    ),
];

pub(crate) fn record_transactions_metrics(db: &str, repo: &str, snapshot: &TxMetricsSnapshot) {
    let values = [
        snapshot.txs_started,
        snapshot.txs_committed,
        snapshot.txs_aborted_ssi,
        snapshot.txs_aborted_expired,
        snapshot.txs_aborted_storage,
        snapshot.gc_runs,
        snapshot.gc_entries_deleted,
    ];
    for ((name, _), value) in GAUGES.into_iter().zip(values) {
        metrics::gauge!(name, "db" => db.to_owned(), "repo" => repo.to_owned()).set(value as f64);
    }
    let values = [
        snapshot.txs_aborted_unique,
        snapshot.txs_aborted_phantom,
        snapshot.txs_materialization_deferred,
        snapshot.post_wal_orphans_total,
    ];
    for ((name, _), value) in COUNTERS.into_iter().zip(values) {
        metrics::counter!(name, "db" => db.to_owned(), "repo" => repo.to_owned()).absolute(value);
    }
}
