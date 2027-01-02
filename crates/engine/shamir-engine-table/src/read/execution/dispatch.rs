//! Read query execution on TableManager.
//!
//! Implements read(), index scan planning, and read execution strategies
//! (collecting, counting, streaming) for TableManager.

use std::time::Instant;

use crate::read::dispatch::explain::{contains_vector_similarity, needs_search_index};
use crate::read::dispatch::scan::KeysetSource;
use crate::read::planning::read_index_scan::row_passes;
use crate::read::planning::read_shape::check_read_shape;
use crate::read::vector::filtered_vector::{
    no_vector_index, snapshot_vector_query, try_extract_filtered_vector_query,
};
use crate::support::storage::record_cow::RecordCow;
use crate::table_manager::TableManager;
use futures::FutureExt;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::row_versions::RowVersions;
use shamir_engine_query::query::filter::Filter;
use shamir_engine_query::query::read::{
    exec, CorruptRecordRef, ExplainPlan, GroupBy, PlanType, QueryResult, QueryStats, ReadQuery,
    Select, SelectItem, Temporal,
};

use shamir_query_types::batch::ResultEncoding;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::record_view::RecordView;
use shamir_types::types::common::new_set;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::read::execution::eq_index::EqIndexKind;
use crate::read::execution::page_bound::page_bound;
use crate::read::numeric_row::{aggregate_slot_row_qv, RowContract};

/// Boxed, `Send`-able stream of decoded record batches used by the three scan
/// execution paths (`read_collecting`, `read_counting`, `read_streaming`).
pub(crate) type DynBatchStream<'a> = std::pin::Pin<
    Box<
        dyn futures::Stream<Item = shamir_storage::error::DbResult<Vec<(RecordId, RecordCow)>>>
            + Send
            + 'a,
    >,
>;

// ============================================================================
// FG-2 read-side version reporting (`with_version`).
//
// `ReadQuery::with_version == true` asks the engine to populate
// `QueryResult::versions` — a `Vec<u64>` index-aligned with `records`, where
// `versions[i]` is the canonical committed version of `records[i]`'s row.
//
// Source: `RowVersions`, which every such read carries in its context: it tells
// the version of the bytes returned, also when the row is written meanwhile. The
// read paths report each row they may return to it (`note_versions`). Non-MVCC
// tables have no version authority, so `versions` stays `None` for them even
// when the client asks (the wire field is documented as opt-in assistance,
// never a correctness contract).
//
// Helper below is called on read paths where each output row maps 1:1 to
// exactly one source row whose `RecordId` (and therefore whose version) is
// known: order-preserving scans, AND the plain-ORDER BY path in
// `read_collecting` which threads each row's `RecordId` through the sort so
// the version array stays aligned after the reorder (F-7, #797).
//
// GROUP BY, aggregates, and DISTINCT COLLAPSE many source rows into one
// output row, so no single version applies to the collapsed result —
// `read_collecting` now REJECTS `with_version` for those combinations at
// request time (a hard `DbError::Validation`) rather than silently returning
// `versions = None`. ORDER BY alone does not collapse row identity (it only
// reorders), so it is permitted and the ids are threaded through the sort.
// ============================================================================

/// Report rows that the read may return, with the bytes they were read with.
pub(crate) fn note_versions(ctx: &FilterContext<'_>, rows: &[(RecordId, bytes::Bytes)]) {
    if let Some(versions) = ctx.row_versions {
        for (id, bytes) in rows {
            versions.met(*id, bytes);
        }
    }
}

/// [`note_versions`] of one row of a scan, once it matches.
pub(crate) fn note_row_version(ctx: &FilterContext<'_>, id: RecordId, row: &RecordCow) {
    if let Some(versions) = ctx.row_versions {
        match row {
            RecordCow::Borrowed(bytes) => versions.met(id, bytes),
            RecordCow::Owned(record) => versions.met_decoded(id, record),
        }
    }
}

/// Build the `QueryResult::versions` array for `ids`, in their order. `None`
/// when the client did not ask or the table has no MVCC backing store.
pub(crate) async fn collect_versions(
    ctx: &FilterContext<'_>,
    ids: &[RecordId],
) -> DbResult<Option<Vec<u64>>> {
    match ctx.row_versions {
        Some(versions) => versions.of(ids).boxed().await.map(Some),
        None => Ok(None),
    }
}

