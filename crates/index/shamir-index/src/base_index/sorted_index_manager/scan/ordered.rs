//! Walks of the sorted index in value order: `ORDER BY`, keyset seek, min
//! and max. Integers and floats sit under different tags, so their segments
//! are merged by number.

use std::cmp::Ordering;
use std::collections::VecDeque;

use bytes::Bytes;
use futures::{Stream, StreamExt};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;
use shamir_types::core::sort_codec::{
    compare_keys, comparison_ranges, family_segments, is_null, is_number, is_number_tag,
    ordered_segments,
};
use shamir_types::record_view::RecordRef;
use shamir_types::types::record_id::RecordId;

use super::super::covering::{
    decode_record_id_suffix, extract_and_encode, key_value_slice, skip_boundary_row,
};
use super::super::inner::SortedIndexManager;

/// Where a walk starts and which entries it has already answered.
struct Position<'a> {
    value_start: usize,
    forward: bool,
    seek: Option<&'a [u8]>,
    after_id: Option<&'a RecordId>,
    after_key: Option<&'a [u8]>,
    /// Null postings are not part of the walk.
    skip_null: bool,
}

impl Position<'_> {
    fn value_of<'k>(&self, key: &'k [u8]) -> &'k [u8] {
        key_value_slice(key, self.value_start)
    }

    /// Order in which the walk gives two physical keys: equal values by
    /// record id in the walk's direction, as a scan's ORDER BY gives them.
    fn order(&self, a: &[u8], b: &[u8]) -> Ordering {
        let mut value = compare_keys(self.value_of(a), self.value_of(b));
        if !self.forward {
            value = value.reverse();
        }
        let mut id = decode_record_id_suffix(a).cmp(&decode_record_id_suffix(b));
        if !self.forward {
            id = id.reverse();
        }
        value.then(id)
    }

    fn admits(&self, key: &[u8]) -> bool {
        if self
            .after_key
            .is_some_and(|after| self.order(key, after) != Ordering::Greater)
        {
            return false;
        }
        let Some(seek) = self.seek else {
            return true;
        };
        match compare_keys(self.value_of(key), seek) {
            Ordering::Equal => !skip_boundary_row(key, self.after_id, self.forward),
            order => (order == Ordering::Greater) == self.forward,
        }
    }

    /// The encoded value the walk has reached.
    fn value(&self) -> Option<&[u8]> {
        self.after_key.map(|key| self.value_of(key)).or(self.seek)
    }

    /// Cut a segment `[floor, ceil)` down to what is not behind the walk.
    fn narrow(&self, mut floor: Vec<u8>, mut ceil: Vec<u8>) -> Option<(Vec<u8>, Vec<u8>)> {
        let Some(value) = self.value() else {
            return Some((floor, ceil));
        };
        // `floor` of a numeric segment starts with a number's tag.
        let numeric_segment = floor.first().is_some_and(|&tag| is_number_tag(tag));
        if numeric_segment && is_number(value) {
            if self.forward {
                let ranges = comparison_ranges(Some(value), None);
                let (low, _) = ranges
                    .into_iter()
                    .find(|(low, high)| *low < ceil && *high >= floor)?;
                floor = floor.max(low);
            } else {
                let ranges = comparison_ranges(None, Some(value));
                let (_, mut high) = ranges
                    .into_iter()
                    .rev()
                    .find(|(low, high)| *low < ceil && *high >= floor)?;
                // Past every record id stored under the bound itself.
                high.extend_from_slice(&[0xFF; 16]);
                ceil = ceil.min(high);
            }
        } else if self.forward {
            floor = floor.max(value.to_vec());
        } else {
            let mut high = value.to_vec();
            high.extend_from_slice(&[0xFF; 16]);
            ceil = ceil.min(high);
        }
        (floor < ceil).then_some((floor, ceil))
    }
}

/// One segment's stream with the admitted keys of its current batch.
struct Segment<S> {
    stream: S,
    ready: VecDeque<RecordKey>,
}

impl<S> Segment<S>
where
    S: Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Unpin,
{
    async fn fill(&mut self, position: &Position<'_>) -> DbResult<()> {
        while self.ready.is_empty() {
            let Some(batch) = self.stream.next().await else {
                break;
            };
            self.ready.extend(
                batch?
                    .into_iter()
                    .map(|(key, _)| key)
                    .filter(|key| position.admits(key.as_ref())),
            );
        }
        Ok(())
    }
}

