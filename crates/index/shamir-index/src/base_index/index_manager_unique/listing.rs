use crate::base_index::index_definition::{IndexDefinition, PlannedIndex};
use crate::base_index::index_keys::{build_index_key, build_index_key_from_record};
use crate::base_index::index_manager::IndexManager;
use crate::model::identity::identity_bytes::INLINE_MAX;
use bytes::Bytes;
use shamir_storage::error::DbResult;
use shamir_types::record_view::RecordRef;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

impl IndexManager {
    /// Deterministic unique-index keys this `value` would claim.
    ///
    /// For every unique index whose paths the value fully populates,
    /// returns the key that `check_unique_constraint`
    /// (and `add_unique_entry`) read/write. The tx commit path records
    /// these as `UniqueGuard`s and re-validates them under `commit_lock`,
    /// closing the tx-concurrent unique hole.
    ///
    /// Returns an empty vec when there are no unique indexes or the
    /// value populates none of them.
    pub fn unique_keys_for(&self, value: &(impl RecordRef + ?Sized)) -> Vec<Bytes> {
        if !self.has_unique_indexes() {
            return Vec::new();
        }
        let mut keys = Vec::with_capacity(4);
        for def in self.indexes_unique.iter() {
            if let Some((irk, _canonical)) =
                build_index_key_from_record(true, def.name_interned, value, &def.paths)
            {
                keys.push(irk.to_bytes());
            }
        }
        keys
    }

    /// The owner of `values` in the planned unique index, as a set of at most
    /// one id. `None`, so the caller scans, unless the planned definition
    /// still stands after the read: a drop retires it before it sweeps.
    pub async fn lookup_unique_planned(
        &self,
        planned: PlannedIndex,
        values: &[InnerValue],
    ) -> DbResult<Option<Arc<[RecordId]>>> {
        if !self.indexes_unique.holds(planned) {
            return Ok(None);
        }
        let owner = self
            .check_unique_constraint(planned.name_interned, values)
            .await?;
        Ok(self
            .indexes_unique
            .holds(planned)
            .then(|| owner.into_iter().collect()))
    }

    /// Probe the committed unique posting for one named unique index and one
    /// encoded record, returning the durable owner (if any) together with the
    /// exact posting-key bytes.
    ///
    /// # Returns
    ///
    /// - `Err(DbError::NotFound)` — no unique index definition exists under
    ///   `name_interned`.
    /// - `Ok(None)` — the record does not populate this index's paths (or its
    ///   indexed value has no canonical identity, e.g. NaN): no key can be
    ///   derived, so there is nothing to probe and nothing to guard. This is
    ///   distinct from `Ok(Some(..))` below.
    /// - `Ok(Some((owner, key)))` — the posting key `key` for this
    ///   definition was derived from the record; `owner` is `Some(record_id)`
    ///   when a committed posting exists under that key, `None` when the key
    ///   is free. `key` is byte-for-byte the same key the write path uses and
    ///   the same key shape recorded in `TxContext::unique_guards`, so a
    ///   caller can stage a guard with exactly these bytes and re-validate
    ///   them at commit time.
    ///
    /// The digest/inline split (`INLINE_MAX`) is decided by
    /// `build_index_key_from_record` and verified fail-closed by
    /// `check_unique_key`; this method never hand-rolls key
    /// or posting bytes.
    ///
    /// # TRIPWIRE — production callers MUST be lock-coordinated
    ///
    /// This method reaches the store through `check_unique_key`, whose doc
    /// (and the tripwire above on `check_unique_constraint` /
    /// `lookup_by_unique_index`) establishes that every PRODUCTION caller of
    /// the unique-family read path must already hold the relevant per-table
    /// `unique_write_lock` (and DDL-safe admission, i.e. be serialized
    /// against DROP UNIQUE via `begin_write_barrier`) so a DROP UNIQUE cannot
    /// physically overlap the probe. A new production caller that is NOT
    /// already inside such a critical section MUST acquire its own
    /// `ReaderDrainGate`-style protection at that call site — do NOT rely on
    /// the unique-family lock serialization holding for free. Test-only
    /// callers are exempt.
    pub async fn probe_unique_posting(
        &self,
        name_interned: u64,
        value: &(impl RecordRef + ?Sized),
    ) -> DbResult<Option<(Option<RecordId>, Bytes)>> {
        let Some(def) = self.get_unique_index_definition(name_interned) else {
            return Err(shamir_storage::error::DbError::NotFound(format!(
                "unique index '{}' not found",
                name_interned
            )));
        };
        let Some((irk, canonical)) =
            build_index_key_from_record(true, def.name_interned, value, &def.paths)
        else {
            // Indexed field absent (or no canonical identity): distinct from
            // "key exists, owner absent".
            return Ok(None);
        };
        let index_key = irk.to_bytes();
        // Same predicate as `validate.rs`'s `unique_probe`: an INLINE posting
        // (`|C| <= INLINE_MAX`) has the canonical bytes AS the key, so no tail
        // probe is needed; a DIGEST key is only a locator and the posting's
        // tail must equal `C` (verified fail-closed in `check_unique_key`).
        let probe_canonical: Option<&[u8]> =
            (canonical.len() > INLINE_MAX).then_some(canonical.as_slice());
        let owner = self.check_unique_key(&index_key, probe_canonical).await?;
        Ok(Some((owner, index_key)))
    }

