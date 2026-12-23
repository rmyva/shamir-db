use bytes::Bytes;
use futures::StreamExt;

use super::super::covering::{decode_record_id_suffix, extract_and_encode};
use shamir_storage::error::{DbError, DbResult};
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;
use shamir_types::core::sort_codec::comparison_ranges;
use shamir_types::record_view::RecordRef;
use shamir_types::types::record_id::RecordId;

impl super::super::inner::SortedIndexManager {
    /// Range lookup: return all record IDs whose indexed value is in
    /// `[start, end]` (both inclusive), sorted ascending and duplicate-free.
    /// `start` / `end` are the already-encoded value bytes (call sites use
    /// `sort_codec::encode_*` to produce them).
    ///
    /// Builds the lower / upper bounds in the physical-key space and
    /// delegates to `Store::iter_range_stream` — on B-tree-backed
    /// stores (sled, redb, fjall, persy, canopy) this seeks straight
    /// to `lower` and stops at `upper`, doing zero wasted work
    /// outside the range. In-memory / cached fall back to
    /// `iter_range_stream`'s default filter wrapper, still correct.
    ///
    /// F-12 (#1079): returns `Vec<RecordId>`, not `BTreeSet<RecordId>` — the
    /// hash family already dropped per-element `BTreeSet::insert` (node
    /// allocation + rebalance on every element) in favor of a flat `Vec`
    /// (see `IndexManager::lookup_by_index`'s doc comment); every caller of
    /// this method immediately re-collected the `BTreeSet` into a `Vec`
    /// anyway (see the removed `read_index_scan.rs` collect), so the
    /// `BTreeSet` was pure overhead on both ends.
    pub async fn lookup_range(
        &self,
        name_interned: u64,
        start_encoded: Option<&[u8]>,
        end_encoded: Option<&[u8]>,
    ) -> DbResult<Vec<RecordId>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        // `None` means a DROP INDEX is currently in its raise→sweep window: the
        // caller MUST NOT read the physical store and MUST fall back (a full
        // table scan). See `crate::reader_drain_gate`'s module doc for the
        // placement invariant: this guard is always the INNERMOST
        // synchronization primitive on the read path.
        let Some(_guard) = self.enter_read(name_interned) else {
            // We don't have the human-readable name available (only name_interned),
            // so use the numeric ID in the error message.
            let index_name = format!("sorted_index_{}", name_interned);
            return Err(DbError::IndexDrainInProgress(index_name));
        };

        let prefix = self.entry_prefix(name_interned);

