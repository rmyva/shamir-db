//! ORDER BY execution: QueryValue-native path.

use std::collections::BinaryHeap;

use num_bigint::BigInt;
use rust_decimal::Decimal;
use smallvec::SmallVec;

use crate::query::filter::numeric_cmp::cmp_i64_f64;
use crate::query::read::{
    exec, NullsOrder, OrderBy, OrderByItem, OrderDirection, ReadQuery, Select,
};
use shamir_query_types::read::{FieldTarget, IdPath, SelectItem};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::{cmp_big_f64, RecordRef, RecordView};
use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

pub const PREALLOC_CAP: usize = 1024;

// ============================================================================
// QueryValue-based ORDER BY
// ============================================================================

/// Sort `QueryValue` rows by ORDER BY items.
///
/// Uses the canonical-key approach: sort keys are extracted to match the
/// semantics of the pre-J1 ORDER BY exactly — in particular `Dec` values are
/// compared numerically (via a dedicated `Dec` sort-key variant), as are `Big`
/// values. Values of different kinds order by kind (see `kind_rank`).
pub fn apply_order_by_qv(
    records: &mut Vec<QueryValue>,
    order_by: &OrderBy,
    interner: &Interner,
    slot_keys: &TMap<u64, String>,
) {
    apply_order_by_qv_with_overlay(records, order_by, interner, None, slot_keys);
}

/// [`apply_order_by_qv`] with an overlay-aware field resolver: overlay-only
/// (transaction-local, unpublished) field ids (`>= OVERLAY_ID_BASE`) resolve
/// through `overlay` instead of the base interner — never by publishing a
/// new base-interner entry.
pub fn apply_order_by_qv_with_overlay(
    records: &mut Vec<QueryValue>,
    order_by: &OrderBy,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
) {
    if let Some(idx) =
        qv_sort_permutation(records, order_by, interner, overlay, slot_keys, None, None)
    {
        apply_permutation(records, &idx);
    }
}

/// ORDER BY keys read from the stored row; `None` where it has no value at
/// the item's path, so the projected row answers.
pub struct StoredKeys(SmallVec<[Option<QvSortKey>; 4]>);

/// The items of `query`'s ORDER BY when a plain row's projection may not carry
/// every source field they name.
pub fn stored_order_items(query: &ReadQuery) -> Option<&[OrderByItem]> {
    let order_by = query.order_by.as_ref()?;
    if query.group_by.is_some() || exec::has_aggregates(&query.select) {
        return None;
    }
    let omitted = |item: &OrderByItem| match &item.field {
        FieldTarget::Source(path) => !selects_source(&query.select, path),
        _ => false,
    };
    order_by
        .items
        .iter()
        .any(omitted)
        .then_some(order_by.items.as_slice())
}

/// Whether the projected row holds `path` under the path itself.
fn selects_source(select: &Select, path: &IdPath) -> bool {
    select.items.iter().any(|item| match item {
        SelectItem::All => true,
        SelectItem::Field {
            path: FieldTarget::Source(selected),
            ..
        } => path.segments().len() == 1 && selected == path,
        _ => false,
    })
}

/// [`StoredKeys`] of one stored row.
pub fn stored_order_keys(record: &(impl RecordRef + ?Sized), items: &[OrderByItem]) -> StoredKeys {
    StoredKeys(
        items
            .iter()
            .map(|item| match &item.field {
                FieldTarget::Source(path) => {
                    let keys: SmallVec<[InternerKey; 4]> = path
                        .segments()
                        .iter()
                        .map(|id| InternerKey::new(id.get()))
                        .collect();
                    record.materialize_at(&keys).map(QvSortKey::from_inner)
                }
                _ => None,
            })
            .collect(),
    )
}

/// [`stored_order_keys`] of a row still in its stored bytes.
pub fn stored_order_keys_from_bytes(bytes: &[u8], items: &[OrderByItem]) -> StoredKeys {
    match RecordView::new(bytes) {
        Ok(view) => stored_order_keys(&view, items),
        Err(_) => match InnerValue::from_bytes(bytes) {
            Ok(record) => stored_order_keys(&record, items),
            Err(_) => StoredKeys(SmallVec::new()),
        },
    }
}

/// Sort projected rows by keys taken from their stored rows: `stored[i]`
/// belongs to `records[i]`, and `ids`, when given, moves with them and orders
/// equal keys.
pub fn apply_order_by_qv_stored(
    records: &mut Vec<QueryValue>,
    ids: Option<&mut Vec<RecordId>>,
    stored: &[StoredKeys],
    order_by: &OrderBy,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
) {
    debug_assert_eq!(records.len(), stored.len());
    if let Some(idx) = qv_sort_permutation(
        records,
        order_by,
        interner,
        overlay,
        slot_keys,
        Some(stored),
        ids.as_ref().map(|ids| ids.as_slice()),
    ) {
        apply_permutation(records, &idx);
        if let Some(ids) = ids {
            apply_permutation(ids, &idx);
        }
    }
}

