use std::sync::atomic::Ordering;

use bytes::{BufMut, Bytes, BytesMut};
use futures::StreamExt;
use shamir_collections::TFxMap;
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;

use super::super::super::{ts_key, MvccStore};
use super::commit_time::{decode_commit_time, Doomed};
use crate::version_codec::{decode_version_key, encode_version_key};

/// How long an old version waits for its row to be looked at. A row written many
/// times meanwhile is scanned once.
const SWEEP_DELAY_MS: u64 = 30_000;

impl MvccStore {
    /// T1b.2 + T1c: per-key retention-aware eager vacuum. After a
    /// write/delete to `key`, reclaim that key's OLD history versions that
    /// BOTH the count cap AND the age cap agree to drop, subject to the
    /// `min_count` floor and the snapshot-safety invariants.
    ///
    /// Retention model (orthogonal knobs):
    /// * `max_count` — COUNT cap: keep at most N old versions per key.
    /// * `max_age_secs` — AGE cap: reclaim versions replaced longer ago than
    ///   this (the commit time of the next newer version).
    ///   A version with no recorded ts is treated as "unknown age" and
    ///   conservatively KEPT by the age axis.
    /// * `min_count` — COUNT floor: always keep ≥ M newest old versions,
    ///   EVEN IF older than `max_age_secs`. This is `min_count`'s real job —
    ///   protect recent versions from the age cap.
    ///
    /// If BOTH `max_count` and `max_age_secs` are `None` (no upper bound on
    /// either axis), there is nothing to reclaim → early return. Otherwise a
    /// version is reclaimed only when ALL applicable caps drop it (modulo the
    /// floor + snapshot invariants).
    ///
    /// Sacred floor (NEVER violated): a version `>= min_alive` (pinned by a
    /// live snapshot or the contiguous completion watermark) is never reclaimed
    /// regardless of any knob.
    ///
    /// Anchor: keep the SINGLE largest version `< min_alive` whenever a live
    /// snapshot exists OR `current > min_alive`. Even with no registered
    /// snapshots, completion may lag current: a fresh snapshot at W needs the
    /// anchor rather than the eagerly published latest value.
    ///
    /// When a version is reclaimed, its `ts_key(version)` entry is also removed
    /// (no orphan timestamps). Scan errors are returned to callers.
    /// L6 targeted-remove fast path parameter: `old_v` is the key's version
    /// BEFORE the current write (`current_version(key)` captured before
    /// `publish_cell`). `0` means append-only (no prior version) → vacuum is
    /// a no-op.
    pub(crate) async fn vacuum_key(&self, key: &[u8], old_v: u64) -> DbResult<()> {
        let policy = self.retention();
        // No upper bound on either axis → nothing to reclaim.
        if policy.max_count.is_none() && policy.max_age_secs.is_none() {
            return Ok(());
        }

        // L6 fast path: CurrentOnly retention + no live snapshots + no
        // accumulated old versions from a prior snapshot epoch + known prior
        // version → deferred-anchor remove of old versions, no scan_prefix.
        //
        // A10 TOCTOU fix — PRIMARY mechanism: in-flight barrier.
        // `gate.snapshots_opening()` returns true if any `open_snapshot` call
        // has begun (incremented `active_snapshots_opening`) but not yet
        // completed registration in `active_snapshots`. While this is true,
        // the fast path MUST NOT physically delete ANY version — a reader is
        // mid-registration and its floor version is not yet visible in
        // `active_snapshots`. This closes the race for an UNBOUNDED number
        // of writer cycles: no matter how many writes happen while the reader
        // is stalled, vacuum defers all deletion until the opener completes.
        //
        // A10 TOCTOU fix — SECONDARY mechanism: anchor deferral.
        // The fast path does NOT delete `old_v` in the SAME call — it stores
        // `old_v` as a deferred anchor in the cell's `vacuum_anchor` field and
        // only physically deletes the PREVIOUSLY-deferred anchor (if any).
        // This one-generation slack is an additional safety net.
        //
        // B13 ordering fix: the completion watermark is read BEFORE the
        // registration checks, mirroring `RepoTxGate::min_alive`. A snapshot
        // registering between the two observations is seen by neither: the
        // flags predate its registration while a watermark read after it no
        // longer bounds its floor, so the fast path could delete the anchor
        // that fresh snapshot needs. Read first, `old_v <= watermark`
        // covers every opener the checks below do not see.
        //
        // Invariants:
        //  • old_v == 0 ⇒ append-only (first write), nothing to defer.
        //  • old_v <= watermark, read FIRST ⇒ covers every snapshot whose
        //    floor was read later, plus the registered/in-flight ones caught
        //    by the checks below.
        //  • !snapshots_opening() ⇒ no reader mid-registration (barrier clear).
        //  • !vacuum_needs_scan ⇒ no accumulated versions from snapshot epochs.
        //  • is_current_only() ⇒ max_count == Some(0), no age axis, no min_count
        //    floor — every old version must go (eventually, after deferral).
        //  • scan_floor() >= old_v ⇒ no running scan reads below old_v.
        let watermark = self.inner.gate.completion().watermark();
        #[cfg(test)]
        self.test_vacuum_probe_pause().await;
        let openings_in_flight = self.inner.gate.snapshots_opening();
        let snapshots_empty = self.inner.gate.active_snapshots_empty();
        // A later old_v cannot replace the deferred anchor needed at W.
        // Preserve the cell's anchor and scan until completion catches up.
        if old_v > watermark {
            self.inner.vacuum_needs_scan.store(true, Ordering::Release);
        }
        if policy.is_current_only()
            && snapshots_empty
            && !openings_in_flight
            && old_v <= watermark
            && !self.inner.vacuum_needs_scan.load(Ordering::Acquire)
        {
            if old_v == 0 {
                return Ok(()); // append-only, no prior version
            }
            // A running scan may still need the deferred version: it stays,
            // and the sweep takes it later.
            let pinned = self.inner.gate.scan_floor() < old_v;
            // A10: atomically defer old_v. Since old_v <= W, it replaces the
            // previous anchor for fresh snapshots; the opening barrier also
            // protects readers mid-registration. old_v itself is not deleted.
            let prev_anchor = self.swap_vacuum_anchor(key, old_v);
            if let Some(deferred) = prev_anchor {
                // Only a version this write superseded goes: a deferred
                // anchor >= old_v belongs to a LATER writer whose vacuum
                // has not run yet (out-of-order completion), and removing
                // it with `replaced_by = old_v` would lower the floor.
                if !pinned && deferred < old_v && deferred > 0 {
                    // RV-TX-088DE4B5: one batched transact on the write hot path.
                    self.remove_versions(vec![Doomed {
                        phys: encode_version_key(key, deferred),
                        time: None,
                        // Not before its successor, which `old_v` is at least.
                        replaced_by: old_v,
                        forget: false,
                    }])
                    .await?;
                }
            }
            return Ok(());
        }

        // A10 barrier active: a reader is mid-registration. We can still
        // update the anchor bookkeeping (swap old_v in), but MUST skip the
        // physical deletion of the previously-deferred version — the stalled
        // reader's floor could be that old anchor. The deferred version(s)
        // will accumulate slightly longer until the next vacuum_key call after
        // the in-flight opener clears. This is safe over-retention.
        if policy.is_current_only()
            && snapshots_empty
            && openings_in_flight
            && old_v <= watermark
            && !self.inner.vacuum_needs_scan.load(Ordering::Acquire)
            && old_v != 0
        {
            // Update bookkeeping only — no physical deletes.
            let _ = self.swap_vacuum_anchor(key, old_v);
            return Ok(());
        }

        self.vacuum_scan(key, u64::MAX).await?;
        Ok(())
    }

