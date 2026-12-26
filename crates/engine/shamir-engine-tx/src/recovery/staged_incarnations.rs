//! `StagedIncarnations` — which table each batch of a drain pass was written
//! under.

use shamir_collections::{TFxMap, TFxSet};
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2};

use crate::tx::commit::core::RepoCore;

#[derive(Default)]
pub(crate) struct StagedIncarnations {
    recorded: TFxMap<u64, RecordId>,
    /// Tables batched by name only, with the last version batched.
    by_name: TFxMap<u64, u64>,
}

impl StagedIncarnations {
    /// Records the incarnations of `entry`, leaving out its `replaced` tables.
    /// Returns the tables that changed incarnation during the pass: what was
    /// batched for them so far belongs to a table that is gone.
    pub(crate) fn note(&mut self, entry: &WalEntryV2, replaced: &TFxSet<u64>) -> Vec<u64> {
        let mut gone = Vec::new();
        for op in &entry.ops {
            let WalOpV2::TableIncarnation {
                table_id_interned: table,
                incarnation,
            } = op
            else {
                continue;
            };
            if replaced.contains(table) {
                continue;
            }
            if self
                .recorded
                .insert(*table, *incarnation)
                .is_some_and(|old| old != *incarnation)
            {
                gone.push(*table);
            }
        }
        for table in entry.ops.iter().filter_map(WalOpV2::table_token) {
            if !replaced.contains(&table) && !self.recorded.contains_key(&table) {
                self.by_name.insert(table, entry.commit_version);
            }
        }
        gone
    }

    /// Whether `table` was replaced since its batch was collected. Ask after
    /// resolving the write target: a replaced incarnation never comes back.
    pub(crate) fn replaced_now(&self, repo: &RepoCore, table: u64) -> bool {
        match self.recorded.get(&table) {
            Some(incarnation) => repo.table_replaced(table, *incarnation),
            None => self
                .by_name
                .get(&table)
                .is_some_and(|version| repo.name_freed(table, *version)),
        }
    }
}