impl SortedIndexManager {
    /// Up to `k` entries in value order from `position`, and the last key
    /// when the walk stopped there.
    async fn walk(
        &self,
        name_interned: u64,
        k: usize,
        position: Position<'_>,
    ) -> DbResult<(Vec<RecordId>, Option<Bytes>)> {
        let mut out = Vec::new();
        if k == 0 {
            return Ok((out, None));
        }
        out.reserve(k.min(MAINT_SCAN_BATCH));
        let prefix = self.entry_prefix(name_interned);
        let physical = |value: &[u8]| Bytes::from([prefix.as_ref(), value].concat());
        let batch = k.min(MAINT_SCAN_BATCH);
        let mut groups = ordered_segments();
        if !position.forward {
            groups.reverse();
        }
        for group in groups {
            let mut segments = Vec::with_capacity(group.len());
            for (mut floor, ceil) in group {
                if position.skip_null && floor.is_empty() {
                    // Start after the null segment.
                    floor.clone_from(&family_segments()[0].1);
                }
                let Some((floor, ceil)) = position.narrow(floor, ceil) else {
                    continue;
                };
                // No entry key equals `ceil`: each one carries a record id.
                let (lower, upper) = (Some(physical(&floor)), Some(physical(&ceil)));
                let stream = if position.forward {
                    self.info_store.iter_range_stream(lower, upper, batch)
                } else {
                    self.info_store
                        .iter_range_stream_reverse(lower, upper, batch)
                };
                segments.push(Segment {
                    stream,
                    ready: VecDeque::new(),
                });
            }
            loop {
                for segment in &mut segments {
                    segment.fill(&position).await?;
                }
                let mut next: Option<(usize, &[u8])> = None;
                for (at, segment) in segments.iter().enumerate() {
                    let Some(key) = segment.ready.front().map(|key| key.as_ref()) else {
                        continue;
                    };
                    let wins = next.is_none_or(|(_, best)| position.order(key, best).is_lt());
                    if wins {
                        next = Some((at, key));
                    }
                }
                let Some((at, _)) = next else {
                    break;
                };
                let Some(key) = segments[at].ready.pop_front() else {
                    break;
                };
                if let Some(cursor) = emit(&mut out, &key, k) {
                    return Ok((out, Some(cursor)));
                }
            }
        }
        Ok((out, None))
    }

    /// Walk the whole index from one end.
    async fn walk_from_end(
        &self,
        name_interned: u64,
        k: usize,
        forward: bool,
    ) -> DbResult<Vec<RecordId>> {
        let position = Position {
            value_start: self.entry_prefix(name_interned).len(),
            forward,
            seek: None,
            after_id: None,
            after_key: None,
            skip_null: false,
        };
        Ok(self.walk(name_interned, k, position).await?.0)
    }