/// Like [`apply_order_by_qv`] but applies the IDENTICAL permutation to a
/// companion `RecordId` vector in lockstep, so `ids[i]` stays aligned with
/// `records[i]` after the sort.
///
/// **Invariant:** `records.len() == ids.len()` — the caller (which built both
/// vectors in lockstep during the scan loop) guarantees this; a
/// `debug_assert!` guards it.
///
/// Used by the plain-ORDER BY + `with_version` read path: a plain sort
/// reorders rows but does not collapse row identity (unlike GROUP BY /
/// aggregates / DISTINCT), so each surviving output row still maps 1:1 to
/// exactly one source row whose `RecordId` — and therefore whose MVCC version
/// — is well-defined. Carrying the ids through the sort lets the per-record
/// `versions` array be rebuilt from the repositioned ids.
pub fn apply_order_by_qv_with_ids(
    records: &mut Vec<QueryValue>,
    ids: &mut Vec<RecordId>,
    order_by: &OrderBy,
    interner: &Interner,
    slot_keys: &TMap<u64, String>,
) {
    apply_order_by_qv_with_ids_with_overlay(records, ids, order_by, interner, None, slot_keys);
}

/// [`apply_order_by_qv_with_ids`] with an overlay-aware field resolver (see
/// [`apply_order_by_qv_with_overlay`]).
pub fn apply_order_by_qv_with_ids_with_overlay(
    records: &mut Vec<QueryValue>,
    ids: &mut Vec<RecordId>,
    order_by: &OrderBy,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
) {
    debug_assert_eq!(
        records.len(),
        ids.len(),
        "apply_order_by_qv_with_ids: records and ids must have the same length (caller invariant)"
    );
    if let Some(idx) = qv_sort_permutation(
        records,
        order_by,
        interner,
        overlay,
        slot_keys,
        None,
        Some(ids),
    ) {
        apply_permutation(records, &idx);
        apply_permutation(ids, &idx);
    }
}

/// Compute the ORDER BY sort permutation for `records` as an index array
/// (Phase 1: pre-resolve keys, Phase 2: sort the index array by those keys).
///
/// Returns `None` when no sort is needed (empty ORDER BY or ≤1 record) so
/// callers can treat it as a no-op without re-checking those conditions. Both
/// `apply_order_by_qv` and `apply_order_by_qv_with_ids` share this so the key
/// resolution / comparison logic is written once.
fn qv_sort_permutation(
    records: &[QueryValue],
    order_by: &OrderBy,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
    stored: Option<&[StoredKeys]>,
    ids: Option<&[RecordId]>,
) -> Option<Vec<usize>> {
    let items = sort_items(records.len(), order_by, slot_keys, ids.is_some())?;

    // Phase 1: pre-resolve canonical sort keys per record.
    let keys: Vec<QvPreResolvedKeys> = records
        .iter()
        .enumerate()
        .map(|(at, r)| {
            let row = stored.and_then(|stored| stored.get(at));
            resolve_qv_order_keys(r, items, interner, overlay, slot_keys, row)
        })
        .collect();

    // Phase 2: sort index array by pre-resolved keys.
    Some(sorted_index(&keys, ids, items))
}

/// The items that decide the order, or `None` when there is nothing to sort.
fn sort_items<'o>(
    rows: usize,
    order_by: &'o OrderBy,
    slot_keys: &TMap<u64, String>,
    by_ids: bool,
) -> Option<&'o [OrderByItem]> {
    if order_by.items.is_empty() || rows <= 1 {
        return None;
    }

    // Fail closed on ambiguous label projections: `Output(slot)` targets
    // resolve through derived labels because the `QueryValue` row carrier is
    // string-keyed. If two declared slots share one label, the row cannot
    // say which slot a label means — sorting would order both slots by one
    // value. The producer (`SelectProjection::project_value`) refuses to
    // build such rows; here we additionally refuse to sort rather than
    // pretend. (Slot-native ordering needs a slot-keyed row carrier in the
    // shared `QueryValue` type — reported as an exact API need.)
    if order_by
        .items
        .iter()
        .any(|item| matches!(item.field, FieldTarget::Output(_)))
    {
        let labels: std::collections::BTreeSet<&str> =
            slot_keys.values().map(|s| s.as_str()).collect();
        if labels.len() != slot_keys.len() {
            return None;
        }
    }

    Some(match by_ids {
        true => deciding_items(&order_by.items),
        false => &order_by.items[..],
    })
}

