//! The floor of a table's history: a read below it would miss a removed
//! version. The exact floor lives in memory only. What is persisted
//! depends on the retention policy: a table that keeps only the current
//! version stores a block ceiling — never below the exact floor of any
//! removal already on disk — and writes nothing while the floor advances
//! inside one block; any other policy stores the exact floor. Either way
//! the value rides in the SAME `transact` as the removals it covers, and
//! the in-memory "on disk" marker is raised only when that `transact`
//! succeeded, so a restart recovers a bound no removal can slip past.
//! The recovered bound is taken verbatim from storage — never lowered to
//! the keys that happen to survive a purge, and never to a gate's version
//! counter, which proves nothing about this log's history.

use std::sync::atomic::{fence, AtomicU64, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{KvOp, RecordKey};
use tokio::sync::OwnedMutexGuard;

use super::super::super::MvccStore;
use crate::repo_tx_gate::SnapshotGuard;

/// Neither a version key nor a commit-time key: both are at least 9 bytes.
const FLOOR_KEY: [u8; 2] = [0x00, b'F'];

/// How many versions one persisted floor ceiling reserves. Raising the
/// exact floor inside the block writes nothing.
pub(crate) const FLOOR_BLOCK: u64 = 1024;

fn floor_key() -> RecordKey {
    Bytes::from_static(&FLOOR_KEY).into()
}

/// The durable purge-through marker (#2628): distinct from the floor key
/// (`[0x00, b'F']`) and from every version and commit-time key (9 bytes).
const PURGE_THROUGH_KEY: [u8; 2] = [0x00, b'P'];

fn purge_through_key() -> RecordKey {
    Bytes::from_static(&PURGE_THROUGH_KEY).into()
}

pub(super) fn floor_op(floor: u64) -> KvOp {
    KvOp::Set(floor_key(), Bytes::copy_from_slice(&floor.to_le_bytes()))
}

fn ceiling_of(floor: u64) -> u64 {
    floor
        .checked_next_multiple_of(FLOOR_BLOCK)
        .unwrap_or(u64::MAX)
}

impl MvccStore {
    /// The persisted purge-through marker (#2628): the highest journal
    /// commit version a `PurgeHistory` has covered for this table. The
    /// subscription replay reads it so a subscriber without full rights is
    /// sent a gap instead of the journal events of purged versions — the
    /// changelog journal itself keeps deleted rows. Read once from the
    /// history log, then from the cache — a delivered event costs an
    /// atomic load, not a disk get. Durable, so the protection survives a
    /// restart; `0` while no purge was recorded. A malformed stored value
    /// fails rather than reading as "never purged".
    ///
    /// cancel-safe: yes — a cancelled read leaves the cell uninitialized
    /// and the disk get is simply retried by the next caller.
    pub async fn purge_through(&self) -> DbResult<u64> {
        if let Some(cache) = self.inner.purge_through_cache.get() {
            return Ok(cache.load(Ordering::Acquire));
        }
        let cache = self
            .inner
            .purge_through_cache
            .get_or_try_init(|| async {
                let version = match self.inner.history.get(purge_through_key()).await {
                    Ok(value) => u64::from_le_bytes(value.as_ref().try_into().map_err(|_| {
                        DbError::Codec("purge-through marker is malformed".to_string())
                    })?),
                    Err(DbError::NotFound(_)) => 0,
                    Err(error) => return Err(error),
                };
                Ok(Arc::new(AtomicU64::new(version)))
            })
            .await?;
        Ok(cache.load(Ordering::Acquire))
    }

    /// Record `version` as the purge-through marker. Monotone: a concurrent
    /// or replayed purge cannot lower it. Called BEFORE the versions are
    /// removed, so once a purged version is gone the marker already covers
    /// it; a marker that outruns an aborted purge only widens the replay
    /// gap, which is the fail-closed direction. The cache is raised only
    /// after the durable write succeeded. The marker rides in a
    /// `transact`, not a plain `set`: a write-back buffer forwards a
    /// `transact` to the backing store immediately, while a `set` sits in
    /// dirty memory that a killed process loses. The metadata task is
    /// spawned owning the lock guard and the cache handle, so a cancelled
    /// caller cannot release the lock early or skip the post-`transact`
    /// publication — the task runs until the `transact` settles.
    pub async fn record_purge_through(&self, version: u64) -> DbResult<()> {
        if version == 0 {
            return Ok(());
        }
        let guard = Arc::clone(&self.inner.history_floor_lock)
            .lock_owned()
            .await;
        if version <= self.purge_through().await? {
            return Ok(());
        }
        let ops = vec![KvOp::Set(
            purge_through_key(),
            Bytes::copy_from_slice(&version.to_le_bytes()),
        )];
        let cache = self
            .inner
            .purge_through_cache
            .get()
            .cloned()
            .ok_or_else(|| DbError::Internal("purge-through cache not initialized".to_string()))?;
        self.persist_metadata(guard, ops, cache, version).await
    }

    /// The exact floor within this run; after a restart the recovered
    /// bound stands in for it (`0` while nothing was removed, also for a
    /// data directory written before the floor was kept).
    pub async fn history_floor(&self) -> DbResult<u64> {
        if !self.inner.history_floor_loaded.load(Ordering::Acquire) {
            let _guard = self.inner.history_floor_lock.lock().await;
            if !self.inner.history_floor_loaded.load(Ordering::Acquire) {
                let stored = match self.inner.history.get(floor_key()).await {
                    Ok(value) => u64::from_le_bytes(value.as_ref().try_into().map_err(|_| {
                        DbError::Codec("history floor marker is malformed".to_string())
                    })?),
                    Err(DbError::NotFound(_)) => 0,
                    Err(error) => return Err(error),
                };
                self.inner
                    .history_floor_ceiling
                    .store(stored, Ordering::Release);
                // The stored bound is recovered verbatim. A purge may have
                // taken the newest keys, so what survives is NOT a lower
                // bound, and a gate's version counter says nothing about
                // what was ever committed on this log — neither may lower
                // the floor. The stored value already covers every
                // removal that landed before the restart.
                self.inner.history_floor.fetch_max(stored, Ordering::AcqRel);
                self.inner
                    .history_floor_loaded
                    .store(true, Ordering::Release);
            }
        }
        Ok(self.inner.history_floor.load(Ordering::Acquire))
    }

    /// Raise the exact floor in memory before the removal becomes visible
    /// and decide the value to persist with the removals: the block
    /// ceiling for a current-only table, the exact floor otherwise. When
    /// the disk already covers the target, nothing is reserved and no lock
    /// is taken. Otherwise the metadata lock is HELD and returned with the
    /// target: the caller puts `floor_op(target)` FIRST in the removals'
    /// `transact`, publishes the ceiling with `fetch_max` once it
    /// succeeded, and keeps the guard until the owned removal task's
    /// cleanup is done — a cancelled caller cannot release the lock
    /// early or leave the disk value unpublished. The fence pairs with
    /// `pin_as_of` and happens before the caller's `scan_floor`.
    pub(super) async fn raise_history_floor(
        &self,
        to: u64,
    ) -> DbResult<Option<(u64, OwnedMutexGuard<()>)>> {
        if to == 0 {
            return Ok(None);
        }
        let before = self.history_floor().await?;
        if to > before {
            self.inner.history_floor.fetch_max(to, Ordering::AcqRel);
            // Pairs with the fence of `pin_as_of`; must be observed before
            // the caller decides what a running scan still needs.
            fence(Ordering::SeqCst);
        }
        let current_only = self.retention().is_current_only();
        let target = || {
            let memory = self.inner.history_floor.load(Ordering::Acquire);
            if current_only {
                ceiling_of(memory)
            } else {
                memory
            }
        };
        if target() <= self.inner.history_floor_ceiling.load(Ordering::Acquire) {
            return Ok(None);
        }
        let guard = Arc::clone(&self.inner.history_floor_lock)
            .lock_owned()
            .await;
        // Another remover may have crossed while we waited for the lock;
        // the memory floor only ever grows, so recompute from it as is.
        let target = target();
        if target <= self.inner.history_floor_ceiling.load(Ordering::Acquire) {
            return Ok(None);
        }
        Ok(Some((target, guard)))
    }

    /// Run one metadata `transact` in an OWNING task: the lock guard and
    /// the cache handle move into it, so the lock stays held and the
    /// post-`transact` publication happens even when the caller's future
    /// is cancelled before the `transact` settles. A newer publication
    /// can never overtake an older one on disk: the next caller waits for
    /// the guard inside the task, not at submission time.
    pub(super) async fn persist_metadata(
        &self,
        guard: OwnedMutexGuard<()>,
        ops: Vec<KvOp>,
        cache: Arc<AtomicU64>,
        target: u64,
    ) -> DbResult<()> {
        let history = Arc::clone(&self.inner.history);
        tokio::spawn(async move {
            let _guard = guard;
            history.transact(ops).await?;
            cache.fetch_max(target, Ordering::Release);
            Ok(())
        })
        .await
        .map_err(|error| DbError::Internal(format!("metadata worker: {error}")))?
    }

    /// Keep what a read as of `version` needs for as long as the guard lives.
    /// Refused below the floor, unless a snapshot holds that version.
    pub async fn pin_as_of(&self, version: u64) -> DbResult<SnapshotGuard> {
        let pin = self.inner.gate.pin_scan(|| version);
        fence(Ordering::SeqCst);
        let floor = self.history_floor().await?;
        if version < floor && !self.inner.gate.holds_snapshot(version) {
            return Err(DbError::AsOfBelowHistoryFloor {
                requested: version,
                floor,
            });
        }
        Ok(pin)
    }
}
