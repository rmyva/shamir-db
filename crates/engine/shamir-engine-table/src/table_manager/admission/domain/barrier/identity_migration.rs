//! Identity-migration protocol (design P34-12 sections (b), (c), (e) S2) —
//! the automatic, blocking, open-time base-family migration.
//!
//! `#[path]`-wired impl-block file (a CHILD of the `table_manager` module,
//! declared at the top of `table_manager.rs`), same pattern as
//! `write_domain_barrier.rs`.
//!
//! Base-family protocol (replacing the S9b `lfv` gate), run inside
//! `TableManager::create` before the table is returned:
//!
//! 1. One atomic `info_store.transact([Remove lfv, Remove idv])`. From here
//!    every old binary will rebuild (lfv absent) and every new binary will
//!    migrate (idv absent).
//! 2. For each regular/unique definition, sweep both namespaces in place and
//!    backfill through the canonical creation path without removing definitions.
//! 3. `set idv = 2` (u32 LE under `system:_m.idx.idv`). Commit point.
//!
//! Crash safety: a crash after 1 or during 2 leaves `idv` absent, so the
//! next open repeats 2 from scratch (the drops are idempotent and cover
//! both namespaces). A crash after 3 is complete. An old binary between 1
//! and 3 rebuilds in v3 and stamps `lfv`, which forces the next new open to
//! migrate again (the need rule: `!(idv == 2 && lfv absent)`).
//!
//! The re-run path (`rerun_identity_migration_admitted`) is called by the
//! post-replay recovery hook for tables that migrated THIS open AND
//! received a replayed pre-upgrade `IndexPut`/`IndexDel`: it forces steps
//! 1-3 again regardless of the stored markers, so literal v1/v3 keys
//! written by a crashed old binary are folded back into the v2 index by a
//! full rebuild from the (already replayed) data store.

use shamir_types::core::interner::InternerKey;
use std::sync::atomic::Ordering;
use std::time::Instant;

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::RecordKey;

use super::TableManager;
use shamir_engine_repo::meta::recovery_marker::load_refresh_mark;
use shamir_engine_repo::RepoWritePermit;

use crate::index_metrics::{observe_build, IndexMetricKind};

impl TableManager {
    const INDEX2_IDENTITY_FAILURE_KEY: &'static str = "_m.idx.err";

    fn index2_identity_failure_key() -> RecordKey {
        RecordKey::from_slice(
            shamir_types::types::record_id::RecordId::system(Self::INDEX2_IDENTITY_FAILURE_KEY)
                .as_bytes(),
        )
    }

