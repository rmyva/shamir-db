//! Direct (non-transactional) insert, set and delete of one row.
//!
//! With an `MvccStore` the order is: row durable under a deferred version,
//! counter and index postings, SSI footprint, version published. Everything
//! from the first durable await on belongs to an [`OwnedWrite`], so a caller
//! that goes away does not stop it.

use std::sync::Arc;

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tx::{DeferredBatchWrite, DeferredSingleWrite, IndexWriteOp};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::OwnedMutexGuard;

use crate::support::guards::owned_write::OwnedWrite;
use crate::support::guards::writer_drain_barrier::WriterDrainGuard;
use crate::support::test_seams::write_barrier_hooks::fire_post_barrier_pre_write_test_hook;
use crate::table_manager::TableManager;

/// Holds DDL off until the write is complete: the drain guard on the fast
/// path, the write lock under a barrier.
pub(super) type DirectWriteGuards = (Option<WriterDrainGuard>, Option<OwnedMutexGuard<()>>);

/// A durable row whose version is not published yet.
enum DeferredRow {
    /// A key that may have older versions.
    Single(DeferredSingleWrite),
    /// A fresh key: no older version to look up or to vacuum.
    Fresh(DeferredBatchWrite),
}

impl DeferredRow {
    fn version(&self) -> u64 {
        match self {
            Self::Single(write) => write.version(),
            Self::Fresh(write) => write.max_version(),
        }
    }

    async fn complete(self) {
        match self {
            Self::Single(write) => write.complete().await,
            Self::Fresh(write) => write.complete().await,
        }
    }
}

/// The change of one row as counter and indexes see it.
enum DirectPostings {
    Created(InnerValue),
    Updated { old: InnerValue, new: InnerValue },
    Deleted(InnerValue),
}

impl TableManager {
    pub(super) async fn direct_write_guards(&self) -> DbResult<DirectWriteGuards> {
        // F-48 (#859): bump the drain counter BEFORE reading the barrier flag.
        // See `writer_drain_barrier` for the memory-model rationale.
        let drain = self.writer_drain.enter_writer();
        if !self.needs_write_barrier() {
            return Ok((Some(drain), None));
        }
        drop(drain);
        let barrier = Arc::clone(&self.unique_write_lock).lock_owned().await;
        if self
            .write_barrier_flags
            .is_set(shamir_index::base_index::write_barrier_flags::RENAME_FREEZE)
        {
            return Err(DbError::RenameFrozen {
                table: self.name.clone(),
            });
        }
        Ok((None, Some(barrier)))
    }

    #[cfg(any(test, feature = "test-util"))]
    fn fail_direct_posting_if_armed(&self) -> DbResult<()> {
        if self
            .direct_write_postings_pause_hook
            .load_full()
            .is_some_and(|hook| hook.take_posting_failure())
        {
            return Err(DbError::Internal("injected direct posting failure".into()));
        }
        Ok(())
    }

    /// The sorted postings of the change, for the SSI footprint. Without a plan
    /// the footprint still marks the table as touched.
    fn plan_direct_footprint(
        &self,
        id: &RecordId,
        version: u64,
        postings: &DirectPostings,
    ) -> Vec<IndexWriteOp> {
        let planned = match postings {
            DirectPostings::Created(value) => {
                self.sorted_indexes.plan_record_created(id, value, version)
            }
            DirectPostings::Updated { old, new } => self
                .sorted_indexes
                .plan_record_updated(id, old, new, version),
            DirectPostings::Deleted(_) => return Vec::new(),
        };
        planned.unwrap_or_default()
    }

    async fn apply_direct_postings(
        &self,
        id: &RecordId,
        version: u64,
        postings: &DirectPostings,
    ) -> DbResult<()> {
        match postings {
            DirectPostings::Created(value) => {
                self.counter.increment(1).await?;
                self.index_manager.on_record_created(id, value).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager
                    .on_record_created_unique(id, value)
                    .await?;
                self.sorted_indexes
                    .on_record_created(id, value, version)
                    .await?;
                self.index2_on_insert(id, value).await
            }
            DirectPostings::Updated { old, new } => {
                self.index_manager.on_record_updated(id, old, new).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager
                    .on_record_updated_unique(id, old, new)
                    .await?;
                self.sorted_indexes
                    .on_record_updated(id, old, new, version)
                    .await?;
                self.index2_on_update(id, old, new).await
            }
            DirectPostings::Deleted(old) => {
                self.counter.increment(-1).await?;
                self.index_manager.on_record_deleted(id, old).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager.on_record_deleted_unique(id, old).await?;
                self.sorted_indexes
                    .on_record_deleted(id, old, version)
                    .await?;
                self.index2_on_delete(id, old).await
            }
        }
    }

    /// Postings and footprint, then the version.
    ///
    /// A posting that fails does not hold the version back: the row is durable,
    /// so it becomes visible with partial postings (`repair()` completes them)
    /// and the error goes to the caller. The repository goes on.
    async fn finish_direct_write(
        &self,
        id: RecordId,
        postings: DirectPostings,
        row: DeferredRow,
    ) -> DbResult<u64> {
        let version = row.version();
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = self.direct_write_postings_pause_hook.load_full() {
            hook.wait_at_window().await;
        }
        let footprint = self.plan_direct_footprint(&id, version, &postings);
        let posted = self.apply_direct_postings(&id, version, &postings).await;
        self.record_nontx_ssi_footprint(version, &footprint);
        row.complete().await;
        self.retire_nontx_ssi_footprint(version);
        posted.map(|()| version)
    }

