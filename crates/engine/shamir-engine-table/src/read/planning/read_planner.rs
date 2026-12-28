//! Index scan planning for TableManager.
//!
//! Contains all methods that decide *which* index to use for a read query:
//! equality / In / And index scans, sorted-index range planning, and the
//! ORDER BY + LIMIT K fast-path eligibility check.

use crate::read::execution::eq_index::{EqIndex, EqIndexKind};
use crate::table_manager::TableManager;
use shamir_engine_query::query::filter::Filter;
use shamir_engine_query::query::filter::{filter_value_to_inner, FilterValue};
use shamir_engine_query::query::read::{exec, ReadQuery};
use shamir_index::backend::{FtsMode, IndexQuery};
use shamir_index::base_index::index_definition::PlannedIndex;
use shamir_index::expr::IndexExpr;
use shamir_index::kind::IndexKind;
use shamir_index::vector::SearchOpts;
use shamir_query_types::read::{FieldTarget, NullsOrder, OrderByItem, OrderDirection};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_types::core::interner::Interner;
use shamir_types::core::sort_codec;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use std::cmp::Ordering;

/// The record-source `IdPath` of a filter leaf's field target, as raw ids.
/// Output-slot and record-identity targets have no storage path and yield
/// `None` (never coerced to a field key).
fn target_source_ids(field: &FieldTarget) -> Option<Vec<u64>> {
    match field {
        FieldTarget::Source(path) => Some(path.segments().iter().map(|id| id.get()).collect()),
        _ => None,
    }
}

/// Whether a functional index of `kind` holds the results of `expr_op` applied
/// to the field at `path`.
fn computes(kind: &IndexKind, expr_op: &str, path: &[u64]) -> bool {
    let IndexKind::Functional(config) = kind else {
        return false;
    };
    let (name, inner) = match &config.expr {
        IndexExpr::Lower(inner) => ("lower", inner),
        IndexExpr::Upper(inner) => ("upper", inner),
        IndexExpr::Trim(inner) => ("trim", inner),
        IndexExpr::Length(inner) => ("length", inner),
        IndexExpr::Scalar { name, inner } => (name.as_str(), inner),
        _ => return false,
    };
    name == expr_op && matches!(&**inner, IndexExpr::Field(field) if field.as_slice() == path)
}

/// The big integer a string literal also stands for: a filter carries one as
/// text, and a record stores it as a number. Parsed as the row-by-row
/// comparison parses it.
fn large_integer(literal: &str) -> Option<InnerValue> {
    if literal.contains('_') {
        return None;
    }
    let number = InnerValue::Big(literal.parse().ok()?);
    matches!(&number, InnerValue::Big(n) if i64::try_from(n).is_err()).then_some(number)
}

/// One lookup set per stored form an equality with `value` matches.
fn equality_lookups(value: &FilterValue) -> Option<Vec<Vec<InnerValue>>> {
    let literal = filter_value_to_inner(value)?;
    let number = match &literal {
        InnerValue::Str(text) => large_integer(text),
        _ => None,
    };
    Some(
        std::iter::once(literal)
            .chain(number)
            .map(|form| vec![form])
            .collect(),
    )
}

/// #2725: drop duplicate physical lookup forms, keeping the FIRST occurrence
/// order. `lookup_equal` unions the ids each form returns anyway, so a
/// repeated form only re-searches the index and re-walks the same id list —
/// D repeats of a key with P rows under it cost D×P visits instead of P.
/// Distinct numeric representations of one value (`Int(7)` vs `Float(7.0)`)
/// are different physical keys and are all kept.
fn dedup_lookup_sets(sets: Vec<Vec<InnerValue>>) -> Vec<Vec<InnerValue>> {
    sets.into_iter()
        .collect::<shamir_collections::TSet<_>>()
        .into_iter()
        .collect()
}

