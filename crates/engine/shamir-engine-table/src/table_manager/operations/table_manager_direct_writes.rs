use std::borrow::Cow;
use std::sync::Arc;

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;
use shamir_tx::{DeferredBatchWrite, DeferredSingleWrite};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::support::guards::writer_drain_barrier::WriterDrainGuard;
use crate::support::test_seams::write_barrier_hooks::fire_post_barrier_pre_write_test_hook;
use crate::table_manager::TableManager;

enum DirectDeferredWrite {
    Single(DeferredSingleWrite),
    AppendOnly(DeferredBatchWrite),
}

impl DirectDeferredWrite {
    async fn complete(self) -> DbResult<()> {
        match self {
            Self::Single(write) => write.complete().await,
            Self::AppendOnly(write) => {
                write.complete_owned().await;
                Ok(())
            }
        }
    }
}

enum DirectPostings {
    Insert(InnerValue),
    Set {
        old: Option<InnerValue>,
        new: InnerValue,
    },
    Delete(InnerValue),
}

impl TableManager {
    async fn direct_write_guards(
        &self,
    ) -> DbResult<(
        Option<WriterDrainGuard>,
        Option<tokio::sync::OwnedMutexGuard<()>>,
    )> {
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

    async fn apply_direct_postings(
        &self,
        id: RecordId,
        version: u64,
        postings: DirectPostings,
    ) -> DbResult<Vec<shamir_tx::IndexWriteOp>> {
        match postings {
            DirectPostings::Insert(value) => {
                let ssi_ops = self
                    .sorted_indexes
                    .plan_record_created(&id, &value, version)
                    .unwrap_or_default();
                self.counter.increment(1).await?;
                self.index_manager.on_record_created(&id, &value).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager
                    .on_record_created_unique(&id, &value)
                    .await?;
                self.sorted_indexes
                    .on_record_created(&id, &value, version)
                    .await?;
                self.index2_on_insert(&id, &value).await?;
                Ok(ssi_ops)
            }
            DirectPostings::Set { old, new } => {
                if let Some(old) = old {
                    let ssi_ops = self
                        .sorted_indexes
                        .plan_record_updated(&id, &old, &new, version)
                        .unwrap_or_default();
                    self.index_manager
                        .on_record_updated(&id, &old, &new)
                        .await?;
                    #[cfg(any(test, feature = "test-util"))]
                    self.fail_direct_posting_if_armed()?;
                    self.index_manager
                        .on_record_updated_unique(&id, &old, &new)
                        .await?;
                    self.sorted_indexes
                        .on_record_updated(&id, &old, &new, version)
                        .await?;
                    self.index2_on_update(&id, &old, &new).await?;
                    Ok(ssi_ops)
                } else {
                    let ssi_ops = self
                        .sorted_indexes
                        .plan_record_created(&id, &new, version)
                        .unwrap_or_default();
                    self.counter.increment(1).await?;
                    self.index_manager.on_record_created(&id, &new).await?;
                    #[cfg(any(test, feature = "test-util"))]
                    self.fail_direct_posting_if_armed()?;
                    self.index_manager
                        .on_record_created_unique(&id, &new)
                        .await?;
                    self.sorted_indexes
                        .on_record_created(&id, &new, version)
                        .await?;
                    self.index2_on_insert(&id, &new).await?;
                    Ok(ssi_ops)
                }
            }
            DirectPostings::Delete(old) => {
                self.counter.increment(-1).await?;
                self.index_manager.on_record_deleted(&id, &old).await?;
                #[cfg(any(test, feature = "test-util"))]
                self.fail_direct_posting_if_armed()?;
                self.index_manager
                    .on_record_deleted_unique(&id, &old)
                    .await?;
                self.sorted_indexes
                    .on_record_deleted(&id, &old, version)
                    .await?;
                self.index2_on_delete(&id, &old).await?;
                Ok(Vec::new())
            }
        }
    }

    /// Update counter, postings and SSI before publishing the prepared MVCC
    /// version. A posting error still publishes the visible row with partial
    /// postings needing repair, then returns the original error.
    async fn finish_direct_write_owned(
        &self,
        id: RecordId,
        version: u64,
        postings: DirectPostings,
        deferred: DirectDeferredWrite,
        drain: Option<WriterDrainGuard>,
        barrier: Option<tokio::sync::OwnedMutexGuard<()>>,
    ) -> DbResult<()> {
        let manager = self.clone();
        let mut completion = Box::pin(async move {
            #[cfg(any(test, feature = "test-util"))]
            if let Some(hook) = manager.direct_write_postings_pause_hook.load_full() {
                hook.wait_at_window().await;
            }

            match manager.apply_direct_postings(id, version, postings).await {
                Ok(ops) => {
                    manager.record_nontx_ssi_footprint_deferred(version, &ops);
                    deferred.complete().await?;
                    drop(barrier);
                    drop(drain);
                    Ok(())
                }
                Err(error) => {
                    manager.record_nontx_ssi_footprint_deferred(version, &[]);
                    deferred.complete().await?;
                    drop(barrier);
                    drop(drain);
                    Err(error)
                }
            }
        });
        match futures::poll!(completion.as_mut()) {
            std::task::Poll::Ready(result) => result,
            std::task::Poll::Pending => match tokio::spawn(completion).await {
                Ok(result) => result,
                Err(error) => Err(DbError::Internal(format!(
                    "direct-write completion task failed: {error}"
                ))),
            },
        }
    }

    pub(crate) async fn direct_insert_unacknowledged(
        &self,
        value: &InnerValue,
    ) -> DbResult<(RecordId, u64)> {
        self.ensure_repo_readable()?;
        let value = Cow::into_owned(crate::write::write_helpers::stored_form(value)?);
        let (drain, barrier) = self.direct_write_guards().await?;
        fire_post_barrier_pre_write_test_hook().await;
        self.validate_vector_write(None, std::slice::from_ref(&value))
            .await?;
        self.index_manager
            .validate_unique_for_create(&value)
            .await?;
        let id = RecordId::new();
        let bytes = value
            .to_bytes()
            .map_err(|e| DbError::Codec(format!("Failed to serialize InnerValue: {e}")))?;
        if let Some(mvcc) = &self.mvcc_store {
            let deferred = mvcc
                .set_versioned_many_append_only_deferred(vec![(
                    RecordKey::from_slice(id.as_bytes()),
                    bytes,
                )])
                .await?;
            let version = deferred.max_version();
            self.finish_direct_write_owned(
                id,
                version,
                DirectPostings::Insert(value),
                DirectDeferredWrite::AppendOnly(deferred),
                drain,
                barrier,
            )
            .await?;
            Ok((id, version))
        } else {
            self.table
                .data_store()
                .set_no_flag(RecordKey::from_slice(id.as_bytes()), bytes)
                .await?;
            self.apply_direct_postings(id, 0, DirectPostings::Insert(value))
                .await?;
            drop(barrier);
            drop(drain);
            Ok((id, 0))
        }
    }

    pub(crate) async fn direct_delete_unacknowledged(&self, id: RecordId) -> DbResult<(bool, u64)> {
        self.ensure_repo_readable()?;
        let (drain, barrier) = self.direct_write_guards().await?;
        fire_post_barrier_pre_write_test_hook().await;
        let old = match self.get(id).await {
            Ok(value) => value,
            Err(DbError::NotFound(_)) => {
                drop(barrier);
                drop(drain);
                return Ok((false, 0));
            }
            Err(error) => return Err(error),
        };
        if let Some(mvcc) = &self.mvcc_store {
            let deferred = mvcc
                .delete_versioned_deferred(RecordKey::from_slice(id.as_bytes()))
                .await?;
            let version = deferred.version();
            self.finish_direct_write_owned(
                id,
                version,
                DirectPostings::Delete(old),
                DirectDeferredWrite::Single(deferred),
                drain,
                barrier,
            )
            .await?;
            Ok((true, version))
        } else {
            let removed = self.table.delete(id).await?;
            if removed {
                self.apply_direct_postings(id, 0, DirectPostings::Delete(old))
                    .await?;
            }
            drop(barrier);
            drop(drain);
            Ok((removed, 0))
        }
    }

    pub(crate) async fn direct_set_unacknowledged(
        &self,
        id: RecordId,
        value: &InnerValue,
    ) -> DbResult<(bool, u64)> {
        self.ensure_repo_readable()?;
        let value = Cow::into_owned(crate::write::write_helpers::stored_form(value)?);
        let (drain, barrier) = self.direct_write_guards().await?;
        fire_post_barrier_pre_write_test_hook().await;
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
        let bytes = value
            .to_bytes()
            .map_err(|e| DbError::Codec(format!("Failed to serialize InnerValue: {e}")))?;
        let created = old.is_none();
        if let Some(mvcc) = &self.mvcc_store {
            let deferred = mvcc
                .set_versioned_deferred(RecordKey::from_slice(id.as_bytes()), bytes)
                .await?;
            let version = deferred.version();
            self.finish_direct_write_owned(
                id,
                version,
                DirectPostings::Set { old, new: value },
                DirectDeferredWrite::Single(deferred),
                drain,
                barrier,
            )
            .await?;
            Ok((created, version))
        } else {
            self.table
                .data_store()
                .set_no_flag(RecordKey::from_slice(id.as_bytes()), bytes)
                .await?;
            self.apply_direct_postings(id, 0, DirectPostings::Set { old, new: value })
                .await?;
            drop(barrier);
            drop(drain);
            Ok((created, 0))
        }
    }
}