        // `Vec::push` into one contiguous buffer, then a single
        // `sort_unstable` + `dedup` reproduces the exact sorted,
        // duplicate-free output a `BTreeSet` would have (the scan is only
        // record-id-ordered WITHIN one indexed value's postings, not across
        // the whole range, so the sort is still required).
        let mut out: Vec<RecordId> = Vec::new();
        for (lower, upper) in self.value_ranges(&prefix, start_encoded, end_encoded) {
            let stream =
                self.info_store
                    .iter_range_stream(Some(lower), Some(upper), MAINT_SCAN_BATCH);
            futures::pin_mut!(stream);
            while let Some(batch) = stream.next().await {
                for (k, _) in batch? {
                    if let Some(id) = decode_record_id_suffix(k.as_ref()) {
                        out.push(id);
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Range lookup with physical values: identical to [`lookup_range`] but
    /// returns `(RecordId, Bytes)` pairs (preserving scan order in a
    /// `Vec`, NOT de-duplicating into a `BTreeSet`).  The `Bytes` is the
    /// raw physical_value stored in the index entry — for covering indexes
    /// that is the versioned projection envelope written by
    /// `build_covering_projection`; for non-covering indexes it is empty.
    ///
    /// Used by the index-only read path (slice A3).
    pub async fn lookup_range_with_values(
        &self,
        name_interned: u64,
        start_encoded: Option<&[u8]>,
        end_encoded: Option<&[u8]>,
    ) -> DbResult<Vec<(RecordId, Bytes)>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            // We don't have the human-readable name available (only name_interned),
            // so use the numeric ID in the error message.
            let index_name = format!("sorted_index_{}", name_interned);
            return Err(DbError::IndexDrainInProgress(index_name));
        };

        let prefix = self.entry_prefix(name_interned);
        let mut out: Vec<(RecordId, Bytes)> = Vec::new();
        for (lower, upper) in self.value_ranges(&prefix, start_encoded, end_encoded) {
            let stream =
                self.info_store
                    .iter_range_stream(Some(lower), Some(upper), MAINT_SCAN_BATCH);
            futures::pin_mut!(stream);
            while let Some(batch) = stream.next().await {
                for (k, v) in batch? {
                    if let Some(id) = decode_record_id_suffix(k.as_ref()) {
                        out.push((id, v));
                    }
                }
            }
        }
        Ok(out)
    }

    /// tx-aware variant of [`lookup_range`].
    ///
    /// Phase C (Step 5): records an `IndexRange` predicate dependency
    /// for Serializable txs BEFORE forwarding to the non-tx method.
    /// Zero-overhead: Snapshot / non-tx callers skip the recording
    /// block entirely (single tag-compare on `Option<&TxContext>`).
    pub async fn lookup_range_tx(
        &self,
        table_token: u64,
        name_interned: u64,
        start_encoded: Option<&[u8]>,
        end_encoded: Option<&[u8]>,
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<Vec<RecordId>> {
        if let Some(t) = tx {
            if t.isolation == shamir_tx::IsolationLevel::Serializable {
                let prefix = self.entry_prefix(name_interned);
                // Every range that is read, so a writer of another numeric
                // type is seen.
                for (lower, upper) in self.value_ranges(&prefix, start_encoded, end_encoded) {
                    t.record_predicate_shared(shamir_tx::predicate_set::PredicateDep::IndexRange {
                        table_token,
                        index_id: name_interned,
                        lo: std::ops::Bound::Included(lower),
                        hi: std::ops::Bound::Included(upper),
                    });
                }
            }
        }
        self.lookup_range(name_interned, start_encoded, end_encoded)
            .await
    }

    /// tx-aware variant of [`lookup_min`].
    ///
    /// Phase C (Step 5): records a full-prefix `IndexRange` predicate
    /// dependency (the entire sorted index) for Serializable txs.
    pub async fn lookup_min_tx(
        &self,
        table_token: u64,
        name_interned: u64,
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<Option<RecordId>> {
        if let Some(t) = tx {
            if t.isolation == shamir_tx::IsolationLevel::Serializable {
                let prefix = self.entry_prefix(name_interned);
                let (lower, upper) = self.range_bounds(&prefix, None, None);
                t.record_predicate_shared(shamir_tx::predicate_set::PredicateDep::IndexRange {
                    table_token,
                    index_id: name_interned,
                    lo: std::ops::Bound::Included(lower),
                    hi: std::ops::Bound::Included(upper),
                });
            }
        }
        self.lookup_min(name_interned).await
    }

    /// tx-aware variant of [`lookup_max`].
    ///
    /// Phase C (Step 5): records a full-prefix `IndexRange` predicate
    /// dependency for Serializable txs.
    pub async fn lookup_max_tx(
        &self,
        table_token: u64,
        name_interned: u64,
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<Option<RecordId>> {
        if let Some(t) = tx {
            if t.isolation == shamir_tx::IsolationLevel::Serializable {
                let prefix = self.entry_prefix(name_interned);
                let (lower, upper) = self.range_bounds(&prefix, None, None);
                t.record_predicate_shared(shamir_tx::predicate_set::PredicateDep::IndexRange {
                    table_token,
                    index_id: name_interned,
                    lo: std::ops::Bound::Included(lower),
                    hi: std::ops::Bound::Included(upper),
                });
            }
        }
        self.lookup_max(name_interned).await
    }

    /// tx-aware variant of [`lookup_last_k`].
    ///
    /// Phase C (Step 5): records a full-prefix `IndexRange` predicate
    /// dependency for Serializable txs. The interval does not depend on
    /// `k` — every entry the scan could reach is in the full-prefix range.
    pub async fn lookup_last_k_tx(
        &self,
        table_token: u64,
        name_interned: u64,
        k: usize,
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<Vec<RecordId>> {
        if let Some(t) = tx {
            if t.isolation == shamir_tx::IsolationLevel::Serializable {
                let prefix = self.entry_prefix(name_interned);
                let (lower, upper) = self.range_bounds(&prefix, None, None);
                t.record_predicate_shared(shamir_tx::predicate_set::PredicateDep::IndexRange {
                    table_token,
                    index_id: name_interned,
                    lo: std::ops::Bound::Included(lower),
                    hi: std::ops::Bound::Included(upper),
                });
            }
        }
        self.lookup_last_k(name_interned, k).await
    }

    /// tx-aware variant of [`lookup_first_k`].
    ///
    /// Phase C (Step 5): records a full-prefix `IndexRange` predicate
    /// dependency for Serializable txs.
    pub async fn lookup_first_k_tx(
        &self,
        table_token: u64,
        name_interned: u64,
        k: usize,
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<Vec<RecordId>> {
        if let Some(t) = tx {
            if t.isolation == shamir_tx::IsolationLevel::Serializable {
                let prefix = self.entry_prefix(name_interned);
                let (lower, upper) = self.range_bounds(&prefix, None, None);
                t.record_predicate_shared(shamir_tx::predicate_set::PredicateDep::IndexRange {
                    table_token,
                    index_id: name_interned,
                    lo: std::ops::Bound::Included(lower),
                    hi: std::ops::Bound::Included(upper),
                });
            }
        }
        self.lookup_first_k(name_interned, k).await
    }

    /// The physical key ranges holding the values a comparison with these
    /// encoded bounds matches.
    fn value_ranges(
        &self,
        prefix: &Bytes,
        start_encoded: Option<&[u8]>,
        end_encoded: Option<&[u8]>,
    ) -> Vec<(Bytes, Bytes)> {
        if start_encoded.is_none() && end_encoded.is_none() {
            return vec![self.range_bounds(prefix, None, None)];
        }
        comparison_ranges(start_encoded, end_encoded)
            .iter()
            .map(|(low, high)| self.range_bounds(prefix, Some(low), Some(high)))
            .collect()
    }

    // ----- internals --------------------------------------------------------

    /// Count of entries currently in the sorted index — used by the
    /// doctor's verify pass. O(K) where K is the entry count.
    pub async fn entry_count(&self, name_interned: u64) -> DbResult<u64> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        // `None` means a DROP INDEX is currently in its raise→sweep window:
        // the caller must report an error (fall back to full scan or similar).
        let Some(_guard) = self.reader_gate.enter() else {
            // We don't have the human-readable name available (only name_interned),
            // so use the numeric ID in the error message.
            let index_name = format!("sorted_index_{}", name_interned);
            return Err(DbError::IndexDrainInProgress(index_name));
        };

        let prefix = self.entry_prefix(name_interned);
        let mut count: u64 = 0;
        let stream = self.info_store.scan_prefix_stream(prefix, 1024);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            count += batch?.len() as u64;
        }
        Ok(count)
    }

    /// True iff `record` carries a value at `field_path` that the
    /// sort codec can encode (i.e. an entry for this record *should*
    /// exist in a sorted index keyed on this path).
    pub fn has_indexable_value(record: &(impl RecordRef + ?Sized), field_path: &[u64]) -> bool {
        matches!(extract_and_encode(record, field_path), Ok(Some(_)))
    }
}