    async fn load_index2_identity_failures(&self) -> DbResult<Vec<(u32, String)>> {
        match self
            .info_store
            .get(Self::index2_identity_failure_key())
            .await
        {
            Ok(bytes) => shamir_engine_repo::meta::MetaEnvelope::open(&bytes)
                .map_err(|e| DbError::Codec(format!("index2 identity failures: {e}"))),
            Err(DbError::NotFound(_)) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    async fn write_index2_identity_failures(&self, failures: Vec<(u32, String)>) -> DbResult<()> {
        let bytes = shamir_engine_repo::meta::MetaEnvelope::new(failures)
            .encode()
            .map_err(|e| DbError::Codec(format!("index2 identity failures: {e}")))?;
        self.info_store
            .set(Self::index2_identity_failure_key(), Bytes::from(bytes))
            .await?;
        Ok(())
    }

    pub(super) async fn save_index2_identity_failure(
        &self,
        id: u32,
        reason: String,
    ) -> DbResult<()> {
        let mut failures = self.load_index2_identity_failures().await?;
        if let Some((_, existing)) = failures.iter_mut().find(|(saved_id, _)| *saved_id == id) {
            *existing = reason;
        } else {
            failures.push((id, reason));
        }
        self.write_index2_identity_failures(failures).await
    }

    pub(super) async fn clear_index2_identity_failure(&self, id: u32) -> DbResult<()> {
        let mut failures = self.load_index2_identity_failures().await?;
        if !failures.iter().any(|(saved_id, _)| *saved_id == id) {
            return Ok(());
        }
        failures.retain(|(saved_id, _)| *saved_id != id);
        if failures.is_empty() {
            match self
                .info_store
                .remove(Self::index2_identity_failure_key())
                .await
            {
                Ok(_) | Err(DbError::NotFound(_)) => Ok(()),
                Err(error) => Err(error),
            }
        } else {
            self.write_index2_identity_failures(failures).await
        }
    }

    pub(super) async fn restore_index2_identity_failures(&self) -> DbResult<()> {
        for (id, reason) in self.load_index2_identity_failures().await? {
            if self.index2_registry.state_of(id).await
                == Some(shamir_index::state::IndexState::Failed)
            {
                self.index2_registry.set_failed(id, reason).await;
            }
        }
        Ok(())
    }

    /// Ensure the base index family is on identity v2 for THIS table.
    /// Returns `true` when the migration ran (either because the stored
    /// markers said `need`, or because `force` is set by the post-replay
    /// re-run).
    ///
    /// Failure gate (fail-closed): `idv > 2` is a typed open error — the
    /// table was written by a newer binary.
    pub(crate) async fn ensure_base_identity_current(
        &self,
        permit: &RepoWritePermit,
    ) -> DbResult<bool> {
        // Forward gate, checked ALWAYS (not only when need is true).
        shamir_index::persistence::check_identity_version(&self.info_store).await?;

        let need = shamir_index::persistence::identity_migration_needed(&self.info_store).await?;
        if !need {
            return Ok(false);
        }
        if self
            .info_store
            .iter_stream(1)
            .next()
            .await
            .transpose()?
            .is_none()
        {
            shamir_index::persistence::save_index_identity_version(&self.info_store).await?;
            return Ok(false);
        }
        self.run_base_identity_migration(permit, false).await?;
        Ok(true)
    }

    /// Post-replay re-run entry (design (c), "Pre-upgrade WAL entries"):
    /// force steps 1-3 regardless of the stored markers. Only meaningful
    /// for a table that migrated THIS open; the caller checks the flag.
    pub async fn rerun_identity_migration_admitted(
        &self,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        shamir_index::persistence::check_identity_version(&self.info_store).await?;
        self.run_base_identity_migration(permit, true).await
    }

    pub async fn rerun_index2_identity_migration(&self) -> DbResult<()> {
        let Some((_, mut persisted)) =
            shamir_index::persistence::load_index2_metadata(&self.info_store).await?
        else {
            return Ok(());
        };
        let ids: Vec<_> = persisted
            .descriptors
            .iter()
            .filter(|desc| {
                matches!(
                    desc.kind,
                    shamir_index::kind::IndexKind::Fts { .. }
                        | shamir_index::kind::IndexKind::Functional { .. }
                )
            })
            .map(|desc| desc.id)
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        for desc in &mut persisted.descriptors {
            if ids.contains(&desc.id) {
                desc.state = shamir_index::state::IndexState::Building;
            }
        }
        for &id in &ids {
            self.index2_registry
                .set_state(id, shamir_index::state::IndexState::Building)
                .await;
        }
        shamir_index::persistence::save_index2_metadata(&self.index2_registry, &self.info_store)
            .await?;
        self.identity_migrated_this_open
            .store(true, Ordering::Release);
        for id in ids {
            if let Some(backend) = self.index2_registry.get_by_id(id).await {
                backend.drop_all().await?;
                if let Err(error) = self.backfill_index2_backend(backend.as_ref()).await {
                    if matches!(
                        error,
                        shamir_index::IndexError::Storage(_) | shamir_index::IndexError::Db(_)
                    ) {
                        return Err(error.into());
                    }
                    let reason = format!("identity migration for index '{}' (id={id}) could not backfill: {error}; register its scalar with set_scalar_resolver(), then call TableManager::repair()", backend.descriptor().name);
                    self.save_index2_identity_failure(id, reason.clone())
                        .await?;
                    self.index2_registry.set_failed(id, reason).await;
                    shamir_index::persistence::save_index2_metadata(
                        &self.index2_registry,
                        &self.info_store,
                    )
                    .await?;
                    continue;
                }
                self.index2_registry
                    .set_state(id, shamir_index::state::IndexState::Ready)
                    .await;
                self.clear_index2_identity_failure(id).await?;
                shamir_index::persistence::save_index2_metadata(
                    &self.index2_registry,
                    &self.info_store,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn disable_unique_index(&self, name_interned: u64, rows: usize) -> DbResult<()> {
        let interner = self.interner.get().await?;
        let name = interner
            .get_str(&InternerKey::new(name_interned))
            .map_or_else(|| name_interned.to_string(), |name| name.to_string());
        log::error!(
            "unique index '{name}' of table '{}' is unusable: {rows} rows share indexed \
             values. Writes of its fields are refused. Remove the duplicates, drop the index \
             and create it again.",
            self.name
        );
        self.index_manager_ref()
            .set_unique_index_failed(name_interned)
            .await
    }

    /// Attach THIS table's identity to rebuild-classification failures
    /// (duplicate-key backfill, undecodable record bytes) so a caller can
    /// tell WHICH table's rebuild failed structurally, without matching
    /// message text. Real backend and lock errors pass through untouched.
    fn classify_rebuild_failure(table: &str, error: DbError) -> DbError {
        match error {
            source @ (DbError::UniqueIndexCreationFailed(..) | DbError::Codec(_)) => {
                DbError::IndexRebuildFailed {
                    table: table.to_owned(),
                    source: Box::new(source),
                }
            }
            error => error,
        }
    }

    /// The three-step protocol itself. `force` skips the cheap `need` check
    /// (the re-run path); the non-forced entry points gate on it.
    async fn run_base_identity_migration(
        &self,
        permit: &RepoWritePermit,
        force: bool,
    ) -> DbResult<()> {
        if !force && !shamir_index::persistence::identity_migration_needed(&self.info_store).await?
        {
            return Ok(());
        }
        let migration_started = Instant::now();
        log::info!(
            "identity migration: rebuilding base index postings in identity v2 for table '{}'",
            self.name
        );
        // A repair after replay, or one that a crash interrupted.
        let repairing = force || load_refresh_mark(&self.info_store).await?.base;
        // Stored before the markers go and before `idv` = 2: this pass may lack
        // the rows only the WAL holds, and a repair may be interrupted.
        if self.index_manager_ref().iter_indexes().next().is_some()
            || self
                .index_manager_ref()
                .iter_unique_indexes()
                .next()
                .is_some()
        {
            self.mark_needs_refresh(|mark| mark.base = true).await?;
        }
        // Step 1: one atomic transaction removing BOTH markers. Commit
        // point for "every binary must rebuild/migrate from here".
        shamir_index::persistence::clear_identity_markers(&self.info_store).await?;

        let (_barrier, _unique_lock) = self
            .begin_write_barrier_admitted(
                shamir_index::base_index::write_barrier_flags::REGULAR_INDEX_CREATE,
                permit,
            )
            .await;
        self.write_domain.sync_wal().await?;
        let regular_defs: Vec<_> = self.index_manager_ref().iter_indexes().collect();
        let unique_defs: Vec<_> = self.index_manager_ref().iter_unique_indexes().collect();
        // Durable definitions are replaced in place by each backfill path.
        for def in &regular_defs {
            self.index_manager_ref()
                .sweep_postings_for_rebuild(false, def.name_interned)
                .await?;
            let rebuild_start = Instant::now();
            let stream = self
                .backfill_record_stream(shamir_tunables::store_defaults::FULL_SCAN_BATCH, None)
                .map(|batch| {
                    batch.and_then(|rows| {
                        rows.into_iter()
                            .map(|(id, cow)| cow.into_inner().map(|value| (id, value)))
                            .collect()
                    })
                });
            self.index_manager_ref()
                .create_index_from_stream(def.clone(), stream)
                .await
                .map_err(|error| Self::classify_rebuild_failure(&self.name, error))?;
            // Metrics: the open-time identity migration re-invokes the create
            // path over existing definitions — one rebuild observation per
            // completed backfill.
            observe_build(
                self.index_build_observer().as_ref(),
                IndexMetricKind::Regular,
                true,
                rebuild_start,
            );
        }
        if !unique_defs.is_empty() {
            let records = self
                .collect_all_current_records()
                .await
                .map_err(|error| Self::classify_rebuild_failure(&self.name, error))?;
            for def in &unique_defs {
                // Unusable stays so until dropped and created again.
                if def.state == shamir_index::state::IndexState::Failed {
                    continue;
                }
                self.index_manager_ref()
                    .sweep_postings_for_rebuild(true, def.name_interned)
                    .await?;
                let rebuild_start = Instant::now();
                let built = self
                    .index_manager_ref()
                    .create_unique_index_from_records_borrowed(def.clone(), &records)
                    .await;
                match built {
                    // The repair after replay must not keep the repository shut.
                    Err(DbError::UniqueIndexCreationFailed(_, count, _)) if repairing => {
                        self.disable_unique_index(def.name_interned, count).await?;
                        continue;
                    }
                    built => {
                        built.map_err(|error| Self::classify_rebuild_failure(&self.name, error))?
                    }
                }
                // Metrics: same rebuild classification as the regular loop.
                observe_build(
                    self.index_build_observer().as_ref(),
                    IndexMetricKind::Regular,
                    true,
                    rebuild_start,
                );
            }
        }
        drop(_barrier);
        drop(_unique_lock);
        // Step 3: set idv = 2. Commit point: the table is identity-current.
        shamir_index::persistence::save_index_identity_version(&self.info_store).await?;
        self.identity_migrated_this_open
            .store(true, Ordering::Release);
        log::info!(
            "identity migration: complete in {:?}",
            migration_started.elapsed()
        );
        Ok(())
    }

    /// Test/diagnostic accessor for the per-open migration flag.
    #[doc(hidden)]
    pub fn identity_migrated_this_open(&self) -> bool {
        self.identity_migrated_this_open.load(Ordering::Acquire)
    }
}
