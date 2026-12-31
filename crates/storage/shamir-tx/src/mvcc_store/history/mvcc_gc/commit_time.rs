//! The commit time of a version. All rows a commit wrote to a table share it,
//! so it goes only with the last of them.

use bytes::{BufMut, Bytes, BytesMut};
use futures::StreamExt;
use shamir_collections::{TFxMap, TFxSet};
use shamir_storage::error::DbResult;
use shamir_storage::types::{KvOp, RecordKey, Store};
#[cfg(test)]
use std::future::Future;

use super::super::super::store::decode_ts_key;
use super::super::super::{ts_key, MvccStore};
use super::history_floor::floor_op;
use crate::version_codec::decode_version_key;

/// The stored value of a commit time: the millis (u64 LE), followed for a
/// commit of several rows by the number of rows still using it (u32 LE).
pub fn commit_time_value(ts_ms: u64, ops: &[KvOp]) -> Bytes {
    let rows = if ops.len() < 2 {
        ops.len()
    } else {
        ops.iter()
            .map(|op| match op {
                KvOp::Set(key, _) | KvOp::Remove(key) => key.as_ref(),
            })
            .collect::<TFxSet<&[u8]>>()
            .len()
    };
    let mut value = BytesMut::with_capacity(12);
    value.put_u64_le(ts_ms);
    if rows > 1 {
        value.put_u32_le(u32::try_from(rows).unwrap_or(u32::MAX));
    }
    value.freeze()
}

/// The millis of a stored commit time, `None` for bytes that are none.
pub fn decode_commit_time(value: &[u8]) -> Option<u64> {
    matches!(value.len(), 8 | 12)
        .then(|| value.first_chunk::<8>().copied().map(u64::from_le_bytes))
        .flatten()
}

/// Rows left on a shared time, `None` when the time has one user.
fn shared_rows(value: &[u8]) -> Option<u32> {
    let tail: [u8; 4] = value.get(8..)?.try_into().ok()?;
    Some(u32::from_le_bytes(tail))
}

/// Up to this version the commit times stand before all rows: a record id begins
/// with the microseconds of its making, which pass 2^40 in January 1970.
const LAST_BEFORE_ROWS: u64 = (1 << 48) - 1;

/// Commit times read per trip from the end of a log.
const NEWEST_BATCH: usize = 16;

/// The newest versions of a history log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewestVersions {
    pub highest: u64,
    /// The highest that the journal does not know: a direct write.
    pub unjournaled: Option<u64>,
}

/// The versions above `above` that `history` holds, `None` if there are none.
/// For the open of a repository: its log is the only place that names a direct
/// write, and `journaled` the versions the journal names.
///
/// One seek to the end of the commit times. It reads on only over versions the
/// journal knows, down to the first other one, and over rows with an id that is
/// no time.
pub async fn newest_versions_above(
    history: &dyn Store,
    above: u64,
    journaled: impl Fn(u64) -> bool,
) -> DbResult<Option<NewestVersions>> {
    if above >= LAST_BEFORE_ROWS {
        return Ok(None);
    }
    let mut newest = None;
    let mut times = history.iter_range_stream_reverse(
        Some(ts_key(above + 1)),
        Some(ts_key(LAST_BEFORE_ROWS)),
        NEWEST_BATCH,
    );
    while let Some(batch) = times.next().await {
        for version in batch?.iter().filter_map(|(key, _)| decode_ts_key(key)) {
            let highest = newest.map_or(version, |newest: NewestVersions| newest.highest);
            let unjournaled = (!journaled(version)).then_some(version);
            newest = Some(NewestVersions {
                highest,
                unjournaled,
            });
            if unjournaled.is_some() {
                return Ok(newest);
            }
        }
    }
    Ok(newest)
}

/// Whether `history` has an older commit time for `version` than for its newest
/// version up to `below`: a build that gave the numbers above `below` again after
/// a stop wrote that one later. For a version the marker of a repository does not
/// cover. Two seeks.
pub async fn is_older_than_those_below(
    history: &dyn Store,
    version: u64,
    below: u64,
) -> DbResult<bool> {
    let Some(before) = newest_time(history, version, version).await? else {
        return Ok(false);
    };
    let below = newest_time(history, 0, below.min(LAST_BEFORE_ROWS)).await?;
    Ok(below.is_some_and(|below| before < below))
}