/// Whether nulls, absent fields among them, come first under this item.
pub(in crate::read) fn nulls_come_first(item: &OrderByItem) -> bool {
    let default = match item.direction {
        OrderDirection::Asc => NullsOrder::Last,
        OrderDirection::Desc => NullsOrder::First,
    };
    item.nulls.unwrap_or(default) == NullsOrder::First
}

/// `try_plan_keyset_seek`'s eligibility result: `(index, encoded_key,
/// seek_record_id, limit, direction)`.
type KeysetSeekPlan = (
    PlannedIndex,
    Vec<u8>,
    Option<RecordId>,
    usize,
    OrderDirection,
);

impl TableManager {
    // ============================================================================
    // Index scan planning
    // ============================================================================

    #[doc(hidden)]
    pub async fn try_plan_index2(
        &self,
        filter: &Filter,
        interner: &shamir_types::core::interner::Interner,
    ) -> shamir_storage::error::DbResult<Option<super::super::execution::candidate_set::CandidateSet>>
    {
        let _ = interner;
        if self.index2_registry().is_empty() {
            return Ok(None);
        }
        let registry = self.index2_registry();

        match filter {
            Filter::Fts {
                field,
                query,
                mode,
                limit,
            } => {
                let Some(interned) = target_source_ids(field) else {
                    return Ok(None);
                };
                // P0-3a (#1038): if the FTS backend is being dropped, fall back to None
                // (caller will try other index types or full scan).
                let lease = match registry.lease_by_field_and_kind(&interned, "fts").await {
                    Err(DbError::IndexDrainInProgress(_)) => return Ok(None),
                    Err(_e) => return Ok(None), // Other errors: fall back to full scan
                    Ok(Some(lease)) => lease,
                    Ok(None) => return Ok(None),
                };
                let backend = lease.backend;
                let tokens = backend.tokenize_query(query).map_err(DbError::from)?;
                let fts_mode = if mode == "or" {
                    FtsMode::OrAny
                } else {
                    FtsMode::AndAll
                };
                // Forward only the filter-level cap: materialization and validation drop
                // candidates before pagination, so pushing the query limit here could
                // leave too few matches.
                let result = backend
                    .lookup(IndexQuery::Fts {
                        tokens,
                        mode: fts_mode,
                        limit: limit.map(|k| k as usize),
                    })
                    .await
                    .map_err(DbError::from)?;
                Ok(Some(result.into()))
            }
            Filter::VectorSimilarity {
                field,
                query,
                k,
                ef_search,
                oversample,
            } => {
                let Some(interned) = target_source_ids(field) else {
                    return Ok(None);
                };
                // A vector predicate has no scan equivalent: lease failures
                // must remain typed errors, never become a True full scan.
                let lease = match registry.lease_by_field_and_kind(&interned, "vector").await {
                    Err(e) => return Err(e),
                    Ok(Some(lease)) => lease,
                    Ok(None) => return Ok(None),
                };
                let backend = lease.backend;
                let result = backend
                    .lookup(IndexQuery::Vector {
                        vec: query.clone(),
                        k: *k,
                        opts: SearchOpts {
                            ef_search: *ef_search,
                            oversample: *oversample,
                        },
                    })
                    .await
                    .map_err(DbError::from)?;
                Ok(Some(result.into()))
            }
            Filter::Computed {
                expr_op,
                field,
                cmp,
                value,
                expr_args,
            } if cmp == "eq" && expr_args.as_ref().is_none_or(|args| args.is_empty()) => {
                let Some(interned) = target_source_ids(field) else {
                    return Ok(None);
                };
                // P0-3a (#1038): if the functional backend is being dropped, fall back to None
                // (caller will try other index types or full scan).
                let lease = match registry
                    .lease_matching(&interned, "functional", |kind| {
                        computes(kind, expr_op, &interned)
                    })
                    .await
                {
                    Err(DbError::IndexDrainInProgress(_)) => return Ok(None),
                    Err(_e) => return Ok(None), // Other errors: fall back to full scan
                    Ok(Some(lease)) => lease,
                    Ok(None) => return Ok(None),
                };
                let backend = lease.backend;
                let Some(resolved) = filter_value_to_inner(value) else {
                    return Ok(None);
                };
                // The index stores a missing field as null; a scan does not match it.
                if matches!(resolved, InnerValue::Null) {
                    return Ok(None);
                }
                let canonical =
                    shamir_index::functional_backend::FunctionalBackend::hash_value(&resolved);
                let result = backend
                    .lookup(IndexQuery::Point {
                        keys: smallvec::smallvec![canonical],
                    })
                    .await
                    .map_err(DbError::from)?;
                Ok(Some(result.into()))
            }
            _ => Ok(None),
        }
    }

