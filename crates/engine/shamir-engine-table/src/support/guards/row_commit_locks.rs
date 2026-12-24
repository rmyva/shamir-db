//! Locks that keep two commits of one row apart.

use std::hash::BuildHasher;
use std::sync::{Arc, OnceLock};

use shamir_collections::THasher;
use tokio::sync::Mutex;

/// Rows of one table share this many locks.
const STRIPES: usize = 1024;

/// Row locks of one table, built on the first commit that needs them.
///
/// A commit holds the locks of its rows from the moment it reads their current
/// values until its index entries are written: the entries it removes are then
/// the ones the previous commit left. `tokio::sync::Mutex`, because the guards
/// live across the journal write; only commits of one row (or of two rows that
/// share a stripe) wait for each other.
#[derive(Debug, Default)]
pub struct RowCommitLocks {
    stripes: OnceLock<Box<[Arc<Mutex<()>>]>>,
    retry_turn: Arc<Mutex<()>>,
}

impl RowCommitLocks {
    /// Held by a single operation that is repeated after a conflict. Taken
    /// before the operation begins, never by a commit.
    pub fn retry_turn(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.retry_turn)
    }

    /// The locks of `rows`, each once, in the one order every commit takes them.
    pub fn of_rows<'a>(&self, rows: impl Iterator<Item = &'a [u8]>) -> Vec<Arc<Mutex<()>>> {
        let hasher = THasher::default();
        let mut wanted = [false; STRIPES];
        for row in rows {
            let hash = hasher.hash_one(row);
            wanted[(hash ^ (hash >> 32)) as usize % STRIPES] = true;
        }
        let stripes = self
            .stripes
            .get_or_init(|| (0..STRIPES).map(|_| Arc::default()).collect());
        stripes
            .iter()
            .zip(wanted)
            .filter(|(_, wanted)| *wanted)
            .map(|(stripe, _)| Arc::clone(stripe))
            .collect()
    }
}