    /// Note that a write left an older version of `row` behind.
    pub(crate) fn mark_superseded(&self, row: RecordKey) {
        self.look_again(row, self.now_millis().saturating_add(SWEEP_DELAY_MS));
    }

    fn look_again(&self, row: RecordKey, at: u64) {
        let policy = self.retention();
        if policy.max_count.is_none() && policy.max_age_secs.is_none() {
            return; // every version is kept
        }
        match self.inner.superseded.entry_sync(row) {
            scc::hash_map::Entry::Occupied(mut e) => {
                if at < *e.get() {
                    *e.get_mut() = at;
                }
            }
            scc::hash_map::Entry::Vacant(e) => {
                e.insert_entry(at);
            }
        }
    }

    /// The rows whose old versions are due. Each is handed out once; pass it to
    /// [`Self::vacuum_superseded`], which notes it again when a version has to
    /// stay for now. The notes live in memory: after a restart an old version
    /// goes with the next write of its row or with `PurgeHistory`.
    pub fn take_superseded(&self) -> Vec<RecordKey> {
        let now = self.now_millis();
        let mut due = Vec::new();
        self.inner.superseded.retain_sync(|row, at| {
            let is_due = *at <= now;
            if is_due {
                due.push(row.clone());
            }
            !is_due
        });
        due
    }