    /// Try to find an index that can satisfy (part of) the filter.
    ///
    /// Returns `Some((planned_index, lookup_value_sets, residual_filter))`:
    /// - `lookup_value_sets` — one set per lookup (Eq -> 1 set, In -> N sets)
    /// - Each set is passed to `lookup_planned` separately, results are unioned
    pub fn try_plan_index_scan(
        &self,
        filter: &Filter,
        interner: &Interner,
    ) -> Option<(EqIndex, Vec<Vec<InnerValue>>, Option<Filter>)> {
        match filter {
            // Simple Eq: one lookup
            Filter::Eq { field, value } | Filter::FieldEq { field, value } => {
                let sets = equality_lookups(value)?;
                let field_path = target_source_ids(field)?;
                let idx = self.plan_equality_index(&field_path)?;
                Some((idx, sets, None))
            }

            // In: multiple lookups, union results
            Filter::In { field, values } => {
                let field_path = target_source_ids(field)?;
                let idx = self.plan_equality_index(&field_path)?;

                let mut sets = Vec::with_capacity(values.len());
                for v in values {
                    sets.extend(equality_lookups(v)?);
                }
                // #2725: dedup physical keys before the lookups, keeping the
                // first-occurrence order.
                let sets = idx.dedup(sets);
                if sets.is_empty() {
                    return None;
                }
                Some((idx, sets, None))
            }

            // And: extract Eq/In conditions, try to match indexes
            Filter::And { filters } => self.try_plan_and_index_scan(filters, interner),

            _ => None,
        }
    }

    /// Find a hash or unique index on the single field `field_path`.
    ///
    /// F-72 (#899, P0): uses `iter_indexes_ready` (state-filtered), NOT the
    /// raw `iter_indexes` — a `Building` definition (CREATE INDEX backfill
    /// still in flight) must be invisible to this planner lookup, or a
    /// concurrent Eq/In query could be routed to a half-populated index and
    /// silently miss rows. See `IndexManager::create_index_from_records`'s
    /// doc for the full register/backfill/flip sequence this gates.
    pub fn find_single_field_index(&self, field_path: &[u64]) -> Option<u64> {
        self.plan_keyed_index(&[field_path])
            .map(|(index, _)| index.name_interned())
    }

    /// [`find_single_field_index`](Self::find_single_field_index) for a
    /// lookup: it also names the instance, for
    /// [`lookup_planned`](shamir_index::base_index::index_manager::IndexManager::lookup_planned).
    pub fn plan_single_field_index(&self, field_path: &[u64]) -> Option<PlannedIndex> {
        self.index_manager_ref()
            .iter_indexes_ready()
            .find(|def| def.paths.len() == 1 && def.paths[0].path == field_path)
            .map(|def| def.planned())
    }

