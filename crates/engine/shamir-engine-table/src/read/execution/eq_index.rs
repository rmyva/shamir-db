//! An index that answers an equality on a field, whatever its family.

use std::sync::Arc;

use shamir_index::base_index::index_definition::PlannedIndex;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::sort_codec;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::TableManager;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqIndexKind {
    Hash,
    Unique,
    Sorted,
}

/// The definition a lookup was planned on.
#[derive(Clone, Copy, Debug)]
pub struct EqIndex {
    pub(crate) planned: PlannedIndex,
    pub(crate) kind: EqIndexKind,
}

impl EqIndex {
    pub(crate) fn new(planned: PlannedIndex, kind: EqIndexKind) -> Self {
        Self { planned, kind }
    }

    /// #2725: drop duplicate lookup sets, keeping the first-occurrence
    /// order. Hash and unique probes are deduped by canonical key, so
    /// distinct numeric forms of one value (`Int(7)` vs `F64(7.0)`) collapse
    /// into one lookup; a sorted probe is deduped by the key ranges its scan
    /// actually expands to (`sort_codec::comparison_ranges`). A set with no
    /// key is kept (the lookup itself answers `None`).
    pub(crate) fn dedup(self, mut sets: Vec<Vec<InnerValue>>) -> Vec<Vec<InnerValue>> {
        match self.kind {
            EqIndexKind::Hash | EqIndexKind::Unique => {
                let mut seen = shamir_collections::TSet::<Vec<u8>>::default();
                sets.retain(|values| {
                    shamir_index::base_index::index_keys::canonical_from_values(values)
                        .is_none_or(|key| seen.insert(key))
                });
            }
            EqIndexKind::Sorted => {
                let mut seen = shamir_collections::TSet::default();
                sets.retain(|values| {
                    values.first().and_then(sort_key).is_none_or(|key| {
                        seen.insert(sort_codec::comparison_ranges(Some(&key), Some(&key)))
                    })
                });
            }
        }
        sets
    }

    pub fn name_interned(&self) -> u64 {
        self.planned.name_interned
    }

    pub fn kind(&self) -> EqIndexKind {
        self.kind
    }
}

// Test oracle (#2725): physical index lookups issued on this thread.
#[cfg(test)]
thread_local! {
    pub(crate) static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl TableManager {
    /// A ready hash or unique index on exactly these field paths, in the
    /// index's own order. `fields` gives the position of each path.
    pub(crate) fn plan_keyed_index(&self, fields: &[&[u64]]) -> Option<(EqIndex, Vec<usize>)> {
        let manager = self.index_manager_ref();
        let hash = manager
            .iter_indexes_ready()
            .map(|def| (EqIndexKind::Hash, def));
        let unique = manager
            .iter_unique_indexes()
            .filter(|def| def.state == shamir_index::IndexState::Ready)
            .map(|def| (EqIndexKind::Unique, def));
        hash.chain(unique).find_map(|(kind, def)| {
            if def.paths.len() != fields.len() {
                return None;
            }
            let order = def
                .paths
                .iter()
                .map(|item| fields.iter().position(|field| *field == item.path))
                .collect::<Option<Vec<_>>>()?;
            Some((EqIndex::new(def.planned(), kind), order))
        })
    }

    /// An index that answers `field = value`: hash, else unique, else sorted.
    pub fn plan_equality_index(&self, field_path: &[u64]) -> Option<EqIndex> {
        if let Some((index, _)) = self.plan_keyed_index(&[field_path]) {
            return Some(index);
        }
        let sorted = self.sorted_indexes();
        if !sorted.has_indexes() {
            return None;
        }
        let def = sorted.find_by_field_ready(field_path)?;
        Some(EqIndex::new(def.planned(), EqIndexKind::Sorted))
    }

    /// The rows the index holds under `values`; `None` when it cannot tell
    /// and the caller has to scan.
    pub async fn lookup_equal(
        &self,
        index: EqIndex,
        values: &[InnerValue],
    ) -> DbResult<Option<Arc<[RecordId]>>> {
        #[cfg(test)]
        LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
        let manager = self.index_manager_ref();
        match index.kind {
            EqIndexKind::Hash => manager.lookup_planned(index.planned, values).await,
            EqIndexKind::Unique => manager.lookup_unique_planned(index.planned, values).await,
            EqIndexKind::Sorted => {
                let [value] = values else { return Ok(None) };
                let Some(key) = sort_key(value) else {
                    return Ok(None);
                };
                let sorted = self.sorted_indexes();
                let name = index.planned.name_interned;
                match sorted.lookup_range(name, Some(&key), Some(&key)).await {
                    Ok(ids) => Ok(sorted.is_current(index.planned).then(|| Arc::from(ids))),
                    Err(DbError::IndexDrainInProgress(_)) => Ok(None),
                    Err(error) => Err(error),
                }
            }
        }
    }
}

/// The sorted-index key of a value; `None` for one such an index does not post.
fn sort_key(value: &InnerValue) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    match value {
        InnerValue::Null => sort_codec::encode_null(&mut buf),
        InnerValue::Bool(v) => sort_codec::encode_bool(&mut buf, *v),
        InnerValue::Int(v) => sort_codec::encode_i64(&mut buf, *v),
        InnerValue::F64(v) => sort_codec::encode_f64(&mut buf, *v).ok()?,
        InnerValue::Str(v) => sort_codec::encode_str(&mut buf, v),
        InnerValue::Bin(v) => sort_codec::encode_bytes(&mut buf, v),
        InnerValue::Big(v) => match i64::try_from(v) {
            Ok(int) => sort_codec::encode_i64(&mut buf, int),
            Err(_) => sort_codec::encode_u64(&mut buf, u64::try_from(v).ok()?),
        },
        _ => return None,
    }
    Some(buf)
}
