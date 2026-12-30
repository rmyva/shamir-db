//! Post-WAL orphan bookkeeping, unresolved-transfer handover, and write fencing.
use super::RepoTxGate;
use super::Unresolved;
use super::VisibleOutcome;
use bytes::Bytes;
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2, WalTicketState};
use std::fmt::Display;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{timeout_at, Instant};

/// From when on a wait for the replay is in the log, and how often after that.
const REPLAY_WAIT_REPORT_AFTER: Duration = Duration::from_secs(5);
const REPLAY_WAIT_REPORT_EVERY: Duration = Duration::from_secs(60);

fn writes_one_of(entry: &WalEntryV2, wanted: &mut impl FnMut(u64, &RecordId) -> bool) -> bool {
    entry.ops.iter().any(|op| match op {
        WalOpV2::Put {
            table_id_interned,
            rid,
            ..
        }
        | WalOpV2::Delete {
            table_id_interned,
            rid,
        } => wanted(*table_id_interned, rid),
        _ => false,
    })
}

impl RepoTxGate {
    pub fn orphaned_post_wal_versions(&self) -> Vec<u64> {
        let mut versions = Vec::new();
        self.orphaned_post_wal.iter_sync(|version, _| {
            versions.push(*version);
            true
        });
        versions.sort_unstable();
        versions
    }

    /// Retained replay entry, including frames outside the drainer's window.
    pub fn orphan_entry(&self, version: u64) -> Option<Arc<WalEntryV2>> {
        self.orphan_entries
            .read_sync(&version, |_, entry| Arc::clone(entry))
    }

    /// Ascending snapshot; concurrent transfers may appear on the next scan.
    pub fn unresolved_wal_versions(&self) -> Vec<u64> {
        let mut versions = Vec::new();
        self.wal_unresolved.iter_sync(|version, _| {
            versions.push(*version);
            true
        });
        versions.sort_unstable();
        versions
    }

    pub fn unresolved_wal(&self, version: u64) -> Option<Unresolved> {
        self.wal_unresolved
            .read_sync(&version, |_, value| value.clone())
    }

    pub fn register_written_orphan(&self, version: u64, entry: Arc<WalEntryV2>) {
        let _ = self.orphan_entries.insert_sync(version, entry);
        let _ = self.orphaned_post_wal.insert_sync(version, ());
        self.orphan_max.fetch_max(version, Ordering::AcqRel);
    }

    /// Transfer resolution ownership without settling either tracker.
    /// The caller must retain the ticket/entry until its physical fate is known.
    pub fn take_unresolved(&self, version: u64) -> Option<Unresolved> {
        self.wal_unresolved
            .remove_sync(&version)
            .map(|(_, value)| value)
    }

    /// Settle a version proven unwritten. Never use for PENDING or UNKNOWN.
    /// The resolver must first take ownership with `take_unresolved`.
    pub fn abort_unwritten(&self, version: u64) {
        self.completion
            .mark(version, crate::completion_tracker::State::Aborted);
        self.durable_completion
            .mark(version, crate::completion_tracker::State::Aborted);
        self.sync_last_committed_from_watermark();
    }

    /// Fail-stop signal only; admission wiring belongs to the later engine stage.
    pub fn set_requires_reopen(&self) {
        self.requires_reopen.store(true, Ordering::Release);
    }

    pub fn requires_reopen(&self) -> bool {
        self.requires_reopen.load(Ordering::Acquire)
    }

    /// Fail-stop: refuse new writes and require reopen.
    pub fn fence_writes(&self) {
        self.writes_fenced.store(true, Ordering::Release);
        self.set_requires_reopen();
    }

    pub fn writes_fenced(&self) -> bool {
        self.writes_fenced.load(Ordering::Acquire)
    }

    /// The highest version of a commit that broke off after its WAL frame and
    /// is not applied yet: an orphan, or a frame whose fate is open. Such a
    /// commit holds no lock and no writer-drain guard any more, and the drain
    /// applies its rows beside every write barrier.
    ///
    /// A commit registers itself here before it gives its guards back, so with
    /// the writers of a table held out none of its commits is missing.
    pub fn unreplayed_commit(&self) -> Option<u64> {
        // First: a version settled after this read is reported once too often.
        let settled = self.visible_floor();
        let mut last = 0;
        // Before the orphans: a frame found written moves there, never back.
        self.wal_unresolved.iter_sync(|version, _| {
            last = last.max(*version);
            true
        });
        self.orphaned_post_wal.iter_sync(|version, _| {
            last = last.max(*version);
            true
        });
        (last > settled).then_some(last)
    }

    /// [`unreplayed_commit`](Self::unreplayed_commit) of those that write a row
    /// `wanted` names by table and id. For whoever holds these rows: a commit
    /// registers itself here before it gives a row back.
    pub fn unreplayed_commit_of(
        &self,
        mut wanted: impl FnMut(u64, &RecordId) -> bool,
    ) -> Option<u64> {
        self.unreplayed_commit()?;
        let settled = self.visible_floor();
        let mut last = None;
        // The order of `unreplayed_commit`.
        self.wal_unresolved.iter_sync(|version, (_, entry)| {
            if *version > settled && writes_one_of(entry, &mut wanted) {
                last = last.max(Some(*version));
            }
            true
        });
        for version in self.orphaned_post_wal_versions() {
            let writes = match self.orphan_entry(version) {
                Some(entry) => writes_one_of(&entry, &mut wanted),
                // Not known: it can be one of them.
                None => self.is_orphaned_post_wal(version),
            };
            if version > settled && writes {
                last = last.max(Some(version));
            }
        }
        last
    }