/// [`collect_versions`] of the page of the rows in `matched`.
///
/// `None` with ORDER BY: it reorders rows after projection, breaking the
/// id↔version alignment. When pagination is set, replicates
/// `apply_pagination`'s `[skip..skip+take]` slice on the matched ids so the
/// version array stays aligned with the paged records.
pub(crate) async fn versions_from_matched(
    query: &ReadQuery,
    ctx: &FilterContext<'_>,
    matched: &[(RecordId, bytes::Bytes)],
) -> DbResult<Option<Vec<u64>>> {
    if ctx.row_versions.is_none() || query.order_by.is_some() {
        return Ok(None);
    }
    let (skip, take) = query.pagination.resolve();
    let ids: Vec<RecordId> = matched
        .iter()
        .skip(skip as usize)
        .take(take.map_or(usize::MAX, |t| t as usize))
        .map(|(id, _)| *id)
        .collect();
    collect_versions(ctx, &ids).await
}

// ============================================================================
// S-read: simple-select gate
//
// A query is "simple" (eligible for the Id-keyed pass-through path) when:
//   - the select is `SELECT *` (contains at least one `SelectItem::All`, or
//     the items list is empty which defaults to all), AND no GROUP BY; OR
//   - the select is a plain field projection: every item is
//     `SelectItem::Field` (its `alias` is a request-local `OutputSlot`,
//     not a rename — slots never disqualify id-nativeness), no aggregates,
//     no computed/Function/Expression items.
//   - AND group_by is None.
//
// Falls back (returns false) for GROUP BY, aggregates, Function,
// Expression, CountAll — those need server-side de-interning or computation.
// ============================================================================

/// Returns `true` when the select + group_by combination is "simple" —
/// eligible for the id-keyed pass-through path.
///
/// Fallback triggers (returns `false`):
/// - Any `SelectItem` that is not `Field` or `All`: aggregates (`Aggregate`,
///   `AggregateFn`, `CountAll`), `Function`, `Expression`.
/// - `group_by.is_some()`.
///
/// Aliases are request-local `OutputSlot`s (FK1 §6), not renames: a plain
/// `Field` item stays id-native regardless of its slot, so it no longer
/// disqualifies the pass-through path.
pub(crate) fn is_select_simple(select: &Select, group_by: Option<&GroupBy>) -> bool {
    if group_by.is_some() {
        return false;
    }
    for item in &select.items {
        match item {
            SelectItem::All => {}
            // Output slots are request-declared, not renames: the id-keyed
            // row keeps the raw id keys and the slot map is applied at the
            // wire projection, so an aliased Field item stays simple.
            SelectItem::Field { .. } => {}
            // Aggregates, computed, functions → fallback.
            SelectItem::Aggregate { .. }
            | SelectItem::AggregateFn { .. }
            | SelectItem::CountAll { .. }
            | SelectItem::Function { .. }
            | SelectItem::Expression { .. } => return false,
        }
    }
    true
}

/// Returns `true` when the select is `SELECT *` (all fields).
/// Empty items list is treated the same as `SelectItem::All`.
pub(crate) fn is_select_all(select: &Select) -> bool {
    select.items.is_empty() || select.items.iter().any(|i| matches!(i, SelectItem::All))
}

impl TableManager {
    // ============================================================================
    // Read query execution
    // ============================================================================

    /// Execute a read query pipeline under the local Direct row contract.
    ///
    /// Tries index scan first if a suitable index exists for the WHERE clause.
    /// Falls back to streaming scan otherwise.
    ///
    /// Streaming scan has three sub-strategies:
    /// 1. **Streaming** — early termination, memory ~ page_size
    /// 2. **Counting** — count_total without ORDER BY, memory ~ page_size
    /// 3. **Collecting** — ORDER BY / GROUP BY / DISTINCT / aggregates
    pub async fn read(&self, query: &ReadQuery, ctx: &FilterContext<'_>) -> DbResult<QueryResult> {
        self.read_impl(query, ctx, None, RowContract::LocalDirect)
            .await
    }

    /// Like `read` but honours a client-requested [`ResultEncoding`].
    ///
    /// `encoding == Id` and a "simple" query (SELECT * or plain field
    /// projection, no GROUP BY / aggregates / computed) emit typed numeric
    /// rows (see `crate::read::numeric_row`); everything else keeps the
    /// local Direct row contract.
    pub async fn read_with_encoding(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        encoding: ResultEncoding,
    ) -> DbResult<QueryResult> {
        self.read_impl(query, ctx, None, RowContract::Numeric(encoding))
            .await
    }