    /// Try to plan an index scan from an And filter.
    fn try_plan_and_index_scan(
        &self,
        filters: &[Filter],
        _interner: &Interner,
    ) -> Option<(EqIndex, Vec<Vec<InnerValue>>, Option<Filter>)> {
        // Collect indexable conditions: (filter_index, field_path, lookup_sets)
        // Eq -> 1 set, In -> N sets
        struct IndexableItem {
            filter_idx: usize,
            field_path: Vec<u64>,
            lookup_sets: Vec<Vec<InnerValue>>,
        }

        let mut items: Vec<IndexableItem> = Vec::new();
        for (i, f) in filters.iter().enumerate() {
            match f {
                Filter::Eq { field, value } | Filter::FieldEq { field, value } => {
                    if let Some(lookup_sets) = equality_lookups(value) {
                        if let Some(fp) = target_source_ids(field) {
                            items.push(IndexableItem {
                                filter_idx: i,
                                field_path: fp,
                                lookup_sets,
                            });
                        }
                    }
                }
                Filter::In { field, values } => {
                    if let Some(fp) = target_source_ids(field) {
                        let mut sets = Vec::new();
                        let mut all_literal = true;
                        for v in values {
                            if let Some(forms) = equality_lookups(v) {
                                sets.extend(forms);
                            } else {
                                all_literal = false;
                                break;
                            }
                        }
                        if all_literal && !sets.is_empty() {
                            // #2725: dedup physical keys before the lookups,
                            // keeping the first-occurrence order and every
                            // distinct numeric form (the chosen index dedups
                            // again by its own effective keys at point of
                            // use).
                            let lookup_sets = dedup_lookup_sets(sets);
                            items.push(IndexableItem {
                                filter_idx: i,
                                field_path: fp,
                                lookup_sets,
                            });
                        }
                    }
                }
                _ => {}
            }
        }

        if items.is_empty() {
            return None;
        }

        // Composite indexes first (Eq-only, each path covered by exactly one
        // Eq). `plan_keyed_index` and the sorted lookup see ready ones only.
        let singles: Vec<&IndexableItem> = items
            .iter()
            .filter(|item| item.lookup_sets.len() == 1)
            .collect();
        let manager = self.index_manager_ref();
        let composites = manager
            .iter_indexes_ready()
            .chain(
                manager
                    .iter_unique_indexes()
                    .filter(|def| def.state == shamir_index::IndexState::Ready),
            )
            .filter(|def| def.paths.len() > 1);
        for def in composites {
            let covering: Option<Vec<&&IndexableItem>> = def
                .paths
                .iter()
                .map(|path| singles.iter().find(|it| it.field_path == path.path))
                .collect();
            let Some(covering) = covering else { continue };
            let fields: Vec<&[u64]> = covering.iter().map(|it| it.field_path.as_slice()).collect();
            let Some((index, _)) = self.plan_keyed_index(&fields) else {
                continue;
            };
            let values = covering
                .iter()
                .map(|it| it.lookup_sets[0][0].clone())
                .collect();
            let consumed: Vec<usize> = covering.iter().map(|it| it.filter_idx).collect();
            let residual = Self::build_residual(filters, &consumed);
            return Some((index, vec![values], residual));
        }

        // Single-field indexes (Eq or In): a unique one is the most selective.
        let planned: Vec<(EqIndex, &IndexableItem)> = items
            .iter()
            .filter_map(|item| Some((self.plan_equality_index(&item.field_path)?, item)))
            .collect();
        let (index, item) = [EqIndexKind::Unique, EqIndexKind::Hash, EqIndexKind::Sorted]
            .iter()
            .find_map(|kind| planned.iter().find(|(index, _)| index.kind() == *kind))?;
        // #2725: dedup only here, at the point of use — the exact sets above
        // keep the And compound (composite) eligibility checks unchanged.
        let lookup_sets = index.dedup(item.lookup_sets.clone());
        let residual = Self::build_residual(filters, &[item.filter_idx]);
        Some((*index, lookup_sets, residual))
    }

