//! The rows an index names for a condition: a superset of the rows that match
//! it, so the caller checks the whole condition on each of them.

use shamir_engine_query::query::filter::Filter;
use shamir_index::base_index::index_definition::PlannedIndex;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_set_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::execution::eq_index::EqIndex;
use crate::table_manager::TableManager;

enum Branch {
    Equal(EqIndex, Vec<Vec<InnerValue>>),
    Range(PlannedIndex, Option<Vec<u8>>, Option<Vec<u8>>),
}

impl TableManager {
    fn plan_branch(&self, filter: &Filter, interner: &Interner) -> Option<Branch> {
        if let Some((index, sets, _)) = self.try_plan_index_scan(filter, interner) {
            return Some(Branch::Equal(index, sets));
        }
        self.try_plan_sorted_index_scan(filter, interner)
            .or_else(|| self.try_plan_and_range_index_scan(filter, interner))
            .map(|(index, lo, hi, _)| Branch::Range(index, lo, hi))
    }

    /// One plan per branch of `filter` (an `or` has several); `None` when
    /// some branch has no index.
    fn plan_branches(&self, filter: &Filter, interner: &Interner) -> Option<Vec<Branch>> {
        let mut pending = vec![filter];
        let mut branches = Vec::new();
        while let Some(filter) = pending.pop() {
            match filter {
                Filter::Or { filters } if !filters.is_empty() => pending.extend(filters),
                _ => branches.push(self.plan_branch(filter, interner)?),
            }
        }
        Some(branches)
    }

    /// Whether [`Self::index_candidates`] can answer `filter`.
    pub(in crate::read) fn has_index_candidates(
        &self,
        filter: &Filter,
        interner: &Interner,
    ) -> bool {
        self.plan_branches(filter, interner).is_some()
    }

    /// The ids of the rows that can match `filter`, in the order an indexed
    /// read of it answers them; `None` when the indexes cannot tell and the
    /// caller has to scan.
    pub(crate) async fn index_candidates(
        &self,
        filter: &Filter,
        interner: &Interner,
    ) -> DbResult<Option<Vec<RecordId>>> {
        let Some(branches) = self.plan_branches(filter, interner) else {
            return Ok(None);
        };
        // One equality keeps the order of its value sets, as its read does;
        // everything else is ascending.
        let by_sets = matches!(branches.as_slice(), [Branch::Equal(..)]);
        let mut ids: Vec<RecordId> = Vec::new();
        for branch in branches {
            match branch {
                Branch::Equal(index, sets) => {
                    for values in sets {
                        let Some(found) = self.lookup_equal(index, &values).await? else {
                            return Ok(None);
                        };
                        ids.extend(found.iter().copied());
                    }
                }
                Branch::Range(index, lo, hi) => {
                    let sorted = self.sorted_indexes();
                    match sorted
                        .lookup_range(index.name_interned, lo.as_deref(), hi.as_deref())
                        .await
                    {
                        Ok(found) if sorted.is_current(index) => ids.extend(found),
                        Ok(_) | Err(DbError::IndexDrainInProgress(_)) => return Ok(None),
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        if by_sets {
            let mut seen = new_set_wc(ids.len());
            ids.retain(|id| seen.insert(*id));
        } else {
            ids.sort_unstable();
            ids.dedup();
        }
        Ok(Some(ids))
    }
}