fn sorted_index(
    keys: &[QvPreResolvedKeys],
    ids: Option<&[RecordId]>,
    items: &[OrderByItem],
) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    idx.sort_by(|&a, &b| {
        compare_qv_preresolved(&keys[a], &keys[b], items).then_with(|| {
            ids.map_or(std::cmp::Ordering::Equal, |ids| {
                compare_tied_ids(&ids[a], &ids[b], items)
            })
        })
    });
    idx
}

/// Rows resolved or sorted before the runtime worker is given back.
const YIELD_ROWS: usize = 4096;

/// The sort of [`apply_order_by_qv_stored`] and
/// [`apply_order_by_qv_with_overlay`] for a read: above `YIELD_ROWS` the
/// keys are resolved in chunks with a yield between them, and the sort itself
/// runs on the blocking pool.
pub async fn apply_order_by_qv_yielding(
    records: &mut Vec<QueryValue>,
    ids: Option<&mut Vec<RecordId>>,
    stored: Option<&[StoredKeys]>,
    order_by: &OrderBy,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
) -> DbResult<()> {
    let row_ids = ids.as_ref().map(|ids| ids.as_slice());
    let idx = if records.len() <= YIELD_ROWS {
        qv_sort_permutation(
            records, order_by, interner, overlay, slot_keys, stored, row_ids,
        )
    } else if let Some(items) = sort_items(records.len(), order_by, slot_keys, row_ids.is_some()) {
        let mut keys: Vec<QvPreResolvedKeys> = Vec::with_capacity(records.len());
        for chunk in records.chunks(YIELD_ROWS) {
            for record in chunk {
                let row = stored.and_then(|stored| stored.get(keys.len()));
                keys.push(resolve_qv_order_keys(
                    record, items, interner, overlay, slot_keys, row,
                ));
            }
            tokio::task::yield_now().await;
        }
        let items = items.to_vec();
        let row_ids = row_ids.map(<[RecordId]>::to_vec);
        let sort = move || sorted_index(&keys, row_ids.as_deref(), &items);
        Some(
            tokio::task::spawn_blocking(sort)
                .await
                .map_err(|error| DbError::Internal(format!("sort task failed: {error}")))?,
        )
    } else {
        None
    };
    if let Some(idx) = idx {
        apply_permutation(records, &idx);
        if let Some(ids) = ids {
            apply_permutation(ids, &idx);
        }
    }
    Ok(())
}

/// Apply an index permutation in place (Phase 3) — reorders `v` so that the
/// new `v[i]` is the old `v[idx[i]]`. Drains into a temp `Option<T>` vec and
/// picks by index (no `Default` bound needed, so this works for `QueryValue`,
/// which has none). The permutation must be a valid reordering of `0..v.len()`;
/// each index is taken exactly once.
#[expect(
    clippy::expect_used,
    reason = "guard: permutation indexes are guaranteed unique and in range by the caller"
)]
fn apply_permutation<T>(v: &mut Vec<T>, idx: &[usize]) {
    let mut tmp: Vec<Option<T>> = v.drain(..).map(Some).collect();
    for &i in idx {
        v.push(tmp[i].take().expect("permutation index used twice"));
    }
}

/// Bounded top-K ORDER BY: returns the first `skip + take` records in order,
/// using O(skip + take) memory via a `BinaryHeap` capped at `skip + take`.
///
/// Thin wrapper over [`TopKHeap`] — kept as a standalone entry point so the
/// post-materialization shape (consume a ready `Vec<QueryValue>`) stays
/// available for tests and any caller that already has the full projection in
/// hand. The inline scan-loop paths (`read_collecting`, `read_as_of`) call
/// [`TopKHeap`] directly so they never build that intermediate `Vec` (F-53a).
///
/// Without record ids, insertion order (`idx`) breaks equal sort keys, as the
/// stable sort of `apply_order_by_qv` does.
///
/// The result is byte-identical to `apply_order_by_qv` + truncation.
pub fn apply_order_by_topk(
    records: Vec<QueryValue>,
    order_by: &OrderBy,
    interner: &Interner,
    slot_keys: &TMap<u64, String>,
    skip: usize,
    take: usize,
) -> Vec<QueryValue> {
    apply_order_by_topk_with_overlay(records, order_by, interner, None, slot_keys, skip, take)
}

