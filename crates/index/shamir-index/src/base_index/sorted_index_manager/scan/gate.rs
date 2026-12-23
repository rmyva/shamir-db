//! Which sorted indexes a read may take.

use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use shamir_storage::error::DbResult;
use shamir_types::types::common::THasher;

use super::super::inner::{RowProof, SortedIndexManager};
use super::super::SortedIndexDefinition;
use crate::base_index::index_definition::PlannedIndex;
use crate::reader_drain_gate::ReadGuard;
use crate::IndexState;

type FloorSource = Box<dyn Fn() -> u64 + Send + Sync>;

#[derive(Default)]
pub(in crate::base_index::sorted_index_manager) struct ReadState {
    /// Names whose postings are moving under a RENAME.
    rekeying: scc::HashSet<u64, THasher>,
    /// Indexes read from disk. Their writes before the restart are unknown.
    loaded: scc::HashSet<u64, THasher>,
    floor_source: OnceLock<FloorSource>,
    floor: OnceLock<u64>,
}

impl SortedIndexManager {
    /// The table's committed version, asked at the first AsOf gate after the
    /// open (recovery has finished by then). Later writes bump their index.
    pub fn set_restart_floor_source(&self, source: impl Fn() -> u64 + Send + Sync + 'static) {
        let _ = self.read_state.floor_source.set(Box::new(source));
    }

    pub(in crate::base_index::sorted_index_manager) fn restart_floor(
        &self,
        name_interned: u64,
    ) -> u64 {
        let state = &self.read_state;
        if !state.loaded.contains_sync(&name_interned) {
            return 0;
        }
        match state.floor_source.get() {
            Some(source) => *state.floor.get_or_init(source),
            None => 0,
        }
    }

    pub(in crate::base_index::sorted_index_manager) fn mark_loaded(&self, name_interned: u64) {
        let _ = self.read_state.loaded.insert_sync(name_interned);
    }

    pub(in crate::base_index::sorted_index_manager) fn carry_loaded(
        &self,
        old_id: u64,
        new_id: u64,
    ) {
        if self.read_state.loaded.remove_sync(&old_id).is_some() {
            self.mark_loaded(new_id);
        }
    }

    /// Whether the planned definition is still the one under its name. A
    /// read checks it after its last lookup: true then means no drop or rename
    /// came between the plan and the answer.
    pub fn is_current(&self, planned: PlannedIndex) -> bool {
        self.indexes.load_local().iter().any(|d| {
            d.name_interned == planned.name_interned
                && d.instance_epoch == planned.instance_epoch
                && d.state == IndexState::Ready
        })
    }

    /// The reader guard, or `None` when the caller must scan instead.
    pub(super) fn enter_read(&self, name_interned: u64) -> Option<ReadGuard> {
        let guard = self.reader_gate.enter()?;
        // Checked under the guard: a plan may be older than a rebuild.
        if self.read_state.rekeying.contains_sync(&name_interned) {
            return None;
        }
        let building = self
            .indexes
            .load_local()
            .iter()
            .any(|d| d.name_interned == name_interned && d.state == IndexState::Building);
        (!building).then_some(guard)
    }

    pub(in crate::base_index::sorted_index_manager) async fn begin_rekey(
        &self,
        old_id: u64,
        new_id: u64,
    ) {
        let drain_guard = self.reader_gate.begin_drop();
        let _ = self.read_state.rekeying.insert_sync(old_id);
        let _ = self.read_state.rekeying.insert_sync(new_id);
        drain_guard.wait_for_drain().await;
    }

    pub(in crate::base_index::sorted_index_manager) fn finish_rekey(
        &self,
        old_id: u64,
        new_id: u64,
    ) {
        self.read_state.rekeying.remove_sync(&old_id);
        self.read_state.rekeying.remove_sync(&new_id);
    }

    /// First half of a rebuild: keep the definition, mark it `Building`
    /// (durably), and sweep its postings once readers have left. The caller
    /// holds writers out, backfills, and ends with
    /// [`mark_ready_at`](Self::mark_ready_at). A stop in between leaves a
    /// definition no read takes.
    pub async fn begin_rebuild(&self, name_interned: u64) -> DbResult<bool> {
        if self.find_by_name_interned(name_interned).is_none() {
            return Ok(false);
        }
        let drain_guard = self.reader_gate.begin_drop();
        // The backfill breaks the proof again for a row without a value.
        self.set_row_proof(name_interned, RowProof::Holds { since: 0 });
        self.indexes.rcu(|cur| {
            let mut new_vec: Vec<SortedIndexDefinition> = (*cur).clone();
            if let Some(def) = new_vec
                .iter_mut()
                .find(|d| d.name_interned == name_interned)
            {
                def.state = IndexState::Building;
            }
            new_vec
        });
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.persist_defs().await?;
        drain_guard.wait_for_drain().await;
        self.sweep_sorted_postings(name_interned).await?;
        drop(drain_guard);
        Ok(true)
    }
}