    /// Drop the old versions of `row` that neither the retention nor a snapshot
    /// keeps.
    ///
    /// Only versions older than one that is already in the history log go: an
    /// undrained successor exists in the journal alone, and a power loss could
    /// take it together with the version it replaced.
    ///
    /// Returns the number of history versions removed.
    ///
    /// cancel-safe: the note of the row is lost, no data is.
    pub async fn vacuum_superseded(&self, row: RecordKey) -> DbResult<usize> {
        let newest = self.current_version(row.as_slice());
        if newest == 0 {
            return Ok(0);
        }
        let soon = self.now_millis().saturating_add(SWEEP_DELAY_MS);
        if newest > self.inner.gate.durable_watermark() {
            self.look_again(row, soon);
            return Ok(0);
        }
        let looked = match self.vacuum_scan(row.as_slice(), newest).await {
            Ok((None, removed)) => self
                .forget_deleted(row.as_slice(), newest)
                .await
                .map(|(at, tombstones)| (at, removed + tombstones)),
            other => other,
        };
        match looked {
            Ok((again, removed)) => {
                if let Some(at) = again {
                    self.look_again(row, at.max(soon));
                }
                Ok(removed)
            }
            Err(error) => {
                self.look_again(row, soon);
                Err(error)
            }
        }
    }

    /// Forget a deleted row: once nothing older is left, no snapshot predates
    /// the removal and the age window has passed, its tombstone and cell go.
    /// Returns when to look again (`None` when there is nothing to wait for)
    /// and the number of versions removed.
    async fn forget_deleted(&self, key: &[u8], newest: u64) -> DbResult<(Option<u64>, usize)> {
        let gone = self
            .inner
            .cells
            .read_sync(key, |_, c| {
                c.removed && c.version == newest && c.reserved_by == 0
            })
            .unwrap_or(false);
        if !gone {
            return Ok((None, 0));
        }
        if newest > self.inner.gate.min_alive() || self.inner.gate.snapshots_opening() {
            return Ok((Some(0), 0));
        }
        let time = self.inner.history.get(ts_key(newest).into()).await.ok();
        if let Some(age) = self.retention().max_age_secs {
            let Some(ts) = time.as_deref().and_then(decode_commit_time) else {
                return Ok((None, 0));
            };
            let until = ts.saturating_add(age.saturating_mul(1000));
            if until >= self.now_millis() {
                return Ok((Some(until.saturating_add(1)), 0));
            }
        }
        let tombstone = encode_version_key(key, newest);
        let mut prefix = BytesMut::with_capacity(key.len() + 1);
        prefix.extend_from_slice(key);
        prefix.put_u8(crate::version_codec::VERSION_SEP);
        let stream = self
            .inner
            .history
            .scan_prefix_stream(prefix.freeze(), MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);
        let mut found = false;
        while let Some(batch) = stream.next().await {
            for (phys, value) in batch? {
                let Some((orig, version)) = decode_version_key(&phys) else {
                    continue;
                };
                if orig != key {
                    continue;
                }
                // Something older (or newer) is there: it stays.
                if version != newest || !value.is_empty() {
                    return Ok((None, 0));
                }
                found = true;
            }
        }
        let mut removed = 0;
        if found {
            // An older version still visible in the overlay must not be
            // exposed by removing the tombstone over it: retry later.
            if self
                .inner
                .overlay
                .newest_visible(key, newest.saturating_sub(1))
                .is_some()
            {
                return Ok((Some(0), 0));
            }
            removed = self
                .remove_versions(vec![Doomed {
                    phys: tombstone,
                    time,
                    replaced_by: 0,
                    forget: true,
                }])
                .await?;
        } else if self.inner.overlay.get(key, newest).is_none() {
            // Nothing durable and nothing undrained: the row is fully
            // gone, drop the cell. Otherwise the overlay still needs it.
            self.forget_cell(key, newest);
        }
        Ok((None, removed))
    }

    /// The commit time of `version`, also while it is not drained yet.
    async fn commit_time_of(&self, version: u64) -> Option<u64> {
        if let Some(ts) = self.inner.pending_ts.read_sync(&version, |_, ts| *ts) {
            return Some(ts);
        }
        self.try_lookup_ts(version).await.ok().flatten()
    }

    /// Drop the cell of a removed row, unless a writer has moved on meanwhile.
    pub(super) fn forget_cell(&self, key: &[u8], removed_at: u64) {
        self.inner
            .cells
            .remove_if_sync(key, |c| c.version == removed_at && c.reserved_by == 0);
    }

