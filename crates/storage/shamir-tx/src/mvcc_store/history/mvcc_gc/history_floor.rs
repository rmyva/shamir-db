//! The floor of a table's history: a read below it would miss a removed
//! version. The exact floor lives in memory only. What is persisted
//! depends on the retention policy: a table that keeps only the current
//! version stores a block ceiling — never below the exact floor of any
//! removal already on disk — and writes nothing while the floor advances
//! inside one block, so an ordinary write pays no extra durable write for
//! the floor. Any other policy stores the exact floor. Either way the
//! value is in its own `transact` BEFORE the removals land, published to
//! the in-memory "on disk" marker only when that `transact` succeeded, so
//! a restart recovers a bound no removal can slip past. The recovered
//! bound is clamped to the highest version still in the log, so the
//! current version is never refused; erased data stays refused.

use std::sync::atomic::{fence, AtomicU64, Ordering};

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{KvOp, RecordKey};
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;

use super::super::super::MvccStore;
use crate::repo_tx_gate::SnapshotGuard;
use crate::version_codec::decode_version_key;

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

fn floor_op(floor: u64) -> KvOp {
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
        if let Some(cache) = self.purge_through_cache.get() {
            return Ok(cache.load(Ordering::Acquire));
        }
        let cache = self
            .purge_through_cache
            .get_or_try_init(|| async {
                let version = match self.history.get(purge_through_key()).await {
                    Ok(value) => u64::from_le_bytes(value.as_ref().try_into().map_err(|_| {
                        DbError::Codec("purge-through marker is malformed".to_string())
                    })?),
                    Err(DbError::NotFound(_)) => 0,
                    Err(error) => return Err(error),
                };
                Ok(AtomicU64::new(version))
            })
            .await?;
        Ok(cache.load(Ordering::Acquire))
    }

    /// Record `version` as the purge-through marker. Monotone: a concurrent
    /// or replayed purge cannot lower it. Called BEFORE the versions are
    /// removed, so once a purged version is gone the marker already covers
    /// it; a marker that outruns an aborted purge only widens the replay
    /// gap, which is the fail-closed direction. The cache is raised only
    /// after the durable write succeeded.
    pub async fn record_purge_through(&self, version: u64) -> DbResult<()> {
        if version == 0 {
            return Ok(());
        }
        let _guard = self.history_floor_lock.lock().await;
        if version <= self.purge_through().await? {
            return Ok(());
        }
        self.history
            .set(
                purge_through_key(),
                Bytes::copy_from_slice(&version.to_le_bytes()),
            )
            .await
            .map(|_| ())?;
        if let Some(cache) = self.purge_through_cache.get() {
            cache.fetch_max(version, Ordering::Release);
        }
        Ok(())
    }

    /// The exact floor within this run; after a restart the recovered
    /// bound stands in for it (`0` while nothing was removed, also for a
    /// data directory written before the floor was kept).
    pub async fn history_floor(&self) -> DbResult<u64> {
        if !self.history_floor_loaded.load(Ordering::Acquire) {
            let _guard = self.history_floor_lock.lock().await;
            if !self.history_floor_loaded.load(Ordering::Acquire) {
                let stored = match self.history.get(floor_key()).await {
                    Ok(value) => u64::from_le_bytes(value.as_ref().try_into().map_err(|_| {
                        DbError::Codec("history floor marker is malformed".to_string())
                    })?),
                    Err(DbError::NotFound(_)) => 0,
                    Err(error) => return Err(error),
                };
                self.history_floor_ceiling.store(stored, Ordering::Release);
                let recovered = if stored == 0 {
                    0
                } else {
                    // Clamp to what the log still holds, so a live version
                    // is never refused for having been reserved ahead.
                    stored.min(self.highest_stored_version().await?)
                };
                self.history_floor.fetch_max(recovered, Ordering::AcqRel);
                self.history_floor_loaded.store(true, Ordering::Release);
            }
        }
        Ok(self.history_floor.load(Ordering::Acquire))
    }

    /// The highest version the history log still holds, from the version
    /// keys themselves (the ts-index is not durable for this purpose).
    async fn highest_stored_version(&self) -> DbResult<u64> {
        let mut highest = 0u64;
        let stream = self.history.iter_stream(MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            for (physical, _) in batch? {
                if let Some((_, version)) = decode_version_key(&physical) {
                    highest = highest.max(version);
                }
            }
        }
        Ok(highest)
    }

    /// Raise the exact floor in memory before the removal becomes visible,
    /// and persist the policy's value — the block ceiling for a
    /// current-only table, the exact floor otherwise — in its own
    /// `transact` before any version is removed. Serialized with the cold
    /// load and with concurrent removers, so what lands on disk never
    /// steps back below what memory has already refused.
    pub(super) async fn raise_history_floor(&self, to: u64) -> DbResult<()> {
        if to == 0 {
            return Ok(());
        }
        let before = self.history_floor().await?;
        if to > before {
            self.history_floor.fetch_max(to, Ordering::AcqRel);
            // Pairs with the fence of `pin_as_of`.
            fence(Ordering::SeqCst);
        }
        let current_only = self.retention().is_current_only();
        let target = if current_only {
            ceiling_of(self.history_floor.load(Ordering::Acquire))
        } else {
            self.history_floor.load(Ordering::Acquire)
        };
        if target <= self.history_floor_ceiling.load(Ordering::Acquire) {
            return Ok(());
        }
        let _guard = self.history_floor_lock.lock().await;
        // Another remover may have crossed while we waited for the lock;
        // the memory floor only ever grows, so recompute from it as is.
        let target = if current_only {
            ceiling_of(self.history_floor.load(Ordering::Acquire))
        } else {
            self.history_floor.load(Ordering::Acquire)
        };
        if target <= self.history_floor_ceiling.load(Ordering::Acquire) {
            return Ok(());
        }
        self.history.transact(vec![floor_op(target)]).await?;
        self.history_floor_ceiling.store(target, Ordering::Release);
        Ok(())
    }

    /// Keep what a read as of `version` needs for as long as the guard lives.
    /// Refused below the floor, unless a snapshot holds that version.
    pub async fn pin_as_of(&self, version: u64) -> DbResult<SnapshotGuard> {
        let pin = self.gate.pin_scan(|| version);
        fence(Ordering::SeqCst);
        let floor = self.history_floor().await?;
        if version < floor && !self.gate.holds_snapshot(version) {
            return Err(DbError::AsOfBelowHistoryFloor {
                requested: version,
                floor,
            });
        }
        Ok(pin)
    }
}
