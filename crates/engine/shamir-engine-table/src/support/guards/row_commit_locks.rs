//! Locks that keep two writes of one row apart.

use std::hash::BuildHasher;
use std::sync::{Arc, OnceLock};

use shamir_collections::THasher;
use tokio::sync::Mutex;

/// Rows of one table share this many locks.
const STRIPES: usize = 1024;

/// One stripe cell: its lock, built on the stripe's first use.
type StripeCell = OnceLock<Arc<Mutex<()>>>;

/// The stripe of one row.
pub(crate) fn stripe_of(row: &[u8]) -> usize {
    let hash = THasher::default().hash_one(row);
    (hash ^ (hash >> 32)) as usize % STRIPES
}

/// Row locks of one table, built on the first write that needs them.
///
/// A commit holds the locks of its rows from the moment it reads their current
/// values until its index entries are written, a direct set or delete that of
/// its row until its version is published: the entries they remove are then the
/// ones the previous write left. `tokio::sync::Mutex`, because the guards live
/// across the journal write; only writes of one row (or of two rows that share
/// a stripe) wait for each other.
///
/// Taken after the writer-drain guard or the table lock, the last lock of a
/// direct write; a commit takes only `commit_lock` after it. So whoever holds a
/// row waits for no drain guard, table or row, and no cycle can close. A direct
/// write takes it before its version is allocated: no version that others wait
/// for stands behind a row lock.
///
/// The stripe array itself is allocated on the first use, but every stripe
/// cell is filled on its own first use: a table touched in few stripes never
/// pays for the rest.
#[derive(Debug, Default)]
pub struct RowCommitLocks {
    stripes: OnceLock<Box<[StripeCell]>>,
    retry_turn: Arc<Mutex<()>>,
}

impl RowCommitLocks {
    /// Held by a single operation that is repeated after a conflict. Taken
    /// before the operation begins, never by a commit.
    pub fn retry_turn(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.retry_turn)
    }

    /// The lock of one row, for a write of this row alone.
    pub(crate) fn of_row(&self, row: &[u8]) -> &Arc<Mutex<()>> {
        self.cells()[stripe_of(row)].get_or_init(Arc::default)
    }

    /// The locks of `rows`, each once, in the one order every commit takes
    /// them, as borrowed stripes. The caller clones a stripe only when it
    /// takes the lock: once for the immediate `try_lock_owned`, once more
    /// only when it must wait.
    pub fn of_rows_borrowed<'r>(
        &self,
        rows: impl Iterator<Item = &'r [u8]>,
    ) -> Vec<&Arc<Mutex<()>>> {
        let mut wanted = [false; STRIPES];
        for row in rows {
            wanted[stripe_of(row)] = true;
        }
        self.cells()
            .iter()
            .zip(wanted)
            .filter(|(_, wanted)| *wanted)
            .map(|(cell, _)| cell.get_or_init(Arc::default))
            .collect()
    }

    /// The locks of `rows`, each once, in the one order every commit takes
    /// them, as owned stripes.
    pub fn of_rows<'r>(&self, rows: impl Iterator<Item = &'r [u8]>) -> Vec<Arc<Mutex<()>>> {
        self.of_rows_borrowed(rows).into_iter().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn created_stripes(&self) -> usize {
        self.stripes.get().map_or(0, |cells| {
            cells.iter().filter(|cell| cell.get().is_some()).count()
        })
    }

    fn cells(&self) -> &[StripeCell] {
        self.stripes
            .get_or_init(|| (0..STRIPES).map(|_| OnceLock::new()).collect())
    }
}
