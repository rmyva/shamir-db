//! Text search next to other conditions: `And([Fts, ...residual])`.
//!
//! The index decides which rows match the words, exactly as for a bare `Fts`;
//! the per-row form compares words literally and would give another answer
//! under a stemming tokenizer.

use std::time::Instant;

use shamir_collections::TFxSet;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::{compile_filter_with_context, Filter};
use shamir_engine_query::query::read::{CorruptRecordRef, QueryResult, ReadQuery};
use shamir_storage::error::DbResult;
use shamir_types::core::interner::Interner;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;

use crate::read::dispatch::explain::contains_vector_similarity;
use crate::read::numeric_row::RowContract;
use crate::table_manager::TableManager;

/// Above this many text matches the other conditions are asked for an index
/// too, so that rows they exclude are not loaded.
const NARROW_ABOVE: usize = 256;

/// The rows an index found for the words, best match first, and what is left
/// to check on each of them.
struct TextCandidates {
    rids: Vec<RecordId>,
    ranked: bool,
    residual: Option<Filter>,
    limit: Option<usize>,
}

/// Conjuncts of `filter`, nested `And`s included. `None` unless there are at
/// least two and one of them is a text search.
fn text_conjuncts(filter: &Filter) -> Option<Vec<&Filter>> {
    fn collect<'f>(filter: &'f Filter, out: &mut Vec<&'f Filter>) {
        match filter {
            Filter::And { filters } => filters.iter().for_each(|f| collect(f, out)),
            other => out.push(other),
        }
    }
    if !matches!(filter, Filter::And { .. }) || contains_vector_similarity(filter) {
        return None;
    }
    let mut conjuncts = Vec::new();
    collect(filter, &mut conjuncts);
    conjuncts
        .iter()
        .any(|f| matches!(f, Filter::Fts { .. }))
        .then_some(conjuncts)
}

impl TableManager {
    /// Whether [`Self::read_text_scan`] would answer `filter` from an index.
    pub(crate) async fn text_index_answers(&self, filter: &Filter) -> bool {
        for conjunct in text_conjuncts(filter).unwrap_or_default() {
            let Filter::Fts { field, .. } = conjunct else {
                continue;
            };
            let shamir_query_types::read::FieldTarget::Source(path) = field else {
                continue;
            };
            let ids: Vec<u64> = path.segments().iter().map(|id| id.get()).collect();
            let lease = self
                .index2_registry()
                .lease_by_field_and_kind(&ids, "fts")
                .await;
            if matches!(lease, Ok(Some(_))) {
                return true;
            }
        }
        false
    }

    /// Answer every text conjunct that has an index from it: the first gives
    /// the order, the others only narrow. `None` when no text index is ready.
    async fn plan_text_candidates(
        &self,
        filter: &Filter,
        interner: &Interner,
    ) -> DbResult<Option<TextCandidates>> {
        let Some(conjuncts) = text_conjuncts(filter) else {
            return Ok(None);
        };
        let mut found: Option<(Vec<RecordId>, bool)> = None;
        let mut limit: Option<usize> = None;
        let mut rest = Vec::new();
        for conjunct in conjuncts {
            let Filter::Fts {
                field,
                query,
                mode,
                limit: cap,
            } = conjunct
            else {
                rest.push(conjunct.clone());
                continue;
            };
            // A cap counts rows of the answer, so it waits for the residual.
            let uncapped = Filter::Fts {
                field: field.clone(),
                query: query.clone(),
                mode: mode.clone(),
                limit: None,
            };
            let Some(set) = self.try_plan_index2(&uncapped, interner).await? else {
                rest.push(conjunct.clone());
                continue;
            };
            if let Some(cap) = cap {
                let cap = *cap as usize;
                limit = Some(limit.map_or(cap, |l| l.min(cap)));
            }
            match &mut found {
                None => found = Some((set.rids, set.ranked)),
                Some((rids, _)) => {
                    let also: TFxSet<RecordId> = set.rids.into_iter().collect();
                    rids.retain(|id| also.contains(id));
                }
            }
        }
        let Some((mut rids, ranked)) = found else {
            return Ok(None);
        };
        let residual = match rest.len() {
            0 => None,
            1 => rest.pop(),
            _ => Some(Filter::And { filters: rest }),
        };
        if let Some(residual) = residual.as_ref().filter(|_| rids.len() > NARROW_ABOVE) {
            if let Some(allowed) = self.indexed_superset(residual, interner).await? {
                rids.retain(|id| allowed.contains(id));
            }
        }
        Ok(Some(TextCandidates {
            rids,
            ranked,
            residual,
            limit,
        }))
    }

    /// Every row that can satisfy `filter`, when a regular index knows them.
    /// It may hold more rows: the caller still checks `filter`.
    async fn indexed_superset(
        &self,
        filter: &Filter,
        interner: &Interner,
    ) -> DbResult<Option<TFxSet<RecordId>>> {
        let Some((index, lookup_sets, _leftover)) = self.try_plan_index_scan(filter, interner)
        else {
            return Ok(None);
        };
        let mut allowed = TFxSet::default();
        for values in &lookup_sets {
            match self
                .index_manager_ref()
                .lookup_planned(index, values)
                .await?
            {
                Some(ids) => allowed.extend(ids.iter().copied()),
                // The index changed since the plan: a part is not a superset.
                None => return Ok(None),
            }
        }
        Ok(Some(allowed))
    }

    /// Text search with other conditions, best match first. `None` when the
    /// filter has another shape or no text index is ready: the caller scans.
    pub(crate) async fn read_text_scan(
        &self,
        query: &ReadQuery,
        filter: &Filter,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<Option<QueryResult>> {
        let Some(found) = self.plan_text_candidates(filter, interner).await? else {
            return Ok(None);
        };
        let residual = found
            .residual
            .as_ref()
            .map(|f| compile_filter_with_context(f, ctx));
        let scanned = found.rids.len() as u64;
        let raw = self.get_many_bytes(&found.rids).await?;
        let mut corrupt = Vec::new();
        let mut rows = Vec::new();
        for (id, bytes) in found.rids.into_iter().zip(raw) {
            if found.limit.is_some_and(|limit| rows.len() >= limit) {
                break;
            }
            let Some(bytes) = bytes else { continue };
            let passes = match (&residual, RecordView::new(&bytes)) {
                (Some(node), Ok(view)) => node.matches(&view, ctx),
                (None, Ok(_)) => true,
                (_, Err(_)) => {
                    corrupt.push(CorruptRecordRef {
                        table: self.name().to_string(),
                        id,
                    });
                    false
                }
            };
            if passes {
                rows.push((id, bytes));
            }
        }
        let tag = if found.ranked {
            "index2_ranked"
        } else {
            "index2"
        };
        let mut result = Box::pin(
            self.postprocess_candidates(query, ctx, interner, rows, tag, start, corrupt, contract),
        )
        .await?;
        if let Some(stats) = result.stats.as_mut() {
            stats.records_scanned = scanned;
        }
        Ok(Some(result))
    }
}