/// [`apply_order_by_topk`] with an overlay-aware field resolver (see
/// [`apply_order_by_qv_with_overlay`]).
pub fn apply_order_by_topk_with_overlay(
    records: Vec<QueryValue>,
    order_by: &OrderBy,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
    skip: usize,
    take: usize,
) -> Vec<QueryValue> {
    if order_by.items.is_empty() || records.is_empty() || take == 0 {
        return Vec::new();
    }
    let mut heap =
        TopKHeap::new_with_overlay(order_by, interner, overlay, slot_keys, skip, take, false);
    for value in records {
        heap.push(value, None);
    }
    heap.into_sorted().0
}

// ============================================================================
// TopKHeap — the shared, reusable bounded top-K max-heap (F-53a, #874)
// ============================================================================

/// One entry in the bounded top-K heap. Carries pre-resolved sort keys, the
/// insertion index (for stable tie-breaking, mirroring `sort_by` stability),
/// the projected value, and — opt-in via [`TopKHeap::new`]`(..., with_ids =
/// true)` — the source `RecordId` the `with_version` read path threads through
/// the sort so the per-record `versions` array can be rebuilt from the
/// surviving heap rows alone.
///
/// Borrows `&'ob [OrderByItem]` instead of the raw `*const [OrderByItem]` the
/// pre-F-53a inlined version used: the borrow gives `HeapItem: Send` for free
/// (no `unsafe impl Send`) so a `TopKHeap` can be held across `.await` points
/// in the async scan loop. `OrderByItem: Sync` ⇒ `&[OrderByItem]: Send`.
struct HeapItem<'ob> {
    keys: QvPreResolvedKeys,
    idx: usize,
    value: QueryValue,
    id: Option<RecordId>,
    items: &'ob [OrderByItem],
}

impl<'ob> HeapItem<'ob> {
    /// ORDER BY comparison; equal keys by record id as the full sort does,
    /// and by insertion index for rows without ids.
    #[inline]
    fn cmp_order(&self, other: &Self) -> std::cmp::Ordering {
        compare_qv_preresolved(&self.keys, &other.keys, self.items)
            .then_with(|| match (&self.id, &other.id) {
                (Some(a), Some(b)) => compare_tied_ids(a, b, self.items),
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| self.idx.cmp(&other.idx))
    }
}

impl<'ob> PartialEq for HeapItem<'ob> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl<'ob> Eq for HeapItem<'ob> {}
impl<'ob> PartialOrd for HeapItem<'ob> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<'ob> Ord for HeapItem<'ob> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // BinaryHeap is a max-heap; root = worst candidate (sorts last).
        self.cmp_order(other)
    }
}

/// Bounded top-K max-heap over `QueryValue` rows, keyed by an ORDER BY spec.
///
/// (F-53a, #874) Encapsulates the comparator, sort-key extraction, and
/// heap-eviction logic so the SAME comparison semantics serve both the
/// post-materialization [`apply_order_by_topk`] and the inline scan loops in
/// `read_collecting` / `read_as_of` — which feed rows directly into the heap
/// DURING the scan, avoiding the O(N) `rec_acc` / `matched` accumulation the
/// old shape paid BEFORE the heap trim ever ran (the pre-F-53a code comment
/// claiming "O(K) memory" described only the heap's own internals, not the
/// full projected `Vec` feeding it).
///
/// The heap is a max-heap ordered by the ORDER BY comparator: the root is the
/// WORST candidate in the current top-K window. While the heap holds fewer
/// than `k = skip + take` rows every incoming row is admitted; once full, a
/// row that sorts strictly before the root evicts it, all others are dropped.
/// After all rows are pushed, [`into_sorted`](Self::into_sorted) drains the
/// heap, sorts by ORDER BY direction + insertion index (stable tie-break), and
/// applies the `skip`/`take` window — byte-identical to `apply_order_by_qv` +
/// truncation.
///
/// `with_ids = true` makes each item carry its `RecordId` (mirroring the
/// `id_acc` pairing the plain-ORDER BY + `with_version` read path needs); the
/// ids come out of `into_sorted` aligned with the surviving values, so the
/// per-record `versions` array can be rebuilt from the heap's final survivors
/// alone — never the full scan's ids.
pub struct TopKHeap<'ob> {
    heap: BinaryHeap<HeapItem<'ob>>,
    items: &'ob [OrderByItem],
    interner: &'ob Interner,
    /// Overlay-only field-id spellings for source targets (see
    /// [`apply_order_by_qv_with_overlay`]).
    overlay: Option<&'ob shamir_collections::TFxMap<u64, String>>,
    slot_keys: &'ob TMap<u64, String>,
    k: usize,
    skip: usize,
    take: usize,
    /// Monotonic insertion counter shared by every push — increments on EVERY
    /// call regardless of whether the row entered the heap, so the tie-break
    /// index reflects the order rows were SEEN (matching `enumerate()` on the
    /// old full-`Vec` input), not the order they were admitted.
    next_idx: usize,
    with_ids: bool,
}