    /// Reclaim the versions of `key` below `keep_from` that every cap drops.
    /// Returns the time in millis from which a version kept only for now can
    /// go (`None` when nothing is left to wait for) and the number removed.
    async fn vacuum_scan(&self, key: &[u8], keep_from: u64) -> DbResult<(Option<u64>, usize)> {
        let policy = self.retention();
        let snapshots_empty = self.inner.gate.active_snapshots_empty();
        let mut look_again_at: Option<u64> = None;
        let mut wait_until = |at: u64| {
            look_again_at = Some(look_again_at.map_or(at, |known| known.min(at)));
        };

        // L6: if a snapshot is active, set the flag so the targeted fast path
        // does not fire until a full scan vacuum cleans up accumulated versions.
        if !snapshots_empty {
            self.inner.vacuum_needs_scan.store(true, Ordering::Release);
        }

        let max_count = policy.max_count.map(|m| m as usize);
        let min_count = policy.min_count.unwrap_or(0) as usize;
        // Age cutoff in millis (None = no age cap). Saturating mul in case of
        // an absurd config.
        let age_cutoff_ms: Option<u64> = policy
            .max_age_secs
            .map(|s| s.saturating_mul(1000))
            .map(|ms| self.now_millis().saturating_sub(ms));
        let max_age_ms = policy.max_age_secs.unwrap_or(0).saturating_mul(1000);
        let min_alive = self.inner.gate.min_alive();
        let have_live_snapshot = !self.inner.gate.active_snapshots_empty();

        // Scan this key's history entries (prefix scan on the version-key
        // encoding `key || 0xFF || version_be`). The prefix naturally excludes
        // ts-keys (which start with TS_TAG = 0x00, not the record key).
        let prefix = {
            let mut p = BytesMut::with_capacity(key.len() + 1);
            p.extend_from_slice(key);
            p.put_u8(crate::version_codec::VERSION_SEP);
            p.freeze()
        };
        let stream = self
            .inner
            .history
            .scan_prefix_stream(prefix, MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);

        // Collect (version, physical_key) for all history entries of this key.
        let mut entries: Vec<(u64, Bytes)> = Vec::new();
        while let Some(batch) = stream.next().await {
            for (phys_key, _val) in batch? {
                // RV-TX-1480F306: select by the entry's OWN decoded original
                // key. A sibling key containing `key || 0xFF` prefix-collides;
                // such entries must not be ranked against this key's cur_v
                // and retention guards.
                if let Some((orig, version)) = crate::version_codec::decode_version_key(&phys_key) {
                    if orig != key {
                        continue;
                    }
                    // Boundary: store keys are `RecordKey`; this local entries
                    // vec is `Bytes` (byte-identical conversion).
                    entries.push((version, phys_key.into()));
                }
            }
        }

        // C1: the current version lives in the same log that vacuum scans.
        // It is SACRED — reclaiming it would erase live data.
        let cur_v = self.current_version(key);

        // Sort descending by version (newest first) so `idx` ranks by recency.
        entries.sort_by_key(|b| std::cmp::Reverse(b.0));

        // #2640 — a failed `history.transact` leaves the cell on an attempted
        // version whose keys the compensating cleanup removed, so `keep_from`
        // can name a version absent from the scan; every guard below then
        // drops the last committed value. Floor `keep_from` at the highest
        // version actually present at or below it (entries are sorted
        // descending, so the first match is the newest).
        let keep_from = entries
            .iter()
            .map(|(v, _)| *v)
            .find(|v| *v <= keep_from)
            .unwrap_or(keep_from);

        // The anchor serves explicit snapshots or the completion floor when
        // current is above min_alive, even with no registered snapshots.
        // If already kept by the count window, no extra entry is kept.
        let anchor: Option<u64> = if have_live_snapshot || cur_v > min_alive {
            entries
                .iter()
                .map(|(v, _)| *v)
                .filter(|v| *v < min_alive)
                .max()
        } else {
            None
        };

        // Reclaim logic: `old` holds the versions strictly older than
        // `current` (C1 SACRED — the current version is never reclaimed),
        // newest-first; `idx` ranks them newest-first and the immediate
        // successor of `old[idx]` is `old[idx - 1]` (`current` for
        // `idx == 0`), whose commit time proves the age. A version is
        // reclaimed iff ALL applicable caps drop it:
        //   idx >= min_count                                  (floor keeps newest M)
        //   AND (max_count is None OR idx >= max_count)       (count cap drops it)
        //   AND (age_cutoff is None OR its ts < cutoff)       (age cap drops it;
        //                                                       unknown ts -> keep)
        //   AND version < min_alive                           (sacred snapshot floor)
        //   AND Some(version) != anchor                       (single anchor)
        //
        // #2652 - with an age cap the walk goes oldest-first and STOPS at
        // the first version that has to stay: only a CONTIGUOUS oldest
        // prefix is ever reclaimed. Dropping each version independently by
        // its own successor time can leave interior holes between retained
        // versions (commit times are not monotone in version order), which
        // breaks AS OF reads between the kept moments. The Doomed list is
        // therefore oldest-first too: a sequential backend that applies only
        // a prefix of a failed transact, and the scan-floor retain filter,
        // can then only shorten the prefix — never open a hole. Count-only
        // drops are a prefix by construction (both count knobs rank
        // newest-first); their historical newest-first submit order is
        // restored before removal.
        let mut doomed: Vec<Doomed> = Vec::new();
        // Without a cell the newest stored version is the current one.
        // F2: a failed write leaves the cell on a phantom version whose
        // entries the compensating cleanup removed. Ranking old versions
        // against it shifts each one an index down, so the `min_count`
        // floor below the newest real old version is dropped although the
        // phantom is not an old version at all. Rank against the newest
        // version actually present instead.
        let current = match cur_v {
            0 => entries.first().map_or(0, |(v, _)| *v),
            v => entries
                .iter()
                .map(|(v, _)| *v)
                .find(|entry| *entry <= v)
                .unwrap_or(v),
        };
        let age_enabled = age_cutoff_ms.is_some();
        let old = &entries[entries.partition_point(|(v, _)| *v >= current)..];
        for (idx, (version, phys_key)) in old.iter().enumerate().rev() {
            // The version that replaced this one.
            let replaced_by = if idx == 0 { current } else { old[idx - 1].0 };
            // keep_from bounds the scan from above in version order: entries
            // at or above it are outside the reclaimed range and cannot open
            // a hole below the run.
            if *version >= keep_from {
                continue;
            }
            // (floor) min_count protects the newest M versions unconditionally.
            if idx < min_count {
                if age_enabled {
                    break;
                }
                continue;
            }
            // (count cap) within the count window -> keep.
            if let Some(mc) = max_count {
                if idx < mc {
                    if age_enabled {
                        break;
                    }
                    continue;
                }
            }
            // (age cap) replaced within the window, or at an unknown time
            // -> keep, run ends. STRICT threshold: equality keeps.
            if let Some(cutoff) = age_cutoff_ms {
                match self.commit_time_of(replaced_by).await {
                    Some(t) if t < cutoff => {}
                    Some(t) => {
                        wait_until(t.saturating_add(max_age_ms).saturating_add(1));
                        break;
                    }
                    None => break, // unknown ts -> keep, run ends
                }
            }
            // (sacred floor) pinned by a live snapshot -> keep.
            if *version >= min_alive {
                wait_until(0);
                if age_enabled {
                    break;
                }
                continue;
            }
            // (anchor) the single anchor serving a live snapshot -> keep.
            if Some(*version) == anchor {
                wait_until(0);
                if age_enabled {
                    break;
                }
                continue;
            }
            doomed.push(Doomed {
                phys: phys_key.clone(),
                time: None,
                replaced_by,
                forget: false,
            });
        }
        if !age_enabled {
            // The walk above runs oldest-first, so count-only vacuum pushed
            // oldest-first too; restore its historical newest-first submit
            // order.
            doomed.reverse();
        }
        let removed = self.remove_versions(doomed).await?;

        // L6: do not clear while completion-protected history may remain.
        // The flag is store-wide, so this key catching up is not sufficient:
        // another key may still have versions above W from the same gap.
        if snapshots_empty
            && cur_v <= min_alive
            && self.inner.gate.version_allocation_high_water_mark()
                <= self.inner.gate.completion().watermark()
        {
            self.inner.vacuum_needs_scan.store(false, Ordering::Release);
        }
        Ok((look_again_at, removed))
    }

