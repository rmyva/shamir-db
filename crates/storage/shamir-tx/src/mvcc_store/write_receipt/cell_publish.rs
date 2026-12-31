//! Publication of committed writes into the record cells and the overlay:
//! the synchronous halves of [`MvccStore`]'s publish paths.

use bytes::Bytes;
use shamir_storage::types::{KvOp, RecordKey};

use super::super::{MvccStore, RecordCell};

impl MvccStore {
    /// Synchronous body of [`publish_cell`]. Same max-monotonic cell
    /// semantics; no `.await`, no I/O — callable from the synchronous
    /// PUBLISH half of the publication split. `removed` says the version is a
    /// tombstone. Returns version and `removed` of the cell this call replaced,
    /// for [`take_back_cell`](Self::take_back_cell).
    /// `pub(in crate::mvcc_store)` so sibling modules of `write_receipt`
    /// (e.g. `mvcc_history`) can call it, matching the old scope.
    pub(in crate::mvcc_store) fn publish_cell_sync(
        &self,
        key: RecordKey,
        version: u64,
        removed: bool,
    ) -> Option<(u64, bool)> {
        let row = key.clone();
        let (replaced, has_older) = match self.inner.cells.entry_sync(key) {
            scc::hash_map::Entry::Occupied(mut e) => {
                let cell = e.get_mut();
                let known = cell.version;
                let mut replaced = None;
                if version > known {
                    replaced = Some((known, cell.removed));
                    cell.version = version;
                    cell.removed = removed;
                    cell.overtook = false;
                } else if version < known {
                    cell.overtook = true;
                }
                (replaced, known > 0 && known != version)
            }
            scc::hash_map::Entry::Vacant(e) => {
                e.insert_entry(RecordCell {
                    version,
                    vacuum_anchor: 0,
                    reserved_by: 0,
                    removed,
                    overtook: false,
                });
                (None, removed)
            }
        };
        if has_older {
            self.mark_superseded(row);
        }
        replaced
    }

    /// Put the cell back after a write whose append failed and was cleaned up:
    /// a cell on a version nobody wrote refuses every transaction that read the
    /// row before it. `replaced` is what
    /// [`publish_cell_sync`](Self::publish_cell_sync) returned.
    ///
    /// For a writer that holds the row alone. The drain can still replay an
    /// older commit of the row meanwhile; a cell below that one would hide it,
    /// so the cell stays then, as it does after a newer version. A version too
    /// high only costs a conflict: a read that misses it falls back.
    pub(in crate::mvcc_store) fn take_back_cell(
        &self,
        key: RecordKey,
        attempted: u64,
        replaced: Option<(u64, bool)>,
    ) {
        let scc::hash_map::Entry::Occupied(mut e) = self.inner.cells.entry_sync(key) else {
            return;
        };
        let cell = e.get_mut();
        if cell.version != attempted || cell.overtook {
            return;
        }
        match replaced {
            Some((version, removed)) => {
                cell.version = version;
                cell.removed = removed;
                // What stood below this one is forgotten.
                cell.overtook = true;
            }
            // The version was not known before: it is unknown again.
            None if cell.reserved_by == 0 => {
                let _ = e.remove_entry();
            }
            None => {
                cell.version = 0;
                cell.removed = false;
            }
        }
    }

    /// D2 P1d-2b — ACK-path visible half. Populate ONLY the in-memory
    /// visibility state for a committed batch: the versioned overlay (the sole
    /// RAM copy of the value until the drainer writes history) and the per-key
    /// cell (`publish_cell`), then advance the reader-visible floor. Writes NO
    /// history and records NO ts — those are the drainer's job
    /// ([`write_committed_to_history`]).
    ///
    /// Synchronous (no `.await` on storage): the overlay + cell are lock-free
    /// in-memory structures, so this is the cheap ack-path the cutover moves
    /// the expensive `history.transact` OFF of. Called by `apply_data_batch`
    /// (commit Phase 5a) after the WAL entry is durable.
    ///
    /// Invariant: the overlay MUST hold the value before any reader can observe
    /// `commit_version` (cell bumped / floor advanced). Insert order below —
    /// overlay BEFORE cell BEFORE floor — guarantees no window where the cell
    /// reports `commit_version` while the overlay is empty AND history has not
    /// yet been drained.
    pub fn apply_committed_visible(&self, ops: &[KvOp], commit_version: u64) {
        self.apply_committed_visible_since(ops, commit_version, u64::MAX);
    }

