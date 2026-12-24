//! Removal of old row versions while the repository runs.

use std::sync::{Arc, Weak};
use std::time::Duration;

use shamir_storage::types::RecordKey;
use shamir_tx::MvccStore;
use tokio::time::Instant;

use crate::tx::commit::core::RepoCore;

/// Pause between two collections of the rows that are due.
const ROUND: Duration = Duration::from_secs(10);

/// Longest time one slice keeps the drainer from its work.
const SLICE: Duration = Duration::from_millis(20);

/// The background removal of old versions of one repository.
///
/// Runs in slices under the drainer's replay lock, so it never writes while an
/// online backup holds the drain, and commits are drained in between.
pub struct HistorySweep {
    next_round: Instant,
    /// Weak: a dropped table must be able to go while its rows wait here.
    due: Vec<(Weak<MvccStore>, Vec<RecordKey>)>,
}

impl Default for HistorySweep {
    fn default() -> Self {
        Self {
            next_round: Instant::now(),
            due: Vec::new(),
        }
    }
}

impl HistorySweep {
    /// Rows of the current round still wait for a slice.
    pub fn has_due(&self) -> bool {
        !self.due.is_empty()
    }

    /// Work for at most one slice. The caller holds the replay lock.
    ///
    /// cancel-safe: rows taken and not finished lose their note, no data is lost.
    pub async fn run_slice(&mut self, repo: &RepoCore) {
        let started = Instant::now();
        if self.due.is_empty() {
            if started < self.next_round {
                return;
            }
            self.next_round = started + ROUND;
            for store in repo.catalog().mvcc_snapshot() {
                let rows = store.take_superseded();
                if !rows.is_empty() {
                    self.due.push((Arc::downgrade(&store), rows));
                }
            }
        }
        while let Some((store, rows)) = self.due.last_mut() {
            let Some(store) = store.upgrade() else {
                self.due.pop();
                continue;
            };
            while let Some(row) = rows.pop() {
                if let Err(error) = store.vacuum_superseded(row).await {
                    log::warn!(
                        "repository '{}': old row versions stay for now: {error}",
                        repo.name()
                    );
                    return;
                }
                if started.elapsed() >= SLICE {
                    return;
                }
            }
            self.due.pop();
        }
    }
}