    /// Проверяет, существует ли запись с данным значением в уникальном индексе.
    ///
    /// # Возвращает
    ///
    /// - `Ok(Some(RecordId))` — запись существует
    /// - `Ok(None)` — значение свободно
    /// - `Err` — ошибка чтения
    pub(super) async fn check_unique_constraint(
        &self,
        name_interned: u64,
        values: &[InnerValue],
    ) -> DbResult<Option<RecordId>> {
        let Some(index_key) = build_index_key(true, name_interned, values) else {
            // No identity (NaN probe): matches nothing.
            return Ok(None);
        };
        let index_key = index_key.to_bytes();
        // Digest-form probe: the posting's canonical tail must equal the
        // probe's `C` (design (a)); a foreign tail is a digest collision
        // and fails closed inside `check_unique_key`.
        let probe_canonical = crate::base_index::index_keys::canonical_from_values(values);
        self.check_unique_key(
            &index_key,
            probe_canonical
                .as_deref()
                .filter(|c| c.len() > crate::model::identity::identity_bytes::INLINE_MAX),
        )
        .await
    }

    /// Check a unique constraint by its pre-computed index key bytes.
    ///
    /// P0-3a (#1011) — why the UNIQUE family gets NO `ReaderDrainGate`
    /// (unlike the regular family's `lookup_by_index`): this is the unique
    /// family's only production read chokepoint, and its ONLY production
    /// callers are `validate_unique_for_create` / `validate_unique_for_update`
    /// (via `check_unique_constraint`), BOTH of which are already serialized
    /// against DROP UNIQUE by the per-table `unique_write_lock`. The writer
    /// takes `unique_write_lock` BEFORE calling validate
    /// (`table_manager_crud.rs`: the `unique_write_lock.lock().await` at the
    /// insert/update paths precedes `validate_unique_for_create`/`_update`),
    /// and DROP UNIQUE (`drop_unique_index` → `TableManager::drop_unique_index`)
    /// runs under the same `begin_write_barrier` admission serialization. The
    /// commit-time equivalent is covered too: `pre_commit.rs` Phase 2.5 acquires
    /// every relevant table's `unique_write_lock` and holds it across Phase 2.6
    /// (which reads `info_store().get()` directly under that lock). So a DROP
    /// UNIQUE cannot physically overlap a `check_unique_key` read — adding a
    /// gate here would serialize an already-serialized path.
    ///
    /// `lookup_unique_planned` is the one reader outside that lock: it checks
    /// the planned definition again after the read.
    ///
    /// TRIPWIRE: `lookup_by_unique_index` (which delegates here) is TEST-ONLY
    /// today (verified by workspace grep — every caller lives under a `tests/`
    /// dir). If it ever gains a PRODUCTION caller that is NOT already inside a
    /// `unique_write_lock` critical section, that caller's read path MUST get
    /// its own `ReaderDrainGate` acquisition at that point — do NOT silently
    /// rely on the unique-family lock serialization holding for a new caller.
    /// Iterate over all unique index definitions.
    pub fn iter_unique_indexes(&self) -> impl Iterator<Item = IndexDefinition> + '_ {
        self.indexes_unique.iter()
    }

    /// Проверяет существование уникального индекса по его имени.
    pub fn unique_index_exists(&self, name_interned: u64) -> bool {
        self.indexes_unique.contains(name_interned)
    }

    /// Возвращает определение уникального индекса по его имени.
    pub fn get_unique_index_definition(&self, name_interned: u64) -> Option<IndexDefinition> {
        self.indexes_unique.get_index(name_interned)
    }
}
