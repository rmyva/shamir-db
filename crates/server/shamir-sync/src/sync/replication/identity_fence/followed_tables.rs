//! A replica that records nothing about a table (upgraded, or seeded from a
//! format 1 artifact) would take the source incarnation from the first change
//! it applies, and miss a replacement that precedes it. It takes the listing
//! of the leader's Hello instead, once it holds everything the listing covers.

use std::sync::atomic::Ordering;

use shamir_db::engine::db_instance::logical_export::MaintenanceGate;
use shamir_db::engine::repo::RepoInstance;
use shamir_db::engine::tx::apply_replicated::follow_source_tables;
use shamir_db::repl_binding::SubscriptionLease;
use shamir_query_types::wire::repl::ReplResponse;
use tokio_util::sync::CancellationToken;
use tracing::warn;

/// One Hello's table listing, pending until it can be recorded.
pub(crate) struct FollowedTables {
    /// The leader version read after the tables were listed.
    head: u64,
    tables: Vec<(String, [u8; 16])>,
}

impl FollowedTables {
    /// `None` when the leader lists no table for `db.repo` (older peers).
    pub(crate) fn from_hello(reply: &ReplResponse, db: &str, repo: &str) -> Option<Self> {
        let ReplResponse::Hello { repos, .. } = reply else {
            return None;
        };
        let info = repos
            .iter()
            .find(|info| info.db == db && info.repo == repo)?;
        (!info.tables.is_empty()).then(|| Self {
            head: info.current_version,
            tables: info
                .tables
                .iter()
                .map(|table| (table.table.clone(), table.incarnation))
                .collect(),
        })
    }

    pub(crate) fn table_names(&self) -> impl Iterator<Item = &str> {
        self.tables.iter().map(|(table, _)| table.as_str())
    }

    /// Records the pending listing once the replica is at its version, or the
    /// leader has nothing more for it. Tables already recorded stay. A failure
    /// is logged and retried on the next reply.
    pub(crate) async fn record_when_due(
        pending: &mut Option<Self>,
        repo: &RepoInstance,
        bookmark: u64,
        nothing_to_read: bool,
        maintenance: Option<&MaintenanceGate>,
        lease: Option<&SubscriptionLease>,
        cancel: &CancellationToken,
    ) {
        let Some(listed) = pending else {
            return;
        };
        if bookmark < listed.head && !nothing_to_read {
            return;
        }
        // The same gates as an apply.
        let _writer = match maintenance {
            Some(gate) => Some(tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                writer = gate.wait_for_mutation() => writer,
            }),
            None => None,
        };
        let _apply = match lease {
            Some(lease) => {
                let guard = lease.apply_gate.read().await;
                if !lease.valid.load(Ordering::Acquire) {
                    return;
                }
                Some(guard)
            }
            None => None,
        };
        let recorded = follow_source_tables(repo.core(), &listed.tables).await;
        match recorded {
            Ok(()) => *pending = None,
            Err(error) => warn!("follower_loop: source tables not recorded: {error}"),
        }
    }
}
