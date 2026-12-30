//! The labels of the output columns of a read, by their slots.

use shamir_collections::{TFxMap, TFxSet};

use crate::reply::ids::RECORD_ID;

/// The wire numbers the columns, the caller knows them by these labels.
#[derive(Debug, Default)]
pub(crate) struct Labels {
    by_slot: TFxMap<u64, String>,
    /// Whether a member of a row can come twice: two columns share a label (a
    /// grouping key hides a column of its name), or one has that of the id.
    overlapping: bool,
}

impl Labels {
    pub(crate) fn new(columns: Vec<(u64, String)>) -> Self {
        let mut seen = TFxSet::default();
        let overlapping = columns
            .iter()
            .any(|(_, label)| label == RECORD_ID || !seen.insert(label.as_str()));
        Self {
            overlapping,
            by_slot: columns.into_iter().collect(),
        }
    }

    pub(in crate::reply) fn get(&self, slot: u64) -> Option<&str> {
        self.by_slot.get(&slot).map(String::as_str)
    }

    pub(in crate::reply) fn overlapping(&self) -> bool {
        self.overlapping
    }
}
