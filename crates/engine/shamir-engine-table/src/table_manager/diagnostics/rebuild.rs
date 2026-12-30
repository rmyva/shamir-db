//! Index rebuild of `repair()`: every definition stays, and no read takes an
//! index while its postings are incomplete.

use std::time::Instant;

use futures::StreamExt;
use shamir_storage::error::{DbError, DbResult};
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_types::record_view::RecordView;
use shamir_types::types::value::InnerValue;

use crate::index_metrics::{observe_build, IndexMetricKind};
use crate::record_cow::RecordCow;
use crate::table_manager::TableManager;
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::sorted_index_manager::SortedIndexDefinition;

impl TableManager {
    /// Rebuild the regular, unique and sorted indexes. The caller holds the
    /// write barrier. A failed or stopped rebuild leaves a regular or sorted
    /// index `Building`; running `repair()` again finishes it.
    pub(super) async fn rebuild_indexes_for_repair(
        &self,
        regular_defs: &[IndexDefinition],
        unique_defs: &[IndexDefinition],
        sorted_defs: &[SortedIndexDefinition],
    ) -> DbResult<()> {
        // Keeps the `Building` states of this rebuild out of the degraded count.
        let _in_flight: Vec<_> = regular_defs
            .iter()
            .map(|def| def.name_interned)
            .chain(sorted_defs.iter().map(|def| def.name_interned))
            .map(|name| self.in_flight_creates.enter(name))
            .collect();

        for def in regular_defs {
            let rebuild_start = Instant::now();
            let Some(def) = self
                .index_manager_ref()
                .begin_rebuild(def.name_interned)
                .await?
            else {
                continue;
            };
            let stream = self
                .backfill_record_stream(FULL_SCAN_BATCH, None)
                .map(|batch| {
                    batch.and_then(|rows| {
                        rows.into_iter()
                            .map(|(id, cow)| cow.into_inner().map(|v| (id, v)))
                            .collect()
                    })
                });
            self.index_manager_ref()
                .create_index_from_stream(def, stream)
                .await?;
            observe_build(
                self.index_build_observer().as_ref(),
                IndexMetricKind::Regular,
                true,
                rebuild_start,
            );
        }

        // Unique indexes share one decoded snapshot under the repair barrier;
        // duplicate validation still considers the entire table for each.
        let all_records = self.collect_all_current_records().await?;
        for def in unique_defs {
            let rebuild_start = Instant::now();
            self.index_manager_ref()
                .rebuild_unique_index(def.clone(), &all_records)
                .await?;
            observe_build(
                self.index_build_observer().as_ref(),
                IndexMetricKind::Regular,
                true,
                rebuild_start,
            );
        }

        if sorted_defs.is_empty() {
            return Ok(());
        }
        let sorted_rebuild_start = Instant::now();
        for def in sorted_defs {
            self.sorted_indexes()
                .begin_rebuild(def.name_interned)
                .await?;
        }
        // One version for the scan and for `mark_ready_at` below.
        let built_at = self
            .mvcc_store_ref()
            .map_or(0, |mvcc| mvcc.allocated_version());
        let stream = self.backfill_record_stream(FULL_SCAN_BATCH, Some(built_at));
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            for (id, cow) in batch? {
                match &cow {
                    RecordCow::Borrowed(bytes) => match RecordView::new(bytes) {
                        Ok(view) => {
                            self.sorted_indexes()
                                .on_record_created(&id, &view, 0)
                                .await?;
                        }
                        Err(_) => {
                            // Non-map record — fall back to full decode.
                            let value = InnerValue::from_bytes(bytes.as_ref()).map_err(|e| {
                                DbError::Codec(format!(
                                    "doctor repair: failed to decode record: {e}"
                                ))
                            })?;
                            self.sorted_indexes()
                                .on_record_created(&id, &value, 0)
                                .await?;
                        }
                    },
                    RecordCow::Owned(value) => {
                        self.sorted_indexes()
                            .on_record_created(&id, value, 0)
                            .await?;
                    }
                }
            }
        }
        // The rebuilt postings are current: move the as-of gate and the row
        // proof here, as CREATE does. This also flips each one to `Ready`.
        for def in sorted_defs {
            self.sorted_indexes()
                .mark_ready_at(def.name_interned, built_at)
                .await?;
        }
        // One observation per definition, with the shared pass's duration.
        for _ in sorted_defs {
            observe_build(
                self.index_build_observer().as_ref(),
                IndexMetricKind::Sorted,
                true,
                sorted_rebuild_start,
            );
        }
        Ok(())
    }
}