impl<'ob> TopKHeap<'ob> {
    /// Build a heap with a checked `skip + take` window and bounded preallocation.
    /// An unrepresentable window saturates without changing this constructor's signature.
    ///
    /// `with_ids` selects whether each pushed row carries its `RecordId` (the
    /// `with_version` read path sets this so the per-record versions array can
    /// be rebuilt from the surviving heap rows alone).
    pub fn new(
        order_by: &'ob OrderBy,
        interner: &'ob Interner,
        slot_keys: &'ob TMap<u64, String>,
        skip: usize,
        take: usize,
        with_ids: bool,
    ) -> Self {
        Self::new_with_overlay(order_by, interner, None, slot_keys, skip, take, with_ids)
    }

    /// [`TopKHeap::new`] with an overlay-aware field resolver (see
    /// [`apply_order_by_qv_with_overlay`]).
    pub fn new_with_overlay(
        order_by: &'ob OrderBy,
        interner: &'ob Interner,
        overlay: Option<&'ob shamir_collections::TFxMap<u64, String>>,
        slot_keys: &'ob TMap<u64, String>,
        skip: usize,
        take: usize,
        with_ids: bool,
    ) -> Self {
        let k = skip.saturating_add(take);
        Self {
            heap: BinaryHeap::with_capacity(k.min(PREALLOC_CAP)),
            items: deciding_items(&order_by.items),
            interner,
            overlay,
            slot_keys,
            k,
            skip,
            take,
            next_idx: 0,
            with_ids,
        }
    }

    /// Push one row into the heap. The heap self-bounds to `k` rows: while it
    /// has fewer than `k` items the row is always admitted; once full, a row
    /// that sorts strictly before the current root (worst) evicts it, all
    /// others are dropped. `id` orders equal keys; `into_sorted` returns ids
    /// only under `with_ids`.
    #[inline]
    pub fn push(&mut self, value: QueryValue, id: Option<RecordId>) {
        self.push_stored(value, id, None);
    }

    /// [`push`](Self::push) with the sort keys of the stored row. Returns the
    /// value the heap does not keep.
    #[inline]
    pub fn push_stored(
        &mut self,
        value: QueryValue,
        id: Option<RecordId>,
        stored: Option<StoredKeys>,
    ) -> Option<QueryValue> {
        let keys = resolve_qv_order_keys(
            &value,
            self.items,
            self.interner,
            self.overlay,
            self.slot_keys,
            stored.as_ref(),
        );
        let idx = self.next_idx;
        self.next_idx += 1;
        if self.heap.len() < self.k {
            self.heap.push(HeapItem {
                keys,
                idx,
                value,
                id,
                items: self.items,
            });
            None
        } else if let Some(worst) = self.heap.peek() {
            // If new element sorts BEFORE the worst in the heap, swap.
            let new_item = HeapItem {
                keys,
                idx,
                value,
                id,
                items: self.items,
            };
            if new_item.cmp_order(worst) == std::cmp::Ordering::Less {
                let evicted = self.heap.pop();
                self.heap.push(new_item);
                evicted.map(|item| item.value)
            } else {
                Some(new_item.value)
            }
        } else {
            Some(value)
        }
    }

    /// Drain the heap, sort by ORDER BY and the tie-break, apply the
    /// `skip`/`take` window, and return `(values, ids)`. The `ids` vec is
    /// populated only when `with_ids` was set at construction; in that case it
    /// is exactly `values.len()` entries long and index-aligned with it.
    pub fn into_sorted(self) -> (Vec<QueryValue>, Vec<RecordId>) {
        // Drain and sort the top-K by ORDER BY direction + insertion order.
        let mut top_k: Vec<HeapItem<'ob>> = self.heap.into_vec();
        top_k.sort_by(|a, b| a.cmp_order(b));

        let n = top_k.len().saturating_sub(self.skip).min(self.take);
        let mut values = Vec::with_capacity(n);
        let mut ids = if self.with_ids {
            Vec::with_capacity(n)
        } else {
            Vec::new()
        };
        for item in top_k.into_iter().skip(self.skip).take(self.take) {
            values.push(item.value);
            if self.with_ids {
                // Alignment invariant: with_ids ⇒ every push carried Some(id).
                #[expect(
                    clippy::expect_used,
                    reason = "guard: with_ids is set only by callers pairing every pushed row with its source id"
                )]
                ids.push(item.id.expect("with_ids heap item must carry a RecordId"));
            }
        }
        (values, ids)
    }

    /// Number of rows currently held (always ≤ `k`).
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    /// Whether the heap currently holds no rows.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }
}