    /// Build residual filter from And children, excluding consumed indices.
    fn build_residual(filters: &[Filter], consumed: &[usize]) -> Option<Filter> {
        let remaining: Vec<Filter> = filters
            .iter()
            .enumerate()
            .filter(|(i, _)| !consumed.contains(i))
            .map(|(_, f)| f.clone())
            .collect();

        match remaining.len() {
            0 => None,
            #[expect(
                clippy::unwrap_used,
                reason = "guard: remaining.len() == 1 guarantees exactly one residual filter"
            )]
            1 => Some(remaining.into_iter().next().unwrap()),
            _ => Some(Filter::And { filters: remaining }),
        }
    }

    /// Try to plan a sorted-index scan for the supported range
    /// filters (`Between`, `Gte`, `Lte`). Returns
    /// `(index, lower_encoded, upper_encoded, residual)` or
    /// `None` if no sorted index applies.
    ///
    /// `lower_encoded` / `upper_encoded` are bytes produced by
    /// `sort_codec` — `None` for an open bound.
    ///
    /// Gt / Lt are intentionally NOT routed here yet — they need an
    /// "exclude exact-match boundary" trick that we'll add in a
    /// follow-up. They fall through to the full-scan path.
    #[allow(clippy::type_complexity)] // scan plan tuple; kept unpacked for caller convenience
    pub fn try_plan_sorted_index_scan(
        &self,
        filter: &Filter,
        _interner: &Interner,
    ) -> Option<(
        PlannedIndex,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<Filter>,
    )> {
        let mgr = self.sorted_indexes();
        if !mgr.has_indexes() {
            return None;
        }

        // F-72 (#899, P0): every arm below uses `find_by_field_ready`
        // (state-filtered), NOT `find_by_field` — see
        // `SortedIndexManager::find_by_field_ready`'s doc for why a
        // `Building` sorted index (CREATE INDEX backfill still in flight)
        // must be invisible to every planner lookup.
        match filter {
            Filter::Between { field, from, to } => {
                let field_path = target_source_ids(field)?;
                let def = mgr.find_by_field_ready(&field_path)?;
                let lo = encode_filter_value_for_sort(from)?;
                let hi = encode_filter_value_for_sort(to)?;
                Some((def.planned(), Some(lo), Some(hi), None))
            }
            Filter::Gte { field, value } => {
                let field_path = target_source_ids(field)?;
                let def = mgr.find_by_field_ready(&field_path)?;
                let lo = encode_filter_value_for_sort(value)?;
                Some((def.planned(), Some(lo), None, None))
            }
            Filter::Lte { field, value } => {
                let field_path = target_source_ids(field)?;
                let def = mgr.find_by_field_ready(&field_path)?;
                let hi = encode_filter_value_for_sort(value)?;
                Some((def.planned(), None, Some(hi), None))
            }
            // Q2: strict-bound variants. We don't try to compute an
            // exclusive byte-suffix successor (encoding-dependent,
            // brittle); instead we use the inclusive Gte/Lte index
            // window and keep the predicate itself as the residual.
            Filter::Gt { field, value } => {
                let field_path = target_source_ids(field)?;
                let def = mgr.find_by_field_ready(&field_path)?;
                let lo = encode_filter_value_for_sort(value)?;
                Some((def.planned(), Some(lo), None, Some(filter.clone())))
            }
            Filter::Lt { field, value } => {
                let field_path = target_source_ids(field)?;
                let def = mgr.find_by_field_ready(&field_path)?;
                let hi = encode_filter_value_for_sort(value)?;
                Some((def.planned(), None, Some(hi), Some(filter.clone())))
            }
            // A match of `abc%…` is a string that starts with `abc`, and
            // those are one run of keys.
            Filter::Like { field, pattern } => {
                let prefix = like_prefix(pattern)?;
                let field_path = target_source_ids(field)?;
                let def = mgr.find_by_field_ready(&field_path)?;
                let mut lo = Vec::new();
                sort_codec::encode_str(&mut lo, prefix);
                let hi = successor(prefix).map(|next| {
                    let mut hi = Vec::new();
                    sort_codec::encode_str(&mut hi, &next);
                    hi
                });
                Some((def.planned(), Some(lo), hi, Some(filter.clone())))
            }
            _ => None,
        }
    }

    /// Try to extract a range predicate from an `And` filter for sorted-index scan.
    ///
    /// Scans the conjuncts of `And([c1, c2, ...])` for a range predicate
    /// (Gt/Gte/Lt/Lte/Between) whose field has a sorted index. If found,
    /// returns `(idx_name, lower_encoded, upper_encoded, residual_filter)`
    /// where the residual is the remaining conjuncts (those not consumed
    /// by the range).
    ///
    /// This bridges the gap where `try_plan_sorted_index_scan` only handles
    /// top-level range predicates, not ranges buried inside AND.
    #[allow(clippy::type_complexity)]
    pub fn try_plan_and_range_index_scan(
        &self,
        filter: &Filter,
        _interner: &Interner,
    ) -> Option<(
        PlannedIndex,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<Filter>,
    )> {
        let filters = match filter {
            Filter::And { filters } => filters,
            _ => return None,
        };

        let mgr = self.sorted_indexes();
        if !mgr.has_indexes() {
            return None;
        }

        // The first conjunct with a range on an indexed field, narrowed by
        // every other range on the same index.
        for (i, conjunct) in filters.iter().enumerate() {
            let Some((index, mut lo, mut hi, range_residual)) =
                self.try_plan_sorted_index_scan(conjunct, _interner)
            else {
                continue;
            };
            for other in &filters[i + 1..] {
                let Some((same, other_lo, other_hi, _)) =
                    self.try_plan_sorted_index_scan(other, _interner)
                else {
                    continue;
                };
                if same.name_interned == index.name_interned {
                    lo = tighter(lo, other_lo, Ordering::Greater);
                    hi = tighter(hi, other_hi, Ordering::Less);
                }
            }
            // The other ranges stay in the residual, with the strict
            // predicate of a Gt/Lt.
            let mut remaining: Vec<Filter> = filters
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, f)| f.clone())
                .collect();
            remaining.extend(range_residual);

            let residual = match remaining.len() {
                0 => None,
                #[expect(
                    clippy::unwrap_used,
                    reason = "guard: remaining.len() == 1 guarantees exactly one residual filter"
                )]
                1 => Some(remaining.into_iter().next().unwrap()),
                _ => Some(Filter::And { filters: remaining }),
            };

            return Some((index, lo, hi, residual));
        }

        None
    }

    /// Eligibility check for the ORDER BY + LIMIT K fast path
    /// (both ASC and DESC).
    ///
    /// Returns `Some((sorted_index_name, take, skip, direction))`
    /// when the query is:
    ///
    /// - `order_by: { items: [single_item] }` (either direction)
    /// - `pagination: LimitOffset` with a finite `limit` (paged form
    ///   normalised through `pagination.resolve()`)
    /// - no `where`, `group_by`, `select.distinct`, `count_total`,
    ///   no aggregate items in `select`
    /// - a sorted index covers the order_by field
    ///
    /// The fast path materialises only `skip + take` index entries
    /// in the requested order (asc via `lookup_first_k`, desc via
    /// `lookup_last_k`), then projects.
    pub fn try_plan_order_limit_fast_path(
        &self,
        query: &ReadQuery,
        interner: &Interner,
    ) -> Option<(PlannedIndex, usize, usize, OrderDirection)> {
        self.try_plan_order_limit_fast_path_with_context(query, interner, None)
    }

    pub(crate) fn try_plan_order_limit_fast_path_with_context(
        &self,
        query: &ReadQuery,
        _interner: &Interner,
        _ctx: Option<&shamir_engine_query::query::filter::FilterContext<'_>>,
    ) -> Option<(PlannedIndex, usize, usize, OrderDirection)> {
        // Shape guards.
        if query.r#where.is_some()
            || query.group_by.is_some()
            || query.select.distinct
            || query.count_total
            || exec::has_aggregates(&query.select)
        {
            return None;
        }
        if query.pagination.keyset().is_some() {
            return None;
        }
        let order_by = query.order_by.as_ref()?;
        if order_by.items.len() != 1 {
            return None;
        }
        let item = &order_by.items[0];
        // Pagination must yield a finite take.
        let (skip, take_opt) = query.pagination.resolve();
        let take = take_opt? as usize;
        if take == 0 {
            return None;
        }
        let skip = skip as usize;

        // Sorted index must cover the order_by field.
        let mgr = self.sorted_indexes();
        if !mgr.has_indexes() {
            return None;
        }
        let field_path: Vec<u64> = target_source_ids(&item.field)?;
        // F-72 (#899, P0): state-filtered (`find_by_field_ready`, not
        // `find_by_field`) — a `Building` sorted index must be invisible to
        // this fast-path eligibility check, same as every other planner
        // lookup in this file.
        let def = mgr.find_by_field_ready(&field_path)?;
        // Rows without a value have no posting to come first with.
        // A loaded index not yet counted is planned: the read counts it.
        if nulls_come_first(item) && !mgr.may_hold_every_row(def.name_interned) {
            return None;
        }

        Some((def.planned(), take, skip, item.direction))
    }

    /// Eligibility check for the keyset-seek (Pagination::After) fast path.
    ///
    /// Returns `Some((index_name, encoded_key, limit, direction))` when the
    /// query shape matches the ORDER BY + LIMIT K fast path AND additionally
    /// carries `Pagination::After { key: [single_value], limit }`.
    ///
    /// MVP: only single-column seek keys are supported (key.len() == 1).
    /// Multi-element keys return `None` so the query falls through to the
    /// full-scan path (correct, just not optimised).
    pub fn try_plan_keyset_seek(
        &self,
        query: &ReadQuery,
        interner: &Interner,
    ) -> Option<KeysetSeekPlan> {
        self.try_plan_keyset_seek_with_interner(query, interner, None)
    }

    pub(crate) fn try_plan_keyset_seek_with_interner(
        &self,
        query: &ReadQuery,
        _interner: &Interner,
        _ctx: Option<&shamir_engine_query::query::filter::FilterContext<'_>>,
    ) -> Option<KeysetSeekPlan> {
        // Same shape guards as the ORDER BY + LIMIT K fast path.
        if query.r#where.is_some()
            || query.group_by.is_some()
            || query.select.distinct
            || query.count_total
            || exec::has_aggregates(&query.select)
        {
            return None;
        }
        let order_by = query.order_by.as_ref()?;
        if order_by.items.len() != 1 {
            return None;
        }
        let item = &order_by.items[0];

        // Must be keyset pagination.
        let (key, limit_opt) = query.pagination.keyset()?;
        // MVP: single-column seek key only.
        if key.len() != 1 {
            return None;
        }
        let limit = limit_opt? as usize;
        if limit == 0 {
            return None;
        }

        // Sorted index must cover the order_by field.
        let mgr = self.sorted_indexes();
        if !mgr.has_indexes() {
            return None;
        }
        let field_path: Vec<u64> = target_source_ids(&item.field)?;
        // F-72 (#899, P0): state-filtered (`find_by_field_ready`, not
        // `find_by_field`) — a `Building` sorted index must be invisible to
        // this fast-path eligibility check, same as every other planner
        // lookup in this file.
        let def = mgr.find_by_field_ready(&field_path)?;

        // Encode the single seek value.
        let encoded_key = encode_dval_for_sort(&key[0])?;

        // Task #537: the optional record-id tie-breaker. `None` for old
        // clients that don't echo it back → today's skip-all-ties behavior.
        let after_id = query.pagination.after_id().copied();

        Some((def.planned(), encoded_key, after_id, limit, item.direction))
    }
}