    /// cancel-safe: NO — Phase 1 scans the history stream; Phase 2
    /// deletes per-key residuals; Phase 3 prunes the version cache.
    /// Cancellation during Phase 2/3 leaves some entries deleted and
    /// others not. GC is idempotent — a later `gc_below` resumes from
    /// current history/cache state — so eventual convergence is fine,
    /// but a single call is not atomic.
    ///
    /// Garbage-collect history entries with version < `min_version`.
    ///
    /// For each original key, keeps the LATEST version that is still
    /// < `min_version` (the "anchor" — needed so `get_at(snapshot)`
    /// can still find it for snapshots between anchor and min_version).
    /// All older versions of that key are removed.
    ///
    /// III.3: also prunes `version_cache`. The eviction threshold is the
    /// gate's `min_alive()` (the minimum of live snapshots and completion W)
    /// — deliberately NOT the `min_version` argument, which only
    /// governs *history* GC and may be set higher than `min_alive` by a
    /// caller (a higher threshold would wrongly evict cache entries that a
    /// still-live snapshot below `min_version` needs to route to history).
    /// See [`Self::prune_version_cache`] for the full visibility argument.
    ///
    /// Returns the number of history entries deleted.
    ///
    /// T1c: ts-keys (`[TS_TAG][version_be]`) are transparently skipped during
    /// the scan — `decode_version_key` returns `None` for them (they're 9
    /// bytes with `TS_TAG = 0x00 != VERSION_SEP`). When a version is deleted,
    /// its `ts_key(version)` is also removed so timestamps don't outlive their
    /// versions.
    pub async fn gc_below(&self, min_version: u64) -> DbResult<usize> {
        // Two scans retain only one anchor version per distinct key; deletion
        // is streamed in fixed-size storage batches, never a per-key history Vec.
        let stream = self.inner.history.iter_stream(MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);

        let mut newest_by_key: TFxMap<Vec<u8>, u64> = TFxMap::default();
        while let Some(batch) = stream.next().await {
            for (phys_key, _value) in batch? {
                if let Some((orig, version)) = decode_version_key(&phys_key) {
                    if version < min_version {
                        newest_by_key
                            .entry(orig.to_vec())
                            .and_modify(|current| *current = (*current).max(version))
                            .or_insert(version);
                    }
                }
            }
        }

        // Bound removal operations to one scan batch. The version anchor map
        // is necessarily O(distinct keys); candidate versions are not retained.
        let mut doomed: Vec<Doomed> = Vec::with_capacity(MAINT_SCAN_BATCH);
        let mut deleted = 0usize;
        let stream = self.inner.history.iter_stream(MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            for (phys_key, _value) in batch? {
                let Some((orig, version)) = decode_version_key(&phys_key) else {
                    continue;
                };
                if version >= min_version
                    || newest_by_key.get(orig) == Some(&version)
                    || self.current_version(orig) == version
                {
                    continue;
                }
                doomed.push(Doomed {
                    replaced_by: newest_by_key.get(orig).copied().unwrap_or(0),
                    phys: phys_key.into(),
                    time: None,
                    forget: false,
                });
                if doomed.len() == MAINT_SCAN_BATCH {
                    deleted += self.remove_versions(std::mem::take(&mut doomed)).await?;
                }
            }
        }
        deleted += self.remove_versions(doomed).await?;

        // Phase 3: prune the in-memory version cache.
        // gate's `min_alive()`, independent of the `min_version` history
        // threshold (see `prune_version_cache` for why).
        self.prune_version_cache().await;

        Ok(deleted)
    }