/// Owned sort key for QueryValue fields. Unlike the legacy `SortKey<'a>` this
/// does not borrow from the source records. `Dec` is preserved as a dedicated
/// numeric variant (exact `Decimal: Ord` comparison); `Big` is likewise a
/// dedicated numeric variant (exact `BigInt: Ord` for Big/Big, f64 fallback
/// for cross-type against `I64`/`F64`/`Dec` — mirrors `compare_values`'s
/// existing `Big` arms in `resolve.rs`, FG-6). Comparison semantics match the
/// former `compare_sort_keys` for every non-Dec/non-Big type, and are numeric
/// for both Dec and Big (including Int↔Big / Big↔Big cross-comparison).
#[derive(Clone)]
enum QvSortKey {
    Null,
    Bool(bool),
    I64(i64),
    F64(f64),
    Dec(Decimal),
    Big(BigInt),
    Str(String),
    Bin(Vec<u8>),
    Other,
}

/// Exact `i64` vs `BigInt` comparison — CR-C5 (#780), mirrors
/// `resolve.rs::compare_values`'s `(Int, Big)`/`(Big, Int)` arms. An `i64`
/// always converts to `BigInt` losslessly, so this is exact with no edge case.
#[inline]
fn cmp_i64_big(i: i64, b: &BigInt) -> std::cmp::Ordering {
    BigInt::from(i).cmp(b)
}

/// Exact `Decimal` vs `BigInt` comparison via cross-multiplication — CR-C5
/// (#780), mirrors `resolve.rs::cmp_big_dec` (see its doc comment for the
/// full derivation). `Decimal == mantissa / 10^scale`; cross-multiplying by
/// `10^scale` (arbitrary-precision, via `BigInt`) lifts both sides to
/// exact integers with no `f64` intermediate.
#[inline]
fn cmp_big_dec(big: &BigInt, dec: &Decimal) -> std::cmp::Ordering {
    let scale_factor = BigInt::from(10u32).pow(dec.scale());
    let lhs = big * scale_factor;
    let rhs = BigInt::from(dec.mantissa());
    lhs.cmp(&rhs)
}

impl QvSortKey {
    /// Extract a canonical sort key from a `QueryValue` field reference.
    /// - `Int` -> I64, `F64` -> F64, `Bool` -> Bool, `Str` -> Str (cloned)
    /// - `Dec(d)` -> Dec(*d) -- numeric comparison (exact via `Decimal: Ord`)
    /// - `Big(b)` -> Big(b.clone()) -- exact numeric comparison
    /// - `Null` / missing -> Null
    /// - `Bin` -> Bin; `Set`, `List`, `Map` -> Other (equal among themselves)
    fn from_query_value(v: &QueryValue) -> Self {
        match v {
            QueryValue::Null => QvSortKey::Null,
            QueryValue::Bool(b) => QvSortKey::Bool(*b),
            QueryValue::Int(i) => QvSortKey::I64(*i),
            QueryValue::F64(f) => QvSortKey::F64(*f),
            QueryValue::Str(s) => QvSortKey::Str(s.clone()),
            QueryValue::Dec(d) => QvSortKey::Dec(*d),
            QueryValue::Big(b) => QvSortKey::Big(b.clone()),
            QueryValue::Bin(b) => QvSortKey::Bin(b.clone()),
            QueryValue::Set(_) | QueryValue::List(_) | QueryValue::Map(_) => QvSortKey::Other,
        }
    }

    fn from_inner(v: InnerValue) -> Self {
        match v {
            InnerValue::Null => QvSortKey::Null,
            InnerValue::Bool(b) => QvSortKey::Bool(b),
            InnerValue::Int(i) => QvSortKey::I64(i),
            InnerValue::F64(f) => QvSortKey::F64(f),
            InnerValue::Str(s) => QvSortKey::Str(s),
            InnerValue::Dec(d) => QvSortKey::Dec(d),
            InnerValue::Big(b) => QvSortKey::Big(b),
            InnerValue::Bin(b) => QvSortKey::Bin(b.to_vec()),
            InnerValue::Set(_) | InnerValue::List(_) | InnerValue::Map(_) => QvSortKey::Other,
        }
    }

