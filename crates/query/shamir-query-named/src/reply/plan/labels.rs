//! The labels of the output columns of a read, by their slots.

use shamir_collections::TFxMap;

use crate::reply::ids::RECORD_ID;

/// The wire numbers the columns, the caller knows them by these labels. No two
/// are alike: the request is refused otherwise.
#[derive(Debug, Default)]
pub(crate) struct Labels {
    by_slot: TFxMap<u64, String>,
    /// The column that has the name of the record id.
    record_id: Option<u64>,
}

impl Labels {
    pub(crate) fn new(columns: Vec<(u64, String)>) -> Self {
        let record_id = columns.iter().find(|(_, label)| label == RECORD_ID);
        Self {
            record_id: record_id.map(|(slot, _)| *slot),
            by_slot: columns.into_iter().collect(),
        }
    }

    pub(in crate::reply) fn get(&self, slot: u64) -> Option<&str> {
        self.by_slot.get(&slot).map(String::as_str)
    }

    pub(in crate::reply) fn record_id(&self) -> Option<u64> {
        self.record_id
    }
}