    /// T4-purge: imperative one-shot history purge by a wall-clock
    /// timestamp predicate.
    ///
    /// Reclaims every archived history version that was replaced strictly
    /// before `cutoff_millis` — the
    /// imperative twin of retention [`vacuum_key`] (§3). Unlike
    /// vacuum, it IGNORES the retention `min_count` / `max_count`
    /// knobs (an explicit user override) but NEVER violates the
    /// SACRED MVCC invariants:
    ///
    /// 1. **ts predicate** — a version is reclaim-eligible ONLY if its
    ///    IMMEDIATE successor in the row has a known commit ts strictly
    ///    below `cutoff_millis`. A successor of unknown or too-recent age
    ///    keeps the version (never purge what you can't prove is old
    ///    enough — a clock set back cannot skip it).
    /// 2. **snapshot floor** — a version `>= min_alive` (pinned by a
    ///    live snapshot) is NEVER reclaimed, regardless of its ts.
    /// 3. **anchor** — the single largest version `< min_alive` per
    ///    key is kept so the oldest live snapshot can still resolve a
    ///    read of a key last-written below `min_alive`.
    ///
    /// Current versions live in `history` (the single log), so an explicit
    /// `cur_v` guard prevents reclaiming them.
    ///
    /// A commit time goes with the last version that uses it. A deleted row of
    /// which only the tombstone is left goes too.
    /// Returns the
    /// number of history version entries deleted.
    pub async fn purge_below_ts(&self, cutoff_millis: u64) -> DbResult<usize> {
        self.purge_below_ts_through(cutoff_millis, u64::MAX).await
    }