/// The commit time of the newest version from `from` to `to`.
async fn newest_time(history: &dyn Store, from: u64, to: u64) -> DbResult<Option<u64>> {
    let mut times = history.iter_range_stream_reverse(Some(ts_key(from)), Some(ts_key(to)), 1);
    while let Some(batch) = times.next().await {
        for (key, value) in batch? {
            if decode_ts_key(&key).is_some() {
                return Ok(decode_commit_time(&value));
            }
        }
    }
    Ok(None)
}

/// A version to take out of the history log.
pub(super) struct Doomed {
    pub(super) phys: Bytes,
    /// The stored commit time, when the caller has read it already.
    pub(super) time: Option<Bytes>,
    /// Reads below this version would miss the removed one (`0`: none would).
    pub(super) replaced_by: u64,
    /// Forget the row's cell after the removal: a lone tombstone whose row
    /// is fully gone. The owned task runs it with the cleanup, so a
    /// cancelled caller cannot leave the cell behind.
    pub(super) forget: bool,
}

impl MvccStore {
    /// Remove versions from the history log, from the ts-index and from the
    /// overlay; each commit time goes with its last row, in the same
    /// `transact`.
    ///
    /// The WHOLE removal — locks, the one `transact`, and the in-memory
    /// cleanup (ts-index, overlay) — runs in one owned task over the
    /// store's shared state: a cancelled caller cannot leave reclaimed
    /// data visible in the overlay or skip the cleanup. The floor value
    /// rides FIRST in the `transact`: a sequential backend that stops at
    /// any prefix always has the bound ahead of the removals it covers,
    /// which only over-refuses.
    pub(super) async fn remove_versions(&self, doomed: Vec<Doomed>) -> DbResult<usize> {
        if doomed.is_empty() {
            return Ok(0);
        }
        let owner = self.owned_handle();
        tokio::spawn(async move { owner.remove_versions_owned(doomed).await })
            .await
            .map_err(|error| {
                shamir_storage::error::DbError::Internal(format!("history removal worker: {error}"))
            })?
    }