    /// Insert `value` under a new id; returns the id and the MVCC version, `0`
    /// without an `MvccStore`. Does not wait until the version is visible.
    ///
    /// cancel-safe: yes — before the row is written nothing remains; from then
    /// on the write runs to its end and becomes visible without the caller.
    /// The same holds for set and delete below.
    pub(crate) async fn insert_unacknowledged(
        &self,
        value: &InnerValue,
    ) -> DbResult<(RecordId, u64)> {
        let value = crate::write::write_helpers::stored_form(value)?.into_owned();
        let guards = self.direct_write_guards().await?;
        // F-48 test seam: parks strictly AFTER the flag read, BEFORE the
        // write. No-op in every non-test build.
        fire_post_barrier_pre_write_test_hook().await;
        self.validate_vector_write(None, std::slice::from_ref(&value))
            .await?;
        self.index_manager
            .validate_unique_for_create(&value)
            .await?;
        let id = RecordId::new();
        let key = RecordKey::from_slice(id.as_bytes());
        let bytes = value
            .to_bytes()
            .map_err(|e| DbError::Codec(format!("Failed to serialize InnerValue: {e}")))?;
        let table = self.clone();
        OwnedWrite::new(async move {
            let written = async {
                let postings = DirectPostings::Created(value);
                let Some(mvcc) = &table.mvcc_store else {
                    table.table.data_store().set_no_flag(key, bytes).await?;
                    table.apply_direct_postings(&id, 0, &postings).await?;
                    return Ok((id, 0));
                };
                let row = mvcc
                    .set_versioned_many_append_only_deferred(vec![(key, bytes)])
                    .await?;
                let version = table
                    .finish_direct_write(id, postings, DeferredRow::Fresh(row))
                    .await?;
                Ok((id, version))
            }
            .await;
            drop(guards);
            written
        })
        .await
    }

    /// Delete the row; `false` and version `0` when there is none.
    pub(crate) async fn delete_unacknowledged(&self, id: RecordId) -> DbResult<(bool, u64)> {
        let guards = self.direct_write_guards().await?;
        fire_post_barrier_pre_write_test_hook().await;
        // Only NotFound is absence, every other pre-read error fails closed.
        let old = match self.get(id).await {
            Ok(value) => value,
            Err(DbError::NotFound(_)) => return Ok((false, 0)),
            Err(error) => return Err(error),
        };
        let table = self.clone();
        OwnedWrite::new(async move {
            let written = async {
                let postings = DirectPostings::Deleted(old);
                let Some(mvcc) = &table.mvcc_store else {
                    let removed = table.table.delete(id).await?;
                    if removed {
                        table.apply_direct_postings(&id, 0, &postings).await?;
                    }
                    return Ok((removed, 0));
                };
                let row = mvcc
                    .delete_versioned_deferred(RecordKey::from_slice(id.as_bytes()))
                    .await?;
                let version = table
                    .finish_direct_write(id, postings, DeferredRow::Single(row))
                    .await?;
                Ok((true, version))
            }
            .await;
            drop(guards);
            written
        })
        .await
    }

    /// Write `value` under `id`; `true` when the row is new.
    pub(crate) async fn set_unacknowledged(
        &self,
        id: RecordId,
        value: &InnerValue,
    ) -> DbResult<(bool, u64)> {
        let value = crate::write::write_helpers::stored_form(value)?.into_owned();
        let guards = self.direct_write_guards().await?;
        fire_post_barrier_pre_write_test_hook().await;
        // Only NotFound is absence, every other pre-read error fails closed.
        let old = match self.get(id).await {
            Ok(value) => Some(value),
            Err(DbError::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        self.validate_vector_write(old.as_ref(), std::slice::from_ref(&value))
            .await?;
        if let Some(old) = &old {
            self.index_manager
                .validate_unique_for_update(&id, old, &value)
                .await?;
        } else {
            self.index_manager
                .validate_unique_for_create(&value)
                .await?;
        }
        let key = RecordKey::from_slice(id.as_bytes());
        let bytes = value
            .to_bytes()
            .map_err(|e| DbError::Codec(format!("Failed to serialize InnerValue: {e}")))?;
        let created = old.is_none();
        let table = self.clone();
        OwnedWrite::new(async move {
            let written = async {
                let postings = match old {
                    Some(old) => DirectPostings::Updated { old, new: value },
                    None => DirectPostings::Created(value),
                };
                let Some(mvcc) = &table.mvcc_store else {
                    table.table.data_store().set_no_flag(key, bytes).await?;
                    table.apply_direct_postings(&id, 0, &postings).await?;
                    return Ok((created, 0));
                };
                let row = mvcc.set_versioned_deferred(key, bytes).await?;
                let version = table
                    .finish_direct_write(id, postings, DeferredRow::Single(row))
                    .await?;
                Ok((created, version))
            }
            .await;
            drop(guards);
            written
        })
        .await
    }
}