/// The literal text a `like` pattern starts with; `None` when it starts with
/// a wildcard.
fn like_prefix(pattern: &str) -> Option<&str> {
    let end = pattern.find(['%', '_']).unwrap_or(pattern.len());
    pattern.get(..end).filter(|prefix| !prefix.is_empty())
}

/// The first string after every string that starts with `prefix`; `None`
/// when there is none.
fn successor(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        // The surrogate block holds no `char`.
        let next = if last == '\u{D7FF}' {
            Some('\u{E000}')
        } else {
            char::from_u32(last as u32 + 1)
        };
        if let Some(next) = next {
            chars.push(next);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

/// Of two bounds on one side, the one that admits less: `wins` is how the
/// better one compares to the other.
fn tighter(a: Option<Vec<u8>>, b: Option<Vec<u8>>, wins: Ordering) -> Option<Vec<u8>> {
    match (a, b) {
        (Some(a), Some(b)) if sort_codec::compare_keys(&b, &a) == wins => Some(b),
        (a, b) => a.or(b),
    }
}

/// Encode a scalar `FilterValue` with `sort_codec` so range bounds
/// can be compared to physical sorted-index keys. Returns `None` for
/// values that can't be indexed (NaN floats, non-scalars).
pub(crate) fn encode_filter_value_for_sort(value: &FilterValue) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    match value {
        FilterValue::Int(i) => sort_codec::encode_i64(&mut buf, *i),
        FilterValue::Float(f) => sort_codec::encode_f64(&mut buf, *f).ok()?,
        FilterValue::String(s) => sort_codec::encode_str(&mut buf, s),
        FilterValue::Bool(b) => sort_codec::encode_bool(&mut buf, *b),
        FilterValue::Null => sort_codec::encode_null(&mut buf),
        FilterValue::Binary(b) => sort_codec::encode_bytes(&mut buf, b),
        _ => return None,
    }
    Some(buf)
}

/// Encode a scalar `DVal` with `sort_codec` — the keyset-seek analogue of
/// `encode_query_value_for_sort`. `Pagination::After.key` is now `&[DVal]`,
/// so keyset seek values arrive as admissible scalar `DVal`s. Returns `None`
/// for values that can't be indexed (NaN floats, arrays, maps, executable
/// and reflective-key nodes).
pub(crate) fn encode_dval_for_sort(value: &DVal) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    match value {
        DVal::Int(i) => sort_codec::encode_i64(&mut buf, *i),
        DVal::Uint(u) => sort_codec::encode_u64(&mut buf, *u),
        DVal::Float(f) => sort_codec::encode_f64(&mut buf, *f).ok()?,
        DVal::String(s) => sort_codec::encode_str(&mut buf, s),
        DVal::Bool(b) => sort_codec::encode_bool(&mut buf, *b),
        DVal::Null => sort_codec::encode_null(&mut buf),
        DVal::Binary(b) => sort_codec::encode_bytes(&mut buf, b),
        _ => return None,
    }
    Some(buf)
}