    /// Wait until the drain has applied, or found unwritten, every commit that
    /// `pending` names. The drain can need the repository admission, the write
    /// barrier of a table and its writers: hold nothing of it.
    ///
    /// No time limit: the drain repeats what fails, and only the caller knows
    /// how long to wait. The log names `who` waits, after a while and then
    /// every minute.
    ///
    /// cancel-safe: yes, as `await_visible`.
    pub async fn await_replayed(
        &self,
        who: impl Display,
        mut pending: impl FnMut(&Self) -> Option<u64>,
    ) -> VisibleOutcome {
        let started = Instant::now();
        let mut report_at = started + REPLAY_WAIT_REPORT_AFTER;
        while let Some(version) = pending(self) {
            match timeout_at(report_at, self.await_visible(version)).await {
                Ok(VisibleOutcome::ReopenRequired) => return VisibleOutcome::ReopenRequired,
                Ok(VisibleOutcome::Visible) => {}
                Err(_) => {
                    #[cfg(test)]
                    self.replay_wait_reports.fetch_add(1, Ordering::Relaxed);
                    log::warn!(
                        "{who} waits for {} s until the commit of version {version}, which broke \
                         off after its WAL frame, is applied (visible through {})",
                        started.elapsed().as_secs(),
                        self.visible_floor(),
                    );
                    report_at = Instant::now() + REPLAY_WAIT_REPORT_EVERY;
                }
            }
        }
        VisibleOutcome::Visible
    }

    #[cfg(test)]
    pub(crate) fn replay_wait_reports(&self) -> u64 {
        self.replay_wait_reports.load(Ordering::Relaxed)
    }

    /// The rows of one table that the commits of
    /// [`unreplayed_commit`](Self::unreplayed_commit) write: version, row, new
    /// value (`None`: removed). Rows that are applied by now can be among them.
    /// `None` when it is not known what will be applied.
    pub fn unreplayed_rows(&self, table_token: u64) -> Option<Vec<(u64, RecordId, Option<Bytes>)>> {
        let mut entries = Vec::new();
        let mut known = true;
        // The order of `unreplayed_commit`.
        self.wal_unresolved.iter_sync(|version, (ticket, entry)| {
            match ticket.state() {
                WalTicketState::Written | WalTicketState::Acked => {
                    entries.push((*version, Arc::clone(entry)));
                }
                WalTicketState::Failed => {}
                _ => known = false,
            }
            known
        });
        for version in self.orphaned_post_wal_versions() {
            match self.orphan_entry(version) {
                Some(entry) => entries.push((version, entry)),
                // Applied and forgotten between the two reads.
                None if !self.is_orphaned_post_wal(version) => {}
                None => known = false,
            }
        }
        if !known {
            return None;
        }
        let mut rows = Vec::new();
        for (version, entry) in &entries {
            for op in &entry.ops {
                match op {
                    WalOpV2::Put {
                        table_id_interned,
                        rid,
                        body,
                    } if *table_id_interned == table_token => {
                        rows.push((*version, *rid, Some(body.clone())));
                    }
                    WalOpV2::Delete {
                        table_id_interned,
                        rid,
                    } if *table_id_interned == table_token => rows.push((*version, *rid, None)),
                    _ => {}
                }
            }
        }
        Some(rows)
    }

    /// Highest version ever registered as a post-WAL orphan (zero if none).
    /// Monotone scan bound; forgetting an orphan does not lower it.
    pub fn orphan_max(&self) -> u64 {
        self.orphan_max.load(Ordering::Acquire)
    }

    /// Whether a live commit owns this WAL-accepted version's materialization.
    /// The drainer must stop at it rather than replaying concurrently.
    pub fn is_active_post_wal(&self, version: u64) -> bool {
        self.active_post_wal.contains_sync(&version)
    }

    /// Whether a dropped post-WAL guard transferred this version to replay.
    pub fn is_orphaned_post_wal(&self, version: u64) -> bool {
        self.orphaned_post_wal.contains_sync(&version)
    }

    /// Mark a registered orphan Materialized and advance visibility after
    /// replay succeeds. Does not mark durability or forget membership.
    pub fn complete_orphaned_post_wal(&self, version: u64) {
        if self.is_orphaned_post_wal(version) {
            self.completion
                .mark(version, crate::completion_tracker::State::Materialized);
            self.sync_last_committed_from_watermark();
        }
    }

    /// Remove settled orphan membership after replay and visibility completion.
    /// The drainer separately marks durability; orphan_max remains monotone.
    pub fn forget_orphaned_post_wal(&self, version: u64) {
        let _ = self.orphaned_post_wal.remove_sync(&version);
        let _ = self.orphan_entries.remove_sync(&version);
    }
}