    /// The order between kinds, the one sorted index keys have
    /// (`sort_codec`): boolean, number, text, bytes; containers last.
    fn kind_rank(&self) -> u8 {
        match self {
            QvSortKey::Null => 0,
            QvSortKey::Bool(_) => 1,
            QvSortKey::I64(_) | QvSortKey::F64(_) | QvSortKey::Dec(_) | QvSortKey::Big(_) => 2,
            QvSortKey::Str(_) => 3,
            QvSortKey::Bin(_) => 4,
            QvSortKey::Other => 5,
        }
    }

    fn is_nan(&self) -> bool {
        matches!(self, QvSortKey::F64(f) if f.is_nan())
    }

    #[inline]
    fn is_null(&self) -> bool {
        matches!(self, QvSortKey::Null)
    }
}

type QvPreResolvedKeys = SmallVec<[QvSortKey; 4]>;

/// Get a field from a `QueryValue::Map` by path spellings.
fn get_query_value_field<'a>(
    value: &'a QueryValue,
    spellings: &[String],
) -> Option<&'a QueryValue> {
    let mut current = value;
    for part in spellings {
        match current {
            QueryValue::Map(m) => {
                current = m.get(part.as_str())?;
            }
            _ => return None,
        }
    }
    Some(current)
}

/// Resolve one ORDER BY target against a projected row. Source targets walk
/// the row by the registered spellings of their field ids (presentation
/// lookup); a visible output slot resolves through the derived-label map;
/// the record-identity target is not sortable and resolves to absent.
fn resolve_order_target<'a>(
    record: &'a QueryValue,
    target: &FieldTarget,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
) -> Option<&'a QueryValue> {
    match target {
        FieldTarget::Source(path) => {
            let spellings = id_path_spellings(interner, overlay, path)?;
            get_query_value_field(record, &spellings)
        }
        FieldTarget::Output(slot) => {
            let label = slot_keys.get(&slot.0)?;
            match record {
                QueryValue::Map(map) => map.get(label.as_str()),
                _ => None,
            }
        }
        FieldTarget::RecordIdentity => None,
    }
}

/// Presentation spellings of a path (registered interner lookups only).
/// Overlay-only field ids (`>= OVERLAY_ID_BASE`) resolve through the
/// transaction overlay snapshot, never through the base interner.
fn id_path_spellings(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    path: &IdPath,
) -> Option<Vec<String>> {
    path.segments()
        .iter()
        .map(|&id| {
            if id.get() >= shamir_tx::OVERLAY_ID_BASE {
                overlay.and_then(|o| o.get(&id.get()).cloned())
            } else {
                interner
                    .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
                    .map(|spelling| spelling.to_string())
            }
        })
        .collect()
}

/// Pre-resolve all ORDER BY field values from a single QueryValue record.
fn resolve_qv_order_keys(
    record: &QueryValue,
    items: &[OrderByItem],
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &TMap<u64, String>,
    stored: Option<&StoredKeys>,
) -> QvPreResolvedKeys {
    items
        .iter()
        .enumerate()
        .map(|(at, item)| {
            if let Some(Some(key)) = stored.map(|keys| keys.0.get(at).and_then(Option::as_ref)) {
                return key.clone();
            }
            let field = resolve_order_target(record, &item.field, interner, overlay, slot_keys);
            match field {
                Some(v) => QvSortKey::from_query_value(v),
                None => QvSortKey::Null,
            }
        })
        .collect()
}