    /// `purge_below_ts` with a version ceiling: nothing above `through` is
    /// removed, in either scan (the marker version itself stays reclaimable
    /// by a later uncapped pass). The #2628 caller passes the version it
    /// recorded as the table's purge-through marker, so the reclamation
    /// boundary and the marker can never drift apart when a commit lands
    /// between marker write and removal — the marker always covers at least
    /// what this purge actually deleted.
    pub async fn purge_below_ts_through(
        &self,
        cutoff_millis: u64,
        through: u64,
    ) -> DbResult<usize> {
        // Snapshot once so both scans use the same retention boundary.
        let min_alive = self.inner.gate.min_alive();

        // Phase 1: one bounded pass. ts-keys ([TS_TAG][v_be], 9 bytes) are
        // skipped: decode_version_key returns None for them (separator
        // 0x00 != VERSION_SEP). Per key: the anchor (newest version below
        // the floor) and whether the key has another entry. No timestamps
        // here: a version's age is proven by its IMMEDIATE successor in
        // the second scan, never by a global ts-index that a missing
        // entry or a clock set back would misread.
        let mut anchors: TFxMap<Vec<u8>, (u64, bool, bool, Option<Doomed>)> = TFxMap::default();
        let stream = self.inner.history.iter_stream(MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            // A long purge and a long read share the workers.
            tokio::task::yield_now().await;
            let batch = batch?;
            for (orig, version) in batch.iter().filter_map(|(k, _)| decode_version_key(k)) {
                let floor_v = if version < min_alive { version } else { 0 };
                anchors
                    .entry(orig.to_vec())
                    .and_modify(|(anchor, others, _, _)| {
                        *anchor = (*anchor).max(floor_v);
                        *others = true;
                    })
                    .or_insert((floor_v, false, false, None));
            }
        }

        // Phase 2: ascending over the physical version keys (big-endian
        // versions), so the versions of a key arrive in version order,
        // each batch's commit times in one bounded `get_many`. A purge
        // removes, per row, only a RUN of versions from the oldest one: a
        // version goes when the time of its IMMEDIATE successor is known
        // and strictly below the cutoff, and the run STOPS at the first
        // version that has to stay — no gap is made, so no replacement
        // evidence has to be kept across purges. Even a protected version
        // (current, anchor, at or above the floor) proves its predecessor
        // without being removed itself. A lone tombstone keeps its own
        // eligibility rules. The last version of a key has no successor
        // and is never flushed at the end of the scan.
        let mut deleted = 0usize;
        let mut doomed: Vec<Doomed> = Vec::with_capacity(MAINT_SCAN_BATCH);
        let stream = self.inner.history.iter_stream(MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            tokio::task::yield_now().await;
            let batch = batch?;
            let versions: Vec<(&[u8], u64, bool)> = batch
                .iter()
                .filter_map(|(k, v)| {
                    decode_version_key(k)
                        .filter(|(_, version)| *version <= through)
                        .map(|(orig, version)| (orig, version, v.is_empty()))
                })
                .collect();
            let ts_keys: Vec<RecordKey> =
                versions.iter().map(|(_, v, _)| ts_key(*v).into()).collect();
            let times = self.inner.history.get_many(ts_keys).await?;
            for ((orig, version, empty), time) in versions.into_iter().zip(times) {
                let Some((anchor, others, stopped, pending)) = anchors.get_mut(orig) else {
                    continue;
                };
                // The run for this row already stopped at a version that
                // has to stay: nothing later may go, or a gap would open.
                if *stopped {
                    continue;
                }
                // Discharge the pending candidate against THIS version:
                // only a known successor time strictly below the cutoff
                // proves the candidate's age. An unproven successor stops
                // the run and keeps the candidate.
                if let Some(mut earlier) = pending.take() {
                    if time
                        .as_deref()
                        .and_then(decode_commit_time)
                        .is_some_and(|ts| ts < cutoff_millis)
                    {
                        earlier.replaced_by = version;
                        doomed.push(earlier);
                    } else {
                        *stopped = true;
                    }
                }
                // A deleted row of which only the tombstone is left.
                let dead = empty
                    && version <= min_alive
                    && version <= self.inner.gate.durable_watermark()
                    && !self.inner.gate.snapshots_opening()
                    && !*others
                    && [0, version].contains(&self.current_version(orig))
                    // Removing the tombstone must not expose an older
                    // version still visible in the overlay.
                    && self.inner
                        .overlay
                        .newest_visible(orig, version.saturating_sub(1))
                        .is_none();
                if dead {
                    // Its age counts from the removal of the row, which
                    // the tombstone is.
                    let Some(ts) = time.as_deref().and_then(decode_commit_time) else {
                        continue;
                    };
                    if ts >= cutoff_millis {
                        continue;
                    }
                    doomed.push(Doomed {
                        phys: encode_version_key(orig, version),
                        time,
                        replaced_by: 0,
                        forget: true,
                    });
                } else if !*stopped
                    && version < min_alive
                    && version != *anchor
                    && version != self.current_version(orig)
                {
                    // Ordinary and unprotected: waits for its immediate
                    // successor to prove the cutoff.
                    *pending = Some(Doomed {
                        phys: encode_version_key(orig, version),
                        time,
                        replaced_by: 0,
                        forget: false,
                    });
                } else if !dead {
                    // A protected version has to stay: it authorized its
                    // pending predecessor above, and it ends the run —
                    // nothing after it may go without making a hole.
                    *stopped = true;
                }
                if doomed.len() >= MAINT_SCAN_BATCH {
                    let given = doomed.len();
                    let removed = self.remove_versions(std::mem::take(&mut doomed)).await?;
                    deleted += removed;
                    // A short batch had entries filtered out by a freshly
                    // pinned historical read (remove_versions retains what
                    // the new scan floor needs). The run has stopped
                    // inside this batch — removing anything more would
                    // keep older versions and drop later ones, leaving a
                    // gap in the row's timeline.
                    if removed < given {
                        return Ok(deleted);
                    }
                }
            }
        }
        deleted += self.remove_versions(doomed).await?;

        Ok(deleted)
    }

