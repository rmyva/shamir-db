//! Cutting the changefeed journal to the repository's age and size limits.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::changefeed::{decode_journal_event, version_key};
use shamir_tx::RepoChangefeed;
use tokio::time::Instant;

use crate::repo::journal::backend::durability_handle::ChangefeedHandle;
use crate::repo::SeedHold;
use crate::tx::commit::core::RepoCore;

/// Pause between two looks at the limits.
const ROUND: Duration = Duration::from_secs(10);

/// Longest time one slice keeps the drainer from its work.
const SLICE: Duration = Duration::from_millis(20);

/// After a start the age limit waits, so that replicas can report themselves.
const AGE_GRACE: Duration = Duration::from_secs(60);

const BATCH: usize = 256;

const CHUNK_ROWS: u32 = 64;

const CONFIRM_BUDGET: Duration = Duration::from_secs(1);

/// A run of adjacent journal rows, the unit the limits are applied in.
struct Chunk {
    last: u64,
    bytes: u64,
    first_ns: u64,
    max_ns: u64,
    rows: u32,
}

/// The background cut of one repository's journal.
///
/// The order is fixed: the cut version F is stored durably, only then rows up
/// to F are deleted. A crash in between repeats the deletion after the reopen.
pub struct JournalRetention {
    next_round: Instant,
    age_after: Instant,
    pending: bool,
    chunks: VecDeque<Chunk>,
    bytes: u64,
    /// Last version counted into `chunks`.
    counted: u64,
    /// Rows up to this version are deleted by this process.
    removed: u64,
}

impl Default for JournalRetention {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            next_round: now,
            age_after: now + AGE_GRACE,
            pending: false,
            chunks: VecDeque::new(),
            bytes: 0,
            counted: 0,
            removed: 0,
        }
    }
}

impl JournalRetention {
    /// Test seam: the suite is compiled by the facade.
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub fn without_age_grace() -> Self {
        Self {
            age_after: Instant::now(),
            ..Self::default()
        }
    }

    /// Work for at most one slice; `true` while work is left over. `now_ns` is
    /// the wall clock the age limit is measured against. The caller holds the
    /// replay lock.
    ///
    /// cancel-safe: yes — a cut is stored before any row goes, and deletion
    /// repeats.
    pub async fn run_slice(&mut self, repo: &RepoCore, now_ns: u64) -> bool {
        let started = Instant::now();
        if !self.pending {
            if started < self.next_round {
                return false;
            }
            self.next_round = started + ROUND;
        }
        self.pending = match self.step(repo, now_ns, started + SLICE).await {
            Ok(pending) => pending,
            Err(error) => {
                log::warn!(
                    "repository '{}': the journal is not cut for now: {error}",
                    repo.name()
                );
                false
            }
        };
        self.pending
    }

    async fn step(&mut self, repo: &RepoCore, now_ns: u64, deadline: Instant) -> DbResult<bool> {
        let handle = repo.changefeed().await?;
        // A cut stored earlier, possibly before a restart, comes first.
        if !self.delete(&handle, deadline).await? {
            return Ok(true);
        }
        let counted_all = self.count(repo, &handle, deadline).await?;
        self.apply_limits(repo, &handle.feed, now_ns).await?;
        let deleted_all = self.delete(&handle, deadline).await?;
        Ok(!(counted_all && deleted_all))
    }

