//! Positions of the replicas that are pulling now; they hold the journal
//! against the age limit. Memory only: a replica reports again on its next pull.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use shamir_types::types::common::THasher;

/// A replica that has not pulled for this long no longer holds the journal.
pub const LIVE_REPLICA_TTL: Duration = Duration::from_secs(600);

/// Most replicas tracked per repository.
const MAX_LIVE_REPLICAS: usize = 1024;

pub struct LiveReplicas {
    seen: scc::HashMap<String, (u64, Instant), THasher>,
    count: AtomicUsize,
}

impl Default for LiveReplicas {
    fn default() -> Self {
        Self {
            seen: scc::HashMap::with_hasher(THasher::default()),
            count: AtomicUsize::new(0),
        }
    }
}

impl LiveReplicas {
    /// Record that `id` still needs every version from `from_version`.
    pub fn record(&self, id: &str, from_version: u64) {
        let value = (from_version, Instant::now());
        if self
            .seen
            .update_sync(id, |_, known| *known = value)
            .is_some()
        {
            return;
        }
        if self.count.load(Ordering::Relaxed) >= MAX_LIVE_REPLICAS {
            return;
        }
        if self.seen.insert_sync(id.to_owned(), value).is_ok() {
            self.count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Lowest version a live replica still needs; forgets the silent ones.
    pub fn floor(&self) -> Option<u64> {
        let now = Instant::now();
        let mut floor: Option<u64> = None;
        self.seen.retain_sync(|_, (from, at)| {
            let live = now.saturating_duration_since(*at) < LIVE_REPLICA_TTL;
            if live {
                floor = Some(floor.map_or(*from, |lowest| lowest.min(*from)));
            } else {
                self.count.fetch_sub(1, Ordering::Relaxed);
            }
            live
        });
        floor
    }
}