    /// The removal body, run on the owned handle: the guard of a
    /// floor-bearing batch lives through the cleanup below.
    async fn remove_versions_owned(&self, mut doomed: Vec<Doomed>) -> DbResult<usize> {
        // Raised before the removal is visible; when the disk value does
        // not yet cover the floor, the metadata lock is HELD and the value
        // rides in the same `transact` as the removals below.
        let replaced = doomed.iter().map(|d| d.replaced_by).max().unwrap_or(0);
        let floor = self.raise_history_floor(replaced).await?;
        // The fence in `raise_history_floor` pairs with `pin_as_of`, so a
        // read pinned meanwhile keeps what it needs.
        let pinned = self.inner.gate.scan_floor();
        doomed.retain(|d| d.replaced_by <= pinned);
        let mut times: TFxMap<u64, Option<Bytes>> = TFxMap::default();
        for entry in &doomed {
            if let Some((_, version)) = decode_version_key(&entry.phys) {
                let known = times.entry(version).or_default();
                if known.is_none() {
                    known.clone_from(&entry.time);
                }
            }
        }
        let unread: Vec<u64> = times
            .iter()
            .filter_map(|(version, time)| time.is_none().then_some(*version))
            .collect();
        self.read_times(&unread, &mut times).await?;

        let shared: TFxSet<u64> = times
            .iter()
            .filter(|(_, time)| time.as_deref().and_then(shared_rows).is_some())
            .map(|(version, _)| *version)
            .collect();
        // Counting down is read-modify-write: one remover at a time.
        let _count_down = if shared.is_empty() {
            None
        } else {
            #[cfg(test)]
            {
                // Test rendezvous: signal only when the poll came back
                // PENDING — a queued worker, demonstrably behind another.
                let mut lock = std::pin::pin!(self.inner.shared_time_lock.lock());
                let guard = std::future::poll_fn(|cx| match lock.as_mut().poll(cx) {
                    std::task::Poll::Ready(guard) => std::task::Poll::Ready(guard),
                    std::task::Poll::Pending => {
                        self.inner.shared_time_lock_contention.notify_one();
                        std::task::Poll::Pending
                    }
                })
                .await;
                Some(guard)
            }
            #[cfg(not(test))]
            {
                Some(self.inner.shared_time_lock.lock().await)
            }
        };
        // Rows of shared times that are still there: a second removal of the
        // same row must not count twice.
        let mut leaving: TFxMap<u64, u32> = TFxMap::default();
        if !shared.is_empty() {
            let versions: Vec<u64> = shared.iter().copied().collect();
            self.read_times(&versions, &mut times).await?;
            let keys: Vec<RecordKey> = doomed
                .iter()
                .filter(|entry| {
                    decode_version_key(&entry.phys).is_some_and(|(_, v)| shared.contains(&v))
                })
                .map(|entry| entry.phys.clone().into())
                .collect();
            let present = self.inner.history.get_many(keys.clone()).await?;
            let mut seen: TFxSet<&[u8]> = TFxSet::default();
            for (key, value) in keys.iter().zip(present) {
                if value.is_some() && seen.insert(key.as_ref()) {
                    if let Some((_, version)) = decode_version_key(key.as_ref()) {
                        *leaving.entry(version).or_default() += 1;
                    }
                }
            }
        }

        // The floor Set is the FIRST operation: the storage contract
        // permits a sequential batch that stops at any prefix, so the
        // bound is always durable before the removals it covers. A stop
        // after the floor only over-refuses; a stop before it leaves
        // every version in place.
        let mut ops: Vec<KvOp> =
            Vec::with_capacity(doomed.len() + times.len() + usize::from(floor.is_some()));
        if let Some((target, _guard)) = &floor {
            ops.push(floor_op(*target));
        }
        for entry in &doomed {
            ops.push(KvOp::Remove(entry.phys.clone().into()));
        }
        let mut gone_times: Vec<(u64, u64)> = Vec::new();
        for (&version, time) in &times {
            let Some(value) = time else { continue };
            let Some(ts) = decode_commit_time(value) else {
                continue;
            };
            let left = shared_rows(value)
                .map(|rows| rows.saturating_sub(leaving.get(&version).copied().unwrap_or(0)));
            match left {
                Some(left) if left > 0 => {
                    if leaving.contains_key(&version) {
                        let mut value = BytesMut::with_capacity(12);
                        value.put_u64_le(ts);
                        value.put_u32_le(left);
                        ops.push(KvOp::Set(ts_key(version).into(), value.freeze()));
                    }
                }
                _ => {
                    ops.push(KvOp::Remove(ts_key(version).into()));
                    gone_times.push((ts, version));
                }
            }
        }
        self.inner.history.transact(ops).await?;
        if let Some((target, _guard)) = &floor {
            self.inner
                .history_floor_ceiling
                .fetch_max(*target, std::sync::atomic::Ordering::Release);
        }

        for (ts, version) in gone_times {
            self.ts_index_remove(ts, version);
        }
        let durable = self.inner.gate.durable_watermark();
        for entry in &doomed {
            // The overlay holds the only copy of an undrained version.
            if let Some((row, version)) = decode_version_key(&entry.phys) {
                if version <= durable {
                    self.inner.overlay.remove(row, version);
                    if entry.forget {
                        self.forget_cell(row, version);
                    }
                }
            }
        }
        Ok(doomed.len())
    }

    async fn read_times(
        &self,
        versions: &[u64],
        times: &mut TFxMap<u64, Option<Bytes>>,
    ) -> DbResult<()> {
        if versions.is_empty() {
            return Ok(());
        }
        let keys = versions.iter().map(|&v| ts_key(v).into()).collect();
        let values = self.inner.history.get_many(keys).await?;
        for (&version, value) in versions.iter().zip(values) {
            times.insert(version, value);
        }
        Ok(())
    }
}