/// Compare two pre-resolved QvSortKey vectors.
fn compare_qv_preresolved(
    a: &QvPreResolvedKeys,
    b: &QvPreResolvedKeys,
    items: &[OrderByItem],
) -> std::cmp::Ordering {
    for (i, item) in items.iter().enumerate() {
        let ord = compare_qv_sort_keys(&a[i], &b[i], &item.direction, &item.nulls);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// The items that decide an order: none after the record id, which has no
/// ties. The id itself is then the tie-break of the last one.
fn deciding_items(items: &[OrderByItem]) -> &[OrderByItem] {
    let identity = items
        .iter()
        .position(|item| matches!(item.field, FieldTarget::RecordIdentity));
    &items[..identity.map_or(items.len(), |at| at + 1)]
}

/// Order of two rows with equal sort keys: by record id, in the direction of
/// the last ORDER BY item.
fn compare_tied_ids(a: &RecordId, b: &RecordId, items: &[OrderByItem]) -> std::cmp::Ordering {
    let order = a.cmp(b);
    match items.last().map(|item| &item.direction) {
        Some(OrderDirection::Desc) => order.reverse(),
        _ => order,
    }
}

/// Compare two QvSortKey values with direction + nulls handling.
#[inline]
fn compare_qv_sort_keys(
    a: &QvSortKey,
    b: &QvSortKey,
    direction: &OrderDirection,
    nulls: &Option<NullsOrder>,
) -> std::cmp::Ordering {
    let is_null_a = a.is_null();
    let is_null_b = b.is_null();
    if is_null_a && is_null_b {
        return std::cmp::Ordering::Equal;
    }
    if is_null_a || is_null_b {
        let nulls_order = nulls.unwrap_or(match direction {
            OrderDirection::Asc => NullsOrder::Last,
            OrderDirection::Desc => NullsOrder::First,
        });
        let null_first = matches!(nulls_order, NullsOrder::First);
        return if is_null_a == null_first {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        };
    }

    let base = compare_values_of_keys(a, b);

    match direction {
        OrderDirection::Asc => base,
        OrderDirection::Desc => base.reverse(),
    }
}

/// Total order of two non-null sort keys. `NaN` is the greatest number.
fn compare_values_of_keys(a: &QvSortKey, b: &QvSortKey) -> std::cmp::Ordering {
    if (a.is_nan() || b.is_nan()) && a.kind_rank() == b.kind_rank() {
        return a.is_nan().cmp(&b.is_nan());
    }
    match (a, b) {
        (QvSortKey::I64(x), QvSortKey::I64(y)) => x.cmp(y),
        (QvSortKey::F64(x), QvSortKey::F64(y)) => {
            x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
        }
        // Exact: `as f64` would merge large neighbouring integers.
        (QvSortKey::I64(x), QvSortKey::F64(y)) => {
            cmp_i64_f64(*x, *y).unwrap_or(std::cmp::Ordering::Equal)
        }
        (QvSortKey::F64(x), QvSortKey::I64(y)) => cmp_i64_f64(*y, *x)
            .map(std::cmp::Ordering::reverse)
            .unwrap_or(std::cmp::Ordering::Equal),
        // Exact too: an approximate F64/Dec step would not be transitive.
        (QvSortKey::Dec(x), QvSortKey::Dec(y)) => x.cmp(y),
        (QvSortKey::I64(x), QvSortKey::Dec(y)) => Decimal::from(*x).cmp(y),
        (QvSortKey::Dec(x), QvSortKey::I64(y)) => x.cmp(&Decimal::from(*y)),
        (QvSortKey::F64(x), QvSortKey::Dec(y)) => cmp_f64_dec(*x, y),
        (QvSortKey::Dec(x), QvSortKey::F64(y)) => cmp_f64_dec(*y, x).reverse(),
        // Big: exact against every numeric key.
        (QvSortKey::Big(x), QvSortKey::Big(y)) => x.cmp(y),
        (QvSortKey::I64(x), QvSortKey::Big(y)) => cmp_i64_big(*x, y),
        (QvSortKey::Big(x), QvSortKey::I64(y)) => cmp_i64_big(*y, x).reverse(),
        (QvSortKey::F64(x), QvSortKey::Big(y)) => cmp_big_f64(y, *x)
            .map(std::cmp::Ordering::reverse)
            .unwrap_or(std::cmp::Ordering::Equal),
        (QvSortKey::Big(x), QvSortKey::F64(y)) => {
            cmp_big_f64(x, *y).unwrap_or(std::cmp::Ordering::Equal)
        }
        (QvSortKey::Dec(x), QvSortKey::Big(y)) => cmp_big_dec(y, x).reverse(),
        (QvSortKey::Big(x), QvSortKey::Dec(y)) => cmp_big_dec(x, y),
        (QvSortKey::Str(x), QvSortKey::Str(y)) => x.cmp(y),
        (QvSortKey::Bool(x), QvSortKey::Bool(y)) => x.cmp(y),
        (QvSortKey::Bin(x), QvSortKey::Bin(y)) => x.cmp(y),
        _ => a.kind_rank().cmp(&b.kind_rank()),
    }
}

/// Exact order of a non-NaN float and a decimal.
fn cmp_f64_dec(f: f64, dec: &Decimal) -> std::cmp::Ordering {
    if f.is_infinite() {
        return if f > 0.0 {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Less
        };
    }
    // `f == mantissa * 2^exponent`.
    let bits = f.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let fraction = (bits & ((1 << 52) - 1)) as i64;
    let magnitude = if biased == 0 {
        fraction
    } else {
        fraction | (1 << 52)
    };
    let mantissa = if bits >> 63 == 1 {
        -magnitude
    } else {
        magnitude
    };
    let exponent = biased.max(1) - 1075;
    let mut left = BigInt::from(mantissa) * BigInt::from(10u32).pow(dec.scale());
    let mut right = BigInt::from(dec.mantissa());
    if exponent >= 0 {
        left <<= exponent as usize;
    } else {
        right <<= (-exponent) as usize;
    }
    left.cmp(&right)
}