    /// Min lookup — the first record in value order.
    pub async fn lookup_min(&self, name_interned: u64) -> DbResult<Option<RecordId>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let ids = self.walk_from_end(name_interned, 1, true).await?;
        Ok(ids.first().copied())
    }

    /// Max lookup — the last record in value order.
    pub async fn lookup_max(&self, name_interned: u64) -> DbResult<Option<RecordId>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let ids = self.walk_from_end(name_interned, 1, false).await?;
        Ok(ids.first().copied())
    }

    /// First K record ids in value-ascending order.
    pub async fn lookup_first_k(&self, name_interned: u64, k: usize) -> DbResult<Vec<RecordId>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        self.walk_from_end(name_interned, k, true).await
    }

    /// Last K record ids, in value-descending order.
    pub async fn lookup_last_k(&self, name_interned: u64, k: usize) -> DbResult<Vec<RecordId>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        self.walk_from_end(name_interned, k, false).await
    }

    /// Keyset-seek helper: the first `k` record ids beyond `seek_encoded` in
    /// value order, excluding the entries whose value equals it.
    pub async fn lookup_range_first_k(
        &self,
        name_interned: u64,
        seek_encoded: &[u8],
        k: usize,
        forward: bool,
    ) -> DbResult<Vec<RecordId>> {
        let (ids, _cursor) = self
            .lookup_range_first_k_page(name_interned, seek_encoded, None, None, k, forward)
            .await?;
        Ok(ids)
    }

    /// Continuation-aware sibling of [`Self::lookup_range_first_k`].
    ///
    /// Returns up to `k` record ids in ORDER BY direction, and
    /// `Some(last_physical_key)` when the walk stopped at `k` (there may be
    /// more), `None` when it ran out.
    ///
    /// * `after_key` — `None` on the first page, else the previous cursor:
    ///   the walk resumes strictly after it (ASC) / before it (DESC).
    /// * `after_id` — the record-id tie-breaker (#537). `None` skips every
    ///   row whose value equals the seek value; `Some(id)` skips only those
    ///   not strictly past `id`. Pass the same value on every continuation.
    pub async fn lookup_range_first_k_page(
        &self,
        name_interned: u64,
        seek_encoded: &[u8],
        after_key: Option<&[u8]>,
        after_id: Option<&RecordId>,
        k: usize,
        forward: bool,
    ) -> DbResult<(Vec<RecordId>, Option<Bytes>)> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let position = Position {
            value_start: self.entry_prefix(name_interned).len(),
            forward,
            seek: Some(seek_encoded),
            after_id,
            after_key,
            // Nulls are not values past a value: the caller places them.
            skip_null: !is_null(seek_encoded),
        };
        self.walk(name_interned, k, position).await
    }

    /// Up to `k` entries in the order a scan's ORDER BY gives the non-null
    /// values: by value, equal values by record id, both in the walk's
    /// direction. `seek` is optional; `after_id`, `after_key` and the
    /// returned cursor are as in [`Self::lookup_range_first_k_page`].
    pub async fn lookup_page_in_scan_order(
        &self,
        name_interned: u64,
        seek: Option<&[u8]>,
        after_id: Option<&RecordId>,
        after_key: Option<&[u8]>,
        k: usize,
        forward: bool,
    ) -> DbResult<(Vec<RecordId>, Option<Bytes>)> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let position = Position {
            value_start: self.entry_prefix(name_interned).len(),
            forward,
            seek,
            after_id,
            after_key,
            skip_null: true,
        };
        self.walk(name_interned, k, position).await
    }

    /// The record a scan's `min` (`forward`) or `max` keeps: the first one with
    /// the extreme non-null value, equal values by ascending record id.
    pub async fn lookup_extreme(
        &self,
        name_interned: u64,
        forward: bool,
    ) -> DbResult<Option<(RecordId, Vec<u8>)>> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let value_start = self.entry_prefix(name_interned).len();
        let from_end = Position {
            value_start,
            forward,
            seek: None,
            after_id: None,
            after_key: None,
            skip_null: true,
        };
        let (ids, last_key) = self.walk(name_interned, 1, from_end).await?;
        let Some(key) = last_key else {
            return Ok(None);
        };
        let value = key_value_slice(key.as_ref(), value_start).to_vec();
        if forward {
            return Ok(ids.first().map(|id| (*id, value)));
        }
        // Back to the first record of the greatest value; no id is all zeros.
        let from_value = Position {
            value_start,
            forward: true,
            seek: Some(key_value_slice(key.as_ref(), value_start)),
            after_id: Some(&RecordId([0; 16])),
            after_key: None,
            skip_null: true,
        };
        let (first, _) = self.walk(name_interned, 1, from_value).await?;
        Ok(first.first().or(ids.first()).map(|id| (*id, value)))
    }

    /// Whether `record` holds the indexed `value` at `field_path`.
    pub fn holds_value(
        &self,
        record: &(impl RecordRef + ?Sized),
        field_path: &[u64],
        value: &[u8],
    ) -> DbResult<bool> {
        Ok(extract_and_encode(record, field_path)?.as_deref() == Some(value))
    }

    /// Which families the index holds: null, boolean, number, text, bytes.
    pub async fn families(&self, name_interned: u64) -> DbResult<[bool; 5]> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let mut found = [false; 5];
        for (found, segment) in found.iter_mut().zip(family_segments()) {
            *found = self.holds_segment(name_interned, segment).await?;
        }
        Ok(found)
    }

    /// Whether the index holds a byte value.
    pub async fn holds_bytes(&self, name_interned: u64) -> DbResult<bool> {
        // P0-3a (#1037): acquire the reader-drain guard as the FIRST statement.
        let Some(_guard) = self.enter_read(name_interned) else {
            return Err(drain_error(name_interned));
        };
        let [.., bytes] = family_segments();
        self.holds_segment(name_interned, bytes).await
    }

    async fn holds_segment(
        &self,
        name_interned: u64,
        (floor, ceil): (Vec<u8>, Vec<u8>),
    ) -> DbResult<bool> {
        let prefix = self.entry_prefix(name_interned);
        let lower = Bytes::from([prefix.as_ref(), &floor].concat());
        let upper = Bytes::from([prefix.as_ref(), &ceil].concat());
        let stream = self
            .info_store
            .iter_range_stream(Some(lower), Some(upper), 1);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            if !batch?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Take one entry; the cursor once `k` are taken.
fn emit(out: &mut Vec<RecordId>, key: &RecordKey, k: usize) -> Option<Bytes> {
    out.push(decode_record_id_suffix(key.as_ref())?);
    (out.len() == k).then(|| Bytes::copy_from_slice(key.as_ref()))
}

/// We only have the numeric id here, so the error names it.
fn drain_error(name_interned: u64) -> DbError {
    DbError::IndexDrainInProgress(format!("sorted_index_{name_interned}"))
}