    /// [`apply_committed_visible`](Self::apply_committed_visible) for the
    /// commit of a transaction that read at `snapshot_version`. Returns the
    /// number of records its count delta is short, because another commit
    /// removed them or overtook their removal meanwhile.
    pub fn apply_committed_visible_since(
        &self,
        ops: &[KvOp],
        commit_version: u64,
        snapshot_version: u64,
    ) -> u64 {
        // D2 P1d-2b: capture the COMMIT-TIME wall clock for this version now,
        // so the drainer (which writes the durable ts arbitrarily later) stamps
        // history with commit time, NOT drain time. `now_millis()` honours the
        // test clock (`set_test_now`) and the real `SystemTime` alike. Stored
        // once per commit_version (all ops share it); reclaimed by
        // `gc_overlay_to` once the version is durable (A14: the drain paths
        // READ this non-destructively, so they no longer remove it here).
        let _ = self
            .inner
            .pending_ts
            .insert_sync(commit_version, self.now_millis());

        // Populate the overlay with the same bytes that the drainer persists
        // to history: values for Set operations and empty tombstones for Remove.
        for op in ops {
            match op {
                // KvOp keys and the overlay are both `RecordKey`-keyed
                // (task #532) — clone straight through, no conversion.
                KvOp::Set(k, v) => self
                    .inner
                    .overlay
                    .insert(k.clone(), commit_version, v.clone()),
                KvOp::Remove(k) => {
                    self.inner
                        .overlay
                        .insert(k.clone(), commit_version, Bytes::new())
                }
            }
        }

        // Update the in-memory cell for every touched key. This loop calls
        // the synchronous `finalize_reservation` (CRIT-2: synchronous scc
        // `entry` modify-or-insert — detailed in the S2 note below), which
        // atomically publishes `version = commit_version` and clears the
        // reservation. After this, readers at `>= commit_version` resolve
        // the value from the overlay.
        //
        // SSI fix S2 — FINALIZE the cell-reservation here instead of a plain
        // `publish_cell_sync`. `finalize_reservation` sets `version =
        // commit_version` AND clears `reserved_by` in one atomic `entry`, a
        // STRICT SUPERSET of `publish_cell_sync` (which only set `version`).
        // On a cell that was never claimed (`reserved_by == 0` — the Snapshot /
        // Pessimistic / recovery / drainer paths, which do not run the S2 claim)
        // the `reserved_by = 0` write is a no-op, so the effect is byte-identical
        // to the old `publish_cell_sync`. On the Serializable claim path it
        // releases the winning committer's reservation at the exact instant its
        // version becomes visible — the publish-time half of the "claim decides
        // who won" inversion.
        let mut uncounted = 0;
        for op in ops {
            let (key, removes) = match op {
                KvOp::Set(k, _) => (k.clone(), false),
                KvOp::Remove(k) => (k.clone(), true),
            };
            // finalize_reservation is synchronous (scc `entry`, no I/O) — the
            // ack-path stays off `.await` (same rationale as the prior
            // publish_cell_sync).
            // KvOp keys and the reservation / cell map are both `RecordKey`-
            // keyed (task #532) — pass straight through, no conversion.
            if self.finalize_reservation(key, commit_version, removes, snapshot_version) {
                uncounted += 1;
            }
        }

        // R3: advance the reader-visible floor so subsequent `get_current` /
        // `current_stream` see the materialized version. In the tx commit path
        // the caller (`commit_tx`) ALSO publishes via the watermark; this
        // monotonic fetch_max is safe to call redundantly.
        self.inner.gate.raise_published(commit_version);
        uncounted
    }
}