    /// tx-aware variant of `read` used by `read_tx` to fuse the SSI
    /// read-set recording pass into the single scan that emits rows.
    /// For the full-scan fallback the three sub-methods use tx-aware streams
    /// so no second scan is needed. For index/shortcut paths, predicate-level
    /// SSI recording (already installed by `read_tx` before this call) is
    /// sufficient.
    pub(crate) async fn read_for_tx(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        tx: Option<&shamir_tx::TxContext>,
    ) -> DbResult<QueryResult> {
        self.read_impl(query, ctx, tx, RowContract::LocalDirect)
            .await
    }

    /// Like `read_for_tx` but honours a client-requested [`ResultEncoding`].
    pub(crate) async fn read_for_tx_with_encoding(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        tx: Option<&shamir_tx::TxContext>,
        encoding: ResultEncoding,
    ) -> DbResult<QueryResult> {
        self.read_impl(query, ctx, tx, RowContract::Numeric(encoding))
            .await
    }

    async fn read_impl(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        tx: Option<&shamir_tx::TxContext>,
        contract: RowContract,
    ) -> DbResult<QueryResult> {
        // Attach the interactive-tx overlay snapshot unless the caller already
        // did. Selected inline: no extra async layer on the read path.
        let overlay_ctx = match tx {
            Some(tx_ref)
                if !tx_ref.implicit
                    && !tx_ref.interner_overlay.is_empty()
                    && ctx.interner_overlay_ids.is_none() =>
            {
                Some(ctx.clone_with_read_overlay(&tx_ref.interner_overlay))
            }
            _ => None,
        };
        let ctx = overlay_ctx.as_ref().unwrap_or(ctx);
        let start = Instant::now();
        let batch_size = shamir_tunables::store_defaults::FULL_SCAN_BATCH;
        let interner = self.interner().get().await?;

        let checked = check_read_shape(query, interner, ctx.interner_overlay_reverse())?;
        let query = checked.as_ref().unwrap_or(query);

        if let Some(t) = tx.filter(|t| t.isolation == shamir_tx::IsolationLevel::Pessimistic) {
            if let Some(fvq) = query.r#where.as_ref().and_then(snapshot_vector_query) {
                self.lock_vector_candidates(&fvq, ctx, t).await?;
            }
        }

        // T4: temporal reads. `History` returns the per-key version
        // timeline for the records that currently match `where`;
        // `AsOf` (point-in-time via versioned indexes) is a later
        // slice — reject it with a clear error rather than silently
        // falling back to `Latest` (which would return wrong results).
        // `Latest` (the default) is unchanged and takes the normal
        // current-state pipeline below.
        match &query.temporal {
            Temporal::Latest => {}
            Temporal::AsOf { at } => {
                return self
                    .read_as_of(query, ctx, interner, at.clone(), contract, start, None)
                    .await;
            }
            Temporal::History { .. } => {
                return self
                    .read_history(query, ctx, interner, contract, start)
                    .await;
            }
        }