    /// cancel-safe: yes — a single `scc::HashMap::retain_async`. The map
    /// is only ever pruned to a strict subset of itself; dropping the
    /// future mid-scan leaves some redundant entries un-evicted, which a
    /// later GC reclaims. No partial state can violate correctness.
    ///
    /// III.3: evict `version_cache` entries whose cached version is
    /// `< min_alive`, where `min_alive = gate.min_alive()` (the minimum of
    /// live snapshots and the contiguous completion watermark).
    /// Without this, the cache grows unbounded over the repo's lifetime —
    /// `apply_committed_ops` / `set_versioned` / `delete_versioned` upsert
    /// every touched key and nothing ever removes them.
    ///
    /// MVCC-visibility invariant (why `< min_alive` is safe):
    ///
    /// `get_at(key, snapshot)` reads `cur_v = current_version(key)` and,
    /// if `cur_v <= snapshot`, reads `history` at the version-key directly;
    /// otherwise it range-scans the log for the newest version `<= snapshot`.
    /// The cache entry only matters when it forces the range-scan, i.e.
    /// for snapshots `< cur_v`. Evicting an entry makes `current_version`
    /// return `0`, so every snapshot uses the direct log-lookup path.
    ///
    /// An entry with `cv < min_alive` satisfies `cv < min_alive <= s` for
    /// *every* live snapshot `s` (no snapshot is older than `min_alive`).
    /// Thus `cv <= s` already held for all of them — they were *already*
    /// on the direct path. After eviction `0 <= s` still routes them to the
    /// direct path and the log still holds the key's current version entry,
    /// so the returned value is identical. The only thing forgotten
    /// is the version *number*, and it was needed solely to force a
    /// log range-scan for snapshots below `cv` — none of which exist. Hence
    /// the prune is value-preserving for all live readers.
    ///
    /// Conversely, evicting entries with `cv >= min_alive` would be unsafe:
    /// a live snapshot `s` with `min_alive <= s < cv` legitimately needs the
    /// log range-scan (its visible value is an older log entry); forgetting
    /// `cv` would route it to the direct-read path and return the wrong
    /// (newer) current entry. That is why the threshold is `min_alive` and
    /// not the (possibly larger) `min_version` history-GC argument.
    ///
    /// `retain_sync` keeps entries for which the predicate returns `true`,
    /// so we keep `*v >= min_alive` and drop the rest. A key re-written
    /// after this prune simply re-populates its entry via the next upsert.
    ///
    /// DEADLOCK FIX (#589 root cause): `retain_sync`, NOT `retain_async` —
    /// same reasoning as [`MvccStore::publish_cell`](super::super::MvccStore): the
    /// cells map is read via the SYNCHRONOUS `read_sync` on every hot read
    /// path, which parks the OS thread while a bucket is exclusively locked.
    /// scc's async lock waits are lock-HANDOFF (the releaser grants the
    /// bucket lock to the suspended waiter task), so a `retain_async` task
    /// sitting in tokio's run queue can hold a bucket's writer lock while
    /// every runtime worker parks in `read_sync` on that same bucket — a
    /// whole-runtime deadlock. `retain_sync` holds each bucket lock only
    /// while RUNNING (bounded wait for readers); the full-map synchronous
    /// walk is acceptable here — this is the off-hot-path GC prune.
    pub(crate) async fn prune_version_cache(&self) {
        let min_alive = self.inner.gate.min_alive();
        // A version not yet in history needs its cell: the drain writes older
        // versions of the key first, and one of them would fill an empty cell.
        let durable = self.inner.gate.durable_watermark();
        self.inner.cells.retain_sync(|_key, c| {
            c.version >= min_alive || c.version > durable || c.reserved_by != 0
        });
    }

    /// cancel-safe: NO — delegates to `gc_below`, which is non-cancel-
    /// safe. Idempotent on retry.
    ///
    /// Run GC using the gate's `min_alive()` as the threshold.
    pub async fn gc(&self) -> DbResult<usize> {
        let min = self.inner.gate.min_alive();
        self.gc_below(min).await
    }
}

#[cfg(test)]
impl MvccStore {
    /// Test-only (B13): pause at the top of the fast path while the probe
    /// is armed, so a test can register a snapshot and move the watermark
    /// between the floor observations `vacuum_key` makes.
    pub(crate) async fn test_vacuum_probe_pause(&self) {
        if self.inner.vacuum_probe_armed.load(Ordering::Acquire) {
            self.inner.vacuum_probe_arrived.notify_waiters();
            self.inner.vacuum_probe_resume.notified().await;
        }
    }
}