    /// Count settled rows not counted yet; `true` when none is left.
    async fn count(
        &mut self,
        repo: &RepoCore,
        handle: &ChangefeedHandle,
        deadline: Instant,
    ) -> DbResult<bool> {
        let gate = repo.tx_gate().await?;
        let settled = gate.completion().watermark().min(gate.durable_watermark());
        let bound = handle
            .feed
            .confirm_through(settled, CONFIRM_BUDGET)
            .await
            .min(settled);
        let policy = repo.durability_policy();
        let chunk_bytes = policy.changelog_retention_max_bytes() / 16;
        let chunk_ns = policy
            .changelog_retention_max_age_secs()
            .saturating_mul(1_000_000_000)
            / 16;
        drop(policy);
        loop {
            let from = self.counted.max(handle.feed.cut_horizon());
            if from >= bound {
                return Ok(true);
            }
            let rows = handle
                .store
                .rows_from(version_key(from + 1), BATCH)
                .await
                .map_err(|error| DbError::Storage(error.to_string()))?;
            if rows.is_empty() {
                return Ok(true);
            }
            for (key, value) in rows {
                let version = row_version(&key)?;
                if version > bound {
                    return Ok(true);
                }
                // An unreadable row ages like its neighbour.
                let written_ns = decode_journal_event(&value).map_or_else(
                    || self.chunks.back().map_or(0, |chunk| chunk.max_ns),
                    |event| event.timestamp_ns,
                );
                let size = (key.len() + value.len()) as u64;
                self.add(version, size, written_ns, chunk_bytes, chunk_ns);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
        }
    }

    fn add(&mut self, version: u64, size: u64, written_ns: u64, chunk_bytes: u64, chunk_ns: u64) {
        self.counted = version;
        self.bytes = self.bytes.saturating_add(size);
        match self.chunks.back_mut() {
            Some(chunk)
                if chunk.rows < CHUNK_ROWS
                    && chunk.bytes.saturating_add(size) <= chunk_bytes
                    && written_ns.saturating_sub(chunk.first_ns) <= chunk_ns =>
            {
                chunk.last = version;
                chunk.bytes += size;
                chunk.max_ns = chunk.max_ns.max(written_ns);
                chunk.rows += 1;
            }
            _ => self.chunks.push_back(Chunk {
                last: version,
                bytes: size,
                first_ns: written_ns,
                max_ns: written_ns,
                rows: 1,
            }),
        }
    }

    /// The cut that brings the journal under `max_bytes`; holds do not stop it.
    fn size_cut(&self, max_bytes: u64, cut: u64) -> u64 {
        let mut rest = self.bytes;
        let mut through = cut;
        for chunk in &self.chunks {
            if rest <= max_bytes {
                break;
            }
            rest = rest.saturating_sub(chunk.bytes);
            through = through.max(chunk.last);
        }
        through
    }

    /// The cut of everything written before `cutoff_ns`, stopping below `floor`.
    fn age_cut(&self, cutoff_ns: u64, floor: Option<u64>, cut: u64) -> u64 {
        let limit = floor.map_or(u64::MAX, |floor| floor.saturating_sub(1));
        let mut through = cut;
        for chunk in self.chunks.iter().skip_while(|chunk| chunk.last <= cut) {
            if chunk.max_ns >= cutoff_ns {
                break;
            }
            through = through.max(chunk.last.min(limit));
            if chunk.last > limit {
                break;
            }
        }
        through
    }

    async fn apply_limits(
        &mut self,
        repo: &RepoCore,
        feed: &RepoChangefeed,
        now_ns: u64,
    ) -> DbResult<()> {
        let policy = repo.durability_policy();
        let max_age_ns = policy
            .changelog_retention_max_age_secs()
            .saturating_mul(1_000_000_000);
        let max_bytes = policy.changelog_retention_max_bytes();
        drop(policy);

        let info = repo.tx_info_store().await?;
        // Held until the cut is stored: a hold taken in between would name
        // versions about to go.
        let _holds = repo.durability_handle().seed_hold_mutex.lock().await;
        let cut = feed.cut_horizon();
        let size_cut = self.size_cut(max_bytes, cut);
        let mut through = size_cut;
        if Instant::now() >= self.age_after {
            let held = SeedHold::live_floor(&info, SeedHold::now_ms()).await?;
            let live = repo.durability_handle().live_replicas.floor();
            let floor = [held, live].into_iter().flatten().min();
            let cutoff_ns = now_ns.saturating_sub(max_age_ns);
            through = self.age_cut(cutoff_ns, floor, size_cut);
        }
        if through > cut {
            feed.record_cut(through).await?;
            log::info!(
                "repository '{}': journal cut through version {through}",
                repo.name()
            );
        }
        if size_cut > cut {
            let given_up = SeedHold::give_up_through(&info, SeedHold::now_ms(), size_cut).await?;
            repo.wal_retention_gate().record_holds_given_up(given_up);
        }
        while self
            .chunks
            .front()
            .is_some_and(|chunk| chunk.last <= through)
        {
            if let Some(chunk) = self.chunks.pop_front() {
                self.bytes = self.bytes.saturating_sub(chunk.bytes);
            }
        }
        Ok(())
    }

    /// Delete rows up to the stored cut; `true` when none is left.
    async fn delete(&mut self, handle: &ChangefeedHandle, deadline: Instant) -> DbResult<bool> {
        let cut = handle.feed.cut_horizon();
        while self.removed < cut {
            let rows = handle
                .store
                .rows_from(version_key(self.removed + 1), BATCH)
                .await
                .map_err(|error| DbError::Storage(error.to_string()))?;
            let mut keys: Vec<Bytes> = Vec::with_capacity(rows.len());
            let mut last = 0;
            for (key, _) in &rows {
                let version = row_version(key)?;
                if version > cut {
                    break;
                }
                last = version;
                keys.push(key.clone());
            }
            let finished = keys.len() < rows.len() || rows.is_empty();
            if !keys.is_empty() {
                handle
                    .store
                    .remove_many(keys)
                    .await
                    .map_err(|error| DbError::Storage(error.to_string()))?;
            }
            self.removed = if finished { cut } else { last };
            if !finished && Instant::now() >= deadline {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn row_version(key: &[u8]) -> DbResult<u64> {
    key.try_into()
        .map(u64::from_be_bytes)
        .map_err(|_| DbError::Storage("malformed journal key".into()))
}