/// Encode a scalar `QueryValue` with `sort_codec` — the keyset-seek
/// analogue of `encode_filter_value_for_sort`. Returns `None` for
/// values that can't be indexed (NaN floats, Dec/List/Set/Map).
/// `Big` encodes as i64 when it fits, else as u64 when it fits, otherwise
/// returns `None`.
pub(crate) fn encode_query_value_for_sort(value: &QueryValue) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    match value {
        QueryValue::Int(i) => sort_codec::encode_i64(&mut buf, *i),
        QueryValue::F64(f) => sort_codec::encode_f64(&mut buf, *f).ok()?,
        QueryValue::Str(s) => sort_codec::encode_str(&mut buf, s),
        QueryValue::Bool(b) => sort_codec::encode_bool(&mut buf, *b),
        QueryValue::Null => sort_codec::encode_null(&mut buf),
        QueryValue::Bin(b) => sort_codec::encode_bytes(&mut buf, b),
        QueryValue::Big(v) => {
            if let Ok(int) = i64::try_from(v.clone()) {
                sort_codec::encode_i64(&mut buf, int);
            } else if let Ok(uint) = u64::try_from(v.clone()) {
                sort_codec::encode_u64(&mut buf, uint);
            } else {
                return None;
            }
        }
        _ => return None,
    }
    Some(buf)
}