        // ── EXPLAIN dry-run: planner only, no materialisation ──────────
        if query.explain {
            let text = match query.r#where.as_ref().filter(|_| tx.is_none()) {
                Some(filter) => self.text_index_answers(filter).await,
                None => false,
            };
            let plan = if text {
                ExplainPlan {
                    plan_type: PlanType::Index2,
                    index_used: Some("index2".into()),
                    estimated_rows: None,
                }
            } else {
                self.build_explain_plan(query, interner)
            };
            return Ok(QueryResult::with_explain(plan));
        }

        // F-7 (#797): `with_version` asks for a per-record version array that
        // is only well-defined when each output row maps 1:1 to exactly one
        // source row. GROUP BY, aggregates, and DISTINCT all COLLAPSE many
        // source rows into one output row, so no single version applies to the
        // collapsed result — reject these combinations at request time rather
        // than silently returning `versions: None` (the earlier documented
        // FG-2 tradeoff). Plain ORDER BY (no collapse) is permitted and handled
        // inside `read_collecting` by carrying each row's RecordId through the
        // sort.
        //
        // Placed here (before the count(*) / min aggregate shortcuts and the
        // index/vector fast paths) so EVERY aggregate shape — including the
        // O(1) `count(*)` shortcut, which would otherwise silently return
        // `versions: None` — gets the same hard, clear error.
        if query.with_version
            && (query.group_by.is_some()
                || exec::has_aggregates(&query.select)
                || query.select.distinct)
        {
            return Err(DbError::Validation(
                "with_version is not supported with GROUP BY, aggregates, or DISTINCT: \
                 no single version applies to a collapsed row"
                    .to_string(),
            ));
        }

        // From here on, before the first row is read. On the heap: few reads ask
        // for versions, and each would carry the state.
        let row_versions = self
            .mvcc_store_ref()
            .filter(|_| query.with_version)
            .map(|store| Box::new(RowVersions::begin_for_tx(store, tx)));
        let versioned_ctx = row_versions
            .as_deref()
            .map(|versions| Box::new(ctx.with_row_versions(versions)));
        let ctx = versioned_ctx.as_deref().unwrap_or(ctx);

        // Latest-state counters/indexes cannot answer a transaction's staged overlay.
        // Snapshot/Serializable reads, and a Pessimistic tx that wrote this table,
        // scan (and sort) from the staged overlay; vector, text and functional
        // search of any Pessimistic tx stays on scans too: index2 knows nothing of
        // its writes. Other Pessimistic reads, and reads outside a tx, keep the shortcuts.
        if tx.is_some_and(|t| {
            t.isolation != shamir_tx::IsolationLevel::Pessimistic
                || t.write_set.contains_key(&self.table_token())
                || query.r#where.as_ref().is_some_and(needs_search_index)
        }) {
            if let Some(fvq) = query.r#where.as_ref().and_then(snapshot_vector_query) {
                // The live ANN graph cannot be certified complete at a snapshot (graph
                // promotion follows publication and direct writes update the graph after
                // MVCC), so snapshot vector reads rank exactly: O(N*d) over the snapshot.
                return Box::pin(
                    self.read_snapshot_vector(query, ctx, interner, &fvq, tx, contract, start),
                )
                .await;
            }
            if !query
                .r#where
                .as_ref()
                .is_some_and(contains_vector_similarity)
            {
                if query.pagination.keyset().is_some()
                    || query.order_by.as_ref().is_some_and(|order| {
                        order.items.iter().any(|item| {
                            matches!(
                                item.field,
                                shamir_query_types::read::FieldTarget::RecordIdentity
                            )
                        })
                    })
                {
                    return self
                        .read_keyset_scan(
                            query,
                            ctx,
                            interner,
                            KeysetSource::Tx(tx),
                            contract,
                            start,
                        )
                        .await;
                }
                return self
                    .read_scan(query, ctx, interner, tx, contract, batch_size, start)
                    .await;
            }
        }

        // Opt #2 (1000×-class): `SELECT count(*) FROM table` (no WHERE,
        // no GROUP BY, no DISTINCT, no ORDER BY, no pagination, no
        // count_total flag) is answered directly from the persistent
        // record counter — O(1), no scan, no allocation. Previously
        // it materialised every record just to call `.len()` on the
        // result vector.
        if query.r#where.is_none()
            && query.group_by.is_none()
            && query.order_by.is_none()
            && !query.select.distinct
            && !query.count_total
            && query.pagination.is_none()
            && query.select.items.len() == 1
        {
            // Q1 (1000×-class for MIN-only aggregate): if SELECT is
            // exactly `min(field)` and there's a sorted index on
            // `field`, we walk the index to its first key and return
            // a single-record answer. O(log n) instead of full scan.
            // MAX is symmetric but needs reverse iter on Store
            // (Opt R) — not wired yet, falls through to full scan.
            if let SelectItem::Aggregate {
                func: shamir_query_types::read::AggFunc::Min,
                field: shamir_query_types::read::AggregateField::Field(path),
                input: None,
                alias,
                ..
            } = &query.select.items[0]
            {
                let field_path: Vec<u64> = path.segments().iter().map(|id| id.get()).collect();
                // F-72 (#899, P0): state-filtered — a `Building` sorted
                // index (CREATE INDEX backfill in flight) must fall
                // through to the full scan below, not answer MIN from a
                // half-populated index.
                // P0-3a (#1037): IndexDrainInProgress also falls through.
                if let Some(def) = self.sorted_indexes().find_by_field_ready(&field_path) {
                    let planned = def.planned();
                    match self
                        .sorted_extreme(def.name_interned, &field_path, true)
                        .await
                    {
                        Err(DbError::IndexDrainInProgress(_)) => {
                            // Index is in drain window — fall through to full scan.
                        }
                        Err(e) => return Err(e),
                        Ok(Some((_, record))) if self.sorted_indexes().is_current(planned) => {
                            let val = shamir_engine_query::query::filter::eval::resolve_field(
                                &record,
                                &field_path,
                            );
                            let qv_val = match val {
                                Some(v) => {
                                    shamir_types::codecs::interned::inner_value_to_query_value(
                                        &v, interner,
                                    )?
                                }
                                None => QueryValue::Null,
                            };
                            // §6: the row carries the item's output slot; the
                            // default aggregate label (last path segment) is a
                            // client-side display concern only.
                            let row = aggregate_slot_row_qv(*alias, &qv_val, ctx)?;
                            return Ok(QueryResult::with_stats(
                                vec![row],
                                QueryStats {
                                    index_used: Some(format!(
                                        "sorted_idx_{}_min",
                                        def.name_interned
                                    )),
                                    records_scanned: 1,
                                    records_returned: 1,
                                    execution_time_us: start.elapsed().as_micros() as u64,
                                },
                            ));
                        }
                        Ok(_) => {
                            // No entries, no answer a scan would share, or
                            // the index changed since the plan.
                        }
                    }
                }
            }

            if let SelectItem::CountAll { alias } = &query.select.items[0] {
                let count = self.count().await?;
                let row = aggregate_slot_row_qv(*alias, &QueryValue::Int(count as i64), ctx)?;
                return Ok(QueryResult::with_stats(
                    vec![row],
                    QueryStats {
                        index_used: Some("__record_counter__".to_string()),
                        records_scanned: 0,
                        records_returned: 1,
                        execution_time_us: start.elapsed().as_micros() as u64,
                    },
                ));
            }
        }

        // ── V3.1: filtered ANN — And([VectorSimilarity, ...residual]) ──
        // Recognise the filtered-vector pattern BEFORE the generic index2
        // path so we can run ANN-with-oversample + post-filter. Falls
        // through to the legacy paths when the shape doesn't match.
        if let Some(ref filter) = query.r#where {
            if let Some(fvq) = try_extract_filtered_vector_query(filter) {
                return Box::pin(
                    self.read_filtered_vector_scan(query, ctx, interner, &fvq, tx, contract, start),
                )
                .await;
            }
        }

        // Text search next to other conditions. A transaction keeps the scan:
        // its row locks are taken by the same per-row form.
        if let Some(filter) = query.r#where.as_ref().filter(|_| tx.is_none()) {
            if let Some(result) =
                Box::pin(self.read_text_scan(query, filter, ctx, interner, contract, start)).await?
            {
                return Ok(result);
            }
        }

        // ── index2: FTS / Functional / Vector accelerated path ─────
        //
        // CRIT-7: an `IndexResult::Set`/`Ranked` from index2 is the
        // AUTHORITATIVE, complete answer for this filter — including when
        // it is EMPTY. An empty set means "zero rows match", full stop.
        // We must NOT fall through to the base_index btree / full-scan paths
        // when `rids_vec` is empty:
        //   - FTS / functional: the full scan would re-derive the same
        //     empty answer at O(N) needless cost (tokenising every row
        //     again), plus mis-attribute `index_used`.
        //   - VectorSimilarity: the bare predicate compiles to
        //     `FilterNode::True` (it has no row-level representation), so
        //     a full-scan fall-through returns EVERY row in the table
        //     instead of zero — a correctness bug.
        if let Some(ref filter) = query.r#where {
            if let Some(candidates) = self.try_plan_index2(filter, interner).await? {
                let tag = if candidates.ranked {
                    "index2_ranked"
                } else {
                    "index2"
                };
                // Bare index2 planning is committed-only; keep materialisation
                // committed-only too. The row read may have changed since the
                // lookup, so the condition is checked on it.
                // A bare vector predicate has no row form: the index alone answers it.
                let per_row = query
                    .r#where
                    .as_ref()
                    .filter(|filter| !matches!(filter, Filter::VectorSimilarity { .. }));
                let check = self.compile_row_filter_opt(per_row).await?;
                let enough = page_bound(query);
                let mut rows = Vec::new();
                let mut valid = 0;
                self.visit_rows(&candidates.rids, enough, |id, bytes| {
                    if !row_passes(check.as_ref(), &bytes, ctx) {
                        return valid;
                    }
                    // A corrupt row takes no place on the page.
                    valid += usize::from(enough.is_some() && RecordView::new(&bytes).is_ok());
                    rows.push((id, bytes));
                    valid
                })
                .await?;
                return Box::pin(self.postprocess_candidates(
                    query,
                    ctx,
                    interner,
                    rows,
                    tag,
                    start,
                    Vec::new(),
                    contract,
                ))
                .await;
            }
        }

        // No vector index answered it, and no scan can.
        if matches!(query.r#where, Some(Filter::VectorSimilarity { .. })) {
            return Err(no_vector_index());
        }

        // Try index scan first (base_index btree)
        if let Some(ref filter) = query.r#where {
            let keyset = query.pagination.keyset().is_some();
            // A keyset page over a unique or sorted field stays with the scan.
            if let Some((idx_name, lookup_sets, residual)) = self
                .try_plan_index_scan(filter, interner)
                .filter(|(index, ..)| !keyset || index.kind() == EqIndexKind::Hash)
            {
                // Opt #2.5: `count(*) WHERE indexed_eq` reads only the
                // postings of the index lookup — not the whole table.
                // Eligible when:
                //   - the WHERE is fully covered by the index (no residual)
                //   - select is exactly one CountAll item
                //   - no group_by, order_by, distinct, count_total, pagination
                if residual.is_none()
                    && idx_name.kind() != EqIndexKind::Sorted
                    && query.group_by.is_none()
                    && query.order_by.is_none()
                    && !query.select.distinct
                    && !query.count_total
                    && query.pagination.is_none()
                    && query.select.items.len() == 1
                {
                    if let SelectItem::CountAll { alias: _ } = &query.select.items[0] {
                        // #2616: a posting whose row is gone (deleted
                        // behind the index's back between the lookups)
                        // is a stale entry, not a match: every counted
                        // row is read and rechecked against the
                        // condition. An empty answer stays a zero count
                        // through the index, with its stats.
                        let check = self.compile_row_filter_opt(query.r#where.as_ref()).await?;
                        let mut total: u64 = 0;
                        // Rows the postings name that no longer decode: not
                        // counted, but reported like any corrupt row.
                        let mut corrupt: Vec<CorruptRecordRef> = Vec::new();
                        let mut index_usable = true;
                        // Equal members (1, 1.0) share postings, so several
                        // sets count their union.
                        let mut union = new_set::<RecordId>();
                        for values in &lookup_sets {
                            // P0-3a (#1011): `None` = a DROP of this index is
                            // in its drain→sweep window — do NOT count it as 0
                            // (a wrongly-empty count). Mark the index unusable
                            // and fall through to the full-scan tail, which
                            // recomputes the count correctly.
                            match self.lookup_equal(idx_name, values).await? {
                                Some(ids) if lookup_sets.len() == 1 => {
                                    let (live, _, found) =
                                        self.count_live(&ids, check.as_ref(), ctx).await?;
                                    total = live;
                                    corrupt = found;
                                }
                                Some(ids) => union.extend(ids.iter().copied()),
                                None => {
                                    index_usable = false;
                                    break;
                                }
                            }
                        }
                        if !index_usable {
                            // Skip the count fast-path AND the `read_index_scan`
                            // call below (it would observe the same `None`): the
                            // DROP-window result must come from a full scan.
                        } else {
                            let SelectItem::CountAll { alias } = &query.select.items[0] else {
                                unreachable!("count shortcut guards a single CountAll item");
                            };
                            if lookup_sets.len() > 1 {
                                let ids: Vec<RecordId> = union.iter().copied().collect();
                                let (live, _, found) =
                                    self.count_live(&ids, check.as_ref(), ctx).await?;
                                total = live;
                                corrupt.extend(found);
                            }
                            let row =
                                aggregate_slot_row_qv(*alias, &QueryValue::Int(total as i64), ctx)?;
                            return Ok(QueryResult::with_stats(
                                vec![row],
                                QueryStats {
                                    index_used: Some(format!("idx_{}", idx_name.name_interned())),
                                    records_scanned: total,
                                    records_returned: 1,
                                    execution_time_us: start.elapsed().as_micros() as u64,
                                },
                            )
                            .with_corrupt_records(corrupt));
                        }
                    }
                }

                // P0-3a (#1011): `read_index_scan` now returns
                // `Option<QueryResult>`: `None` means the index was momentarily
                // unusable (DROP in its drain→sweep window) — the index scan
                // returned no partial result, so fall through to the full-scan
                // tail below. A silent empty result here would be
                // indistinguishable from "the index has no matches".
                if let Some(result) = self
                    .read_index_scan(
                        query,
                        ctx,
                        interner,
                        idx_name,
                        &lookup_sets,
                        contract,
                        start,
                    )
                    .await?
                {
                    return Ok(result);
                }
                // Fall through to full scan.
            }
        }

        // Q1b: SELECT max(field) mirror of MIN — sorted-index walk
        // to the LAST key under the prefix. Requires reverse-iter
        // on Store (now in the trait via
        // `iter_range_stream_reverse`).
        if query.r#where.is_none()
            && query.group_by.is_none()
            && query.order_by.is_none()
            && !query.select.distinct
            && !query.count_total
            && query.pagination.is_none()
            && query.select.items.len() == 1
        {
            if let SelectItem::Aggregate {
                func: shamir_query_types::read::AggFunc::Max,
                field: shamir_query_types::read::AggregateField::Field(path),
                input: None,
                alias,
                ..
            } = &query.select.items[0]
            {
                let field_path: Vec<u64> = path.segments().iter().map(|id| id.get()).collect();
                // F-72 (#899, P0): state-filtered — see the MIN arm above.
                // P0-3a (#1037): IndexDrainInProgress also falls through.
                if let Some(def) = self.sorted_indexes().find_by_field_ready(&field_path) {
                    let planned = def.planned();
                    match self
                        .sorted_extreme(def.name_interned, &field_path, false)
                        .await
                    {
                        Err(DbError::IndexDrainInProgress(_)) => {
                            // Index is in drain window — fall through to full scan.
                        }
                        Err(e) => return Err(e),
                        Ok(Some((_, record))) if self.sorted_indexes().is_current(planned) => {
                            let val = shamir_engine_query::query::filter::eval::resolve_field(
                                &record,
                                &field_path,
                            );
                            let qv_val = match val {
                                Some(v) => {
                                    shamir_types::codecs::interned::inner_value_to_query_value(
                                        &v, interner,
                                    )?
                                }
                                None => QueryValue::Null,
                            };
                            // §6: slot-keyed aggregate row (label is client-side
                            // display only).
                            let row = aggregate_slot_row_qv(*alias, &qv_val, ctx)?;
                            return Ok(QueryResult::default()
                                .with_records(vec![row])
                                .set_stats(Some(QueryStats {
                                    index_used: Some(format!(
                                        "sorted_idx_{}_max",
                                        def.name_interned
                                    )),
                                    records_scanned: 1,
                                    records_returned: 1,
                                    execution_time_us: start.elapsed().as_micros() as u64,
                                }))
                                .with_pagination(None)
                                .set_value(None)
                                .set_explain(None)
                                .with_skipped(false)
                                .with_corrupt_records(Vec::new()));
                        }
                        Ok(_) => {
                            // No entries, no answer a scan would share, or
                            // the index changed since the plan.
                        }
                    }
                }
            }
        }

        // Opt #6b — sorted-index keyset-seek (Pagination::After) fast path.
        //
        // When the query carries `Pagination::After { key: [v], limit }`
        // and matches the ORDER BY single-column shape, use the sorted
        // index to seek directly past the key. Mirrors #6 but with a
        // bounded range lookup instead of first_k / last_k.
        //
        // Checked BEFORE #6 because `Pagination::After` also resolves to
        // a finite (skip=0, take=limit) pair — without this ordering the
        // generic ORDER BY + LIMIT path would shadow the seek.
        // P0-3a (#1037): if the sorted index is being dropped, fall through to full scan.
        if let Some((idx_name, encoded_key, after_id, limit, direction)) =
            self.try_plan_keyset_seek_with_interner(query, interner, Some(ctx))
        {
            match self
                .read_keyset_seek(
                    query,
                    ctx,
                    interner,
                    idx_name.name_interned,
                    &encoded_key,
                    after_id.as_ref(),
                    limit,
                    direction,
                    contract,
                    start,
                )
                .await
            {
                Ok(Some(result)) if self.sorted_indexes().is_current(idx_name) => {
                    return Ok(result)
                }
                // No answer from the index, or it changed since the plan.
                Ok(_) | Err(DbError::IndexDrainInProgress(_)) => {
                    return self
                        .read_keyset_scan(
                            query,
                            ctx,
                            interner,
                            KeysetSource::Fallback(tx),
                            contract,
                            start,
                        )
                        .await;
                }
                Err(e) => return Err(e),
            }
        }

        // Opt #6 — sorted-index ORDER BY field ASC LIMIT K fast path.
        //
        // When the query is exactly `ORDER BY field ASC LIMIT K` (or
        // `LIMIT K OFFSET m`) with no WHERE / GROUP BY / DISTINCT /
        // count_total / aggregates and a sorted index covers `field`,
        // skip the "collect all matching rows + sort + truncate"
        // pipeline. The sorted index already stores record_ids in
        // value-ascending order — `lookup_first_k(K+m)` walks the
        // first K+m entries in O(log N + K + m) and we just project
        // them.
        //
        // O(N log N) → O(log N + K + m). At N=10K, K=10 it's a ~1000×
        // asymptotic improvement; even at K=1000 the win is large
        // because the sort step disappears.
        //
        // Falls through to the existing paths when the shape doesn't
        // match (DESC, multi-field order_by, residual filter, etc.).
        // P0-3a (#1037): if the sorted index is being dropped, fall through to full scan.
        if let Some((idx_name, take, skip, direction)) =
            self.try_plan_order_limit_fast_path_with_context(query, interner, Some(ctx))
        {
            match self
                .read_order_limit_fast(
                    query,
                    ctx,
                    interner,
                    idx_name.name_interned,
                    take,
                    skip,
                    direction,
                    contract,
                    start,
                )
                .await
            {
                Ok(Some(result)) if self.sorted_indexes().is_current(idx_name) => {
                    return Ok(result)
                }
                Ok(_) => {}
                Err(DbError::IndexDrainInProgress(_)) => {
                    // Index is in drain window — fall through to full scan below.
                }
                Err(e) => return Err(e),
            }
        }

        // Sorted-index plan (range / Gte / Lte / Between / `like 'abc%'`).
        // A keyset page stays with the scan.
        let ordered_filter = query
            .r#where
            .as_ref()
            .filter(|_| query.pagination.keyset().is_none());
        if let Some(filter) = ordered_filter {
            if let Some((idx_name, lo, hi, residual)) =
                self.try_plan_sorted_index_scan(filter, interner)
            {
                // P0-3a (#1037): if the sorted index is being dropped, fall through
                // to full scan instead of returning an error. This preserves the
                // pre-fix behavior and matches slice 1's behavior for regular indexes.
                match self
                    .read_sorted_index_scan(
                        query,
                        ctx,
                        interner,
                        idx_name.name_interned,
                        lo.as_deref(),
                        hi.as_deref(),
                        residual.as_ref(),
                        contract,
                        start,
                    )
                    .await
                {
                    Ok(result) if self.sorted_indexes().is_current(idx_name) => return Ok(result),
                    Ok(_) => {}
                    Err(DbError::IndexDrainInProgress(_)) => {
                        // Index is in drain window — fall through to full scan below.
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        // Range-from-AND extraction: try to pull a range predicate out
        // of an AND filter and use the sorted index for the range scan,
        // with remaining conjuncts as residual filter.
        if let Some(filter) = ordered_filter {
            if let Some((idx_name, lo, hi, residual)) =
                self.try_plan_and_range_index_scan(filter, interner)
            {
                // P0-3a (#1037): same fall-through logic as the sorted-index plan above.
                match self
                    .read_sorted_index_scan(
                        query,
                        ctx,
                        interner,
                        idx_name.name_interned,
                        lo.as_deref(),
                        hi.as_deref(),
                        residual.as_ref(),
                        contract,
                        start,
                    )
                    .await
                {
                    Ok(result) if self.sorted_indexes().is_current(idx_name) => return Ok(result),
                    Ok(_) => {}
                    Err(DbError::IndexDrainInProgress(_)) => {
                        // Index is in drain window — fall through to full scan below.
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        // `or` of conditions that each have an index: the union of their rows.
        if let Some(filter @ Filter::Or { .. }) = ordered_filter {
            if let Some(ids) = self.index_candidates(filter, interner).await? {
                return self
                    .read_candidate_ids(
                        query,
                        ctx,
                        interner,
                        &ids,
                        "index_or".to_string(),
                        contract,
                        start,
                    )
                    .await;
            }
        }

        self.read_scan(query, ctx, interner, tx, contract, batch_size, start)
            .await
    }
}

impl TableManager {
    /// The row a scan's `min` (`forward`) or `max` picks, when the index can
    /// tell: its non-null values are of one family, so no other family can
    /// have been met first by a scan. `None` too when the row is gone or no
    /// longer holds the value of its entry.
    async fn sorted_extreme(
        &self,
        index_name: u64,
        field_path: &[u64],
        forward: bool,
    ) -> DbResult<Option<(RecordId, InnerValue)>> {
        let indexes = self.sorted_indexes();
        let [_, boolean, number, text, bytes] = indexes.families(index_name).await?;
        let comparable = [boolean, number, text];
        if bytes || comparable.iter().filter(|held| **held).count() != 1 {
            return Ok(None);
        }
        let Some((id, value)) = indexes.lookup_extreme(index_name, forward).await? else {
            return Ok(None);
        };
        let Some(record) = self.get_many(&[id]).await?.pop().flatten() else {
            return Ok(None);
        };
        Ok(indexes
            .holds_value(&record, field_path, &value)?
            .then_some((id, record)))
    }
}
