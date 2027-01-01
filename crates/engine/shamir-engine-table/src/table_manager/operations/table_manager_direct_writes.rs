//! Direct (non-transactional) insert, set and delete of one row.
//!
//! With an `MvccStore` the order is: new field names stored, row durable under a
//! deferred version, SSI footprint, counter and index postings, version
//! published. Everything from the row on belongs to an [`OwnedWrite`], so a
//! caller that goes away does not stop it.
//!
//! A set or delete holds the lock of its row, which the commits take too, from
//! the read of the old value to the end of the write: the old value is the one
//! it replaces, the counter and the entries follow from it. An insert has a new
//! id and takes none.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tx::{DeferredBatchWrite, DeferredSingleWrite, IndexWriteOp};
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::{timeout_at, Instant};

use crate::support::guards::owned_write::OwnedWrite;
use crate::support::guards::writer_drain_barrier::WriterDrainGuard;
use crate::support::test_seams::write_barrier_hooks::fire_post_barrier_pre_write_test_hook;
use crate::table_manager::TableManager;

/// From when on a wait for a row is in the log, and how often after that.
const ROW_WAIT_REPORT_AFTER: Duration = Duration::from_secs(5);
const ROW_WAIT_REPORT_EVERY: Duration = Duration::from_secs(60);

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
    /// Refused after a write whose outcome is unknown: each one gets that answer
    /// until the reopen.
    pub(super) async fn direct_write_guards(&self) -> DbResult<DirectWriteGuards> {
        self.refuse_unsettled()?;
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

    fn refuse_unsettled(&self) -> DbResult<()> {
        match &self.mvcc_store {
            Some(mvcc) => mvcc.refuse_unsettled(),
            None => Ok(()),
        }
    }

    /// Put field names nobody has stored yet on disk, before the append of a row
    /// that uses them: no WAL entry carries them for a direct write, and after a
    /// stop the row would come back with ids that have no name, or that of
    /// another field. An error refuses the write, of which nothing is there yet.
    ///
    /// Before the locks of the write, which would wait for the flush. When all
    /// names are stored it reads three atomics. Otherwise it stores all of them,
    /// also those that a commit or a DDL has given; of several writers the first
    /// does it, the others wait for it.
    pub(super) async fn store_new_names(&self) -> DbResult<()> {
        self.refuse_unsettled()?;
        self.interner.persist().await
    }

    /// The lock of `row`. The log names a long wait: a write that has started
    /// and is not polled keeps its lock, and nothing else tells what the others
    /// wait for.
    async fn lock_row(&self, row: &RecordId) -> OwnedMutexGuard<()> {
        let lock = self.row_commit_locks.of_row(row.as_bytes());
        match Arc::clone(lock).try_lock_owned() {
            Ok(held) => held,
            // Rare, so not in the state of every write.
            Err(_) => on_heap(|| self.wait_for_row(Arc::clone(lock))).await,
        }
    }

    async fn wait_for_row(&self, lock: Arc<Mutex<()>>) -> OwnedMutexGuard<()> {
        let started = Instant::now();
        let mut report_at = started + ROW_WAIT_REPORT_AFTER;
        let mut held = pin!(lock.lock_owned());
        loop {
            if let Ok(held) = timeout_at(report_at, held.as_mut()).await {
                return held;
            }
            log::warn!(
                "table '{}': a direct write waits for {} s for another write of its row, or of a \
                 row with the same lock. A write that has started must be polled to its end",
                self.name,
                started.elapsed().as_secs(),
            );
            report_at = Instant::now() + ROW_WAIT_REPORT_EVERY;
        }
    }

    /// The guards of a write of `row`, and the row: every other write of it is
    /// held out. `RowCommitLocks` names the order of the locks.
    ///
    /// Not beside a commit of the row that broke off: the drain applies it
    /// later, with the index entries of its value, and the write would not have
    /// removed them. Waits for the drain without the guards, which it needs;
    /// writes of other rows do not wait.
    ///
    /// cancel-safe: yes, nothing is written yet.
    async fn hold_row(&self, row: &RecordId) -> DbResult<(DirectWriteGuards, OwnedMutexGuard<()>)> {
        loop {
            let guards = self.direct_write_guards().await?;
            fire_post_barrier_pre_write_test_hook().await;
            let held = self.lock_row(row).await;
            if self.unreplayed_commit_of(row).is_none() {
                return Ok((guards, held));
            }
            drop(held);
            drop(guards);
            on_heap(|| self.await_replayed("a direct write", || self.unreplayed_commit_of(row)))
                .await?;
        }
    }

    /// This manager behind one reference count, for a write that may outlive its
    /// caller: a clone counts up each of the dozens of parts it shares, on
    /// counters every writer touches. Cloned once per handle.
    pub(crate) fn shared_handle(&self) -> Arc<TableManager> {
        Arc::clone(self.shared.get_or_init(|| Arc::new(self.clone())))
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

    /// The sorted postings of the change: planned once, for the SSI footprint
    /// and for the index.
    fn plan_direct_sorted(
        &self,
        id: &RecordId,
        version: u64,
        postings: &DirectPostings,
    ) -> DbResult<Vec<IndexWriteOp>> {
        match postings {
            DirectPostings::Created(value) => {
                self.sorted_indexes.plan_record_created(id, value, version)
            }
            DirectPostings::Updated { old, new } => self
                .sorted_indexes
                .plan_record_updated(id, old, new, version),
            DirectPostings::Deleted(old) => self.sorted_indexes.plan_record_deleted(id, old),
        }
    }

    async fn apply_direct_postings(
        &self,
        id: &RecordId,
        version: u64,
        postings: &DirectPostings,
        sorted: DbResult<Vec<IndexWriteOp>>,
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
                    .apply_planned_ops(&sorted?, version)
                    .await?;
                self.index2_on_insert_versioned(id, value, version).await
            }
            DirectPostings::Updated { old, new } => {
                self.index_manager.on_record_updated(id, old, new).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager
                    .on_record_updated_unique(id, old, new)
                    .await?;
                self.sorted_indexes
                    .apply_planned_ops(&sorted?, version)
                    .await?;
                self.index2_on_update_versioned(id, old, new, version).await
            }
            DirectPostings::Deleted(old) => {
                self.counter.increment(-1).await?;
                self.index_manager.on_record_deleted(id, old).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager.on_record_deleted_unique(id, old).await?;
                self.sorted_indexes
                    .apply_planned_ops(&sorted?, version)
                    .await?;
                self.index2_on_delete_versioned(id, old, version).await
            }
        }
    }

    /// Counter and postings of a table without versions.
    async fn post_unversioned(&self, id: &RecordId, postings: &DirectPostings) -> DbResult<()> {
        let sorted = self.plan_direct_sorted(id, 0, postings);
        self.apply_direct_postings(id, 0, postings, sorted).await
    }

    /// Footprint and postings, then the version.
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
        let hook = self.direct_write_postings_pause_hook.load_full();
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = &hook {
            hook.wait_at_window(false).await;
        }
        let sorted = self.plan_direct_sorted(&id, version, &postings);
        // First, as in the batch: whoever sees a posting finds the footprint.
        // Without a plan it still marks the table as touched.
        self.record_nontx_ssi_footprint(version, sorted.as_deref().unwrap_or_default());
        #[cfg(any(test, feature = "test-util"))]
        if let Some(hook) = &hook {
            hook.wait_at_window(true).await;
        }
        let posted = self
            .apply_direct_postings(&id, version, &postings, sorted)
            .await;
        row.complete().await;
        self.retire_nontx_ssi_footprint();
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
        self.store_new_names().await?;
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
        let table = self.shared_handle();
        OwnedWrite::new(async move {
            let written = async {
                let postings = DirectPostings::Created(value);
                let Some(mvcc) = &table.mvcc_store else {
                    table.table.data_store().set_no_flag(key, bytes).await?;
                    table.post_unversioned(&id, &postings).await?;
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
            let settled = table.settle_pending_vector_deltas(&[]).await;
            match written {
                Ok(value) => {
                    settled?;
                    Ok(value)
                }
                Err(error) => {
                    if let Err(settle_error) = settled {
                        log::warn!("table '{}': pending vector delta settlement failed after insert error: {settle_error}", table.name());
                    }
                    Err(error)
                }
            }
        })
        .await
    }

    /// Delete the row; `false` and version `0` when there is none.
    pub(crate) async fn delete_unacknowledged(&self, id: RecordId) -> DbResult<(bool, u64)> {
        let (guards, row_guard) = self.hold_row(&id).await?;
        let Some(old) = self.get_applied(id).await? else {
            return Ok((false, 0));
        };
        let table = self.shared_handle();
        OwnedWrite::new(async move {
            let written = async {
                let postings = DirectPostings::Deleted(old);
                let Some(mvcc) = &table.mvcc_store else {
                    let removed = table.table.delete(id).await?;
                    if removed {
                        table.post_unversioned(&id, &postings).await?;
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
            drop(row_guard);
            drop(guards);
            let settled = table.settle_pending_vector_deltas(&[]).await;
            match written {
                Ok(value) => {
                    settled?;
                    Ok(value)
                }
                Err(error) => {
                    if let Err(settle_error) = settled {
                        log::warn!(
                            "table '{}': pending vector delta settlement failed after row error: {settle_error}",
                            table.name()
                        );
                    }
                    Err(error)
                }
            }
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
        self.store_new_names().await?;
        let (guards, row_guard) = self.hold_row(&id).await?;
        let old = self.get_applied(id).await?;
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
        let table = self.shared_handle();
        OwnedWrite::new(async move {
            let written = async {
                let postings = match old {
                    Some(old) => DirectPostings::Updated { old, new: value },
                    None => DirectPostings::Created(value),
                };
                let Some(mvcc) = &table.mvcc_store else {
                    table.table.data_store().set_no_flag(key, bytes).await?;
                    table.post_unversioned(&id, &postings).await?;
                    return Ok((created, 0));
                };
                let row = mvcc.set_versioned_deferred(key, bytes).await?;
                let version = table
                    .finish_direct_write(id, postings, DeferredRow::Single(row))
                    .await?;
                Ok((created, version))
            }
            .await;
            drop(row_guard);
            drop(guards);
            let settled = table.settle_pending_vector_deltas(&[]).await;
            match written {
                Ok(value) => {
                    settled?;
                    Ok(value)
                }
                Err(error) => {
                    if let Err(settle_error) = settled {
                        log::warn!(
                            "table '{}': pending vector delta settlement failed after row error: {settle_error}",
                            table.name()
                        );
                    }
                    Err(error)
                }
            }
        })
        .await
    }
}
