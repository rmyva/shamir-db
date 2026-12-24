//! Phase C1 — tx-scoped read-only database handle for relational validators.
//!
//! [`ValidatorDb`] is the narrow read-only interface that a
//! [`RecordValidator`](shamir_engine_validator::validator::RecordValidator) uses for cross-table
//! (`foreign_key`, Phase C2) and self-table (`unique`, Phase C3) checks.
//!
//! # No re-entrancy deadlock
//!
//! The write path calls validators **before** staging any data or acquiring
//! any write locks (see `write_exec.rs`: `run_validators_qv` at line ~170,
//! `insert_tx_many_bytes` — the staging + exclusive-lock step — at line ~179).
//! Therefore when a validator reads through `ValidatorDb`, the current
//! transaction holds **no** locks on the keys being inspected, and the read
//! proceeds entirely on the committed snapshot (`tx.snapshot_version`)
//! without entering the commit pipeline or re-acquiring `commit_lock`.
//!
//! ## Pessimistic isolation caveat
//!
//! Under `Pessimistic` isolation, `read_one_tx` acquires a `Shared` lock via
//! `acquire_pessimistic_read_lock`. This is safe for **cross-table** FK reads
//! (different table → independent lock space). For **self-table** unique
//! reads, `exists_in_self` deliberately reads committed state through
//! `lookup_by_index` / `list_stream` (which do **not** call
//! `acquire_pessimistic_read_lock`), avoiding a self-deadlock on keys the tx
//! might later lock. Validators run pre-staging, so even under Pessimistic
//! the tx does not yet hold exclusive locks at validator time — but the
//! committed-only read path keeps the invariant structural rather than
//! temporal.
//!
//! # Read-your-own-writes (batch-unique)
//!
//! `exists_in_self` additionally probes the tx's own staging overlay
//! (`tx.write_set`) so that a batch-insert of duplicate unique values within
//! the same transaction is caught at validation time, not deferred to
//! commit-time `UniqueGuard` re-validation.

use crate::TableManager;
use crate::TableResolver;
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use shamir_collections::THasher;
use shamir_engine_validator::validator::ValidatorDbProbe;
use shamir_query_types::TableRef;
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::staging_store::StagedKind;
use shamir_types::record_view::{RecordRef, RecordView, ScalarRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

/// Batch-scoped FK parent-membership cache (L4-RV-ENGINE-3C71057D).
///
/// Created ONCE per write batch by the write executor (see
/// `execute_insert_tx`'s per-row validator loop) and threaded through
/// `run_validators_qv` → [`ValidatorDb`], it deduplicates the per-child-row
/// `exists_in_table` probes of the same (parent table, field, value): a
/// batch of N children referencing the same parent pays ONE committed-state
/// parent probe instead of N.
///
/// Only the COMMITTED-state verdict is cached. Transaction-staged parent
/// visibility stays structural and always-on:
/// * a cached positive stores the proving `RecordId`; every hit re-checks
///   the tx's staging overlay for that id (a staged `Removed`, or a staged
///   `Set` whose new bytes no longer match, voids the cached verdict);
/// * a cached negative never short-circuits past the tx's own staged
///   writes — the `staged_field_matches` overlay probe still runs on every
///   call, so a parent row staged earlier in the SAME batch is always seen
///   (read-your-own-writes, FG-3, preserved).
#[derive(Default)]
pub struct BatchFkCache {
    /// `(target table token, field id, value debug-repr) -> verdict`.
    /// Lock-free `scc` map ([`ValidatorDbProbe`] requires `Send + Sync`, and
    /// the cache is read once per child row). The key string costs one small
    /// allocation per probe, far below the parent-table scan it replaces.
    entries: scc::HashMap<FkCacheKey, FkCacheEntry, THasher>,
}

type FkCacheKey = (u64, u64, String);

/// Cached committed-state membership verdict for one `(table, field, value)`.
#[derive(Clone, Copy, Debug)]
pub enum FkCacheEntry {
    /// A committed row with this `(field, value)` exists; carries the
    /// `RecordId` that proved it (re-validated against the staging overlay
    /// on every hit — see [`BatchFkCache`]).
    Proven(RecordId),
    /// No committed row matches.
    Absent,
}

impl BatchFkCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, table_token: u64, field_id: u64, value: &QueryValue) -> Option<FkCacheEntry> {
        let key = (table_token, field_id, format!("{value:?}"));
        self.entries.read_sync(&key, |_, entry| *entry)
    }

    fn store(&self, table_token: u64, field_id: u64, value: &QueryValue, entry: FkCacheEntry) {
        let key = (table_token, field_id, format!("{value:?}"));
        // Validation correctness never depends on the cache being written.
        self.entries.upsert_sync(key, entry);
    }

    /// Distinct cached keys (test oracle for the N-children-1-probe test).
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub fn len(&self) -> usize {
        let mut count = 0;
        self.entries.iter_sync(|_, _| {
            count += 1;
            true
        });
        count
    }

    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(any(test, feature = "test-util"))]
thread_local! {
    // Test-only count of FULL parent-table scans in `exists_in_table`'s
    // fallback path — the observable for "N children referencing the same
    // parent perform exactly ONE parent scan per batch".
    static FK_FULL_SCANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // The same for the `unique` probe of the table itself.
    static SELF_FULL_SCANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn self_full_scans() -> u64 {
    SELF_FULL_SCANS.with(std::cell::Cell::get)
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn reset_fk_full_scans() {
    FK_FULL_SCANS.with(|count| count.set(0));
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn fk_full_scans() -> u64 {
    FK_FULL_SCANS.with(std::cell::Cell::get)
}

// ── QueryValue → InnerValue scalar conversion ───────────────────────────────

/// Convert a scalar `QueryValue` to `InnerValue` for index lookups.
///
/// Returns `None` for containers (`Map`/`List`/`Set`) — those cannot be
/// single-field index keys.  This mirrors `filter_value_to_inner` but works
/// on `QueryValue` directly (the form validators receive).
fn qv_scalar_to_inner(qv: &QueryValue) -> Option<InnerValue> {
    match qv {
        QueryValue::Null => Some(InnerValue::Null),
        QueryValue::Bool(b) => Some(InnerValue::Bool(*b)),
        QueryValue::Int(i) => Some(InnerValue::Int(*i)),
        QueryValue::F64(f) => Some(InnerValue::F64(*f)),
        QueryValue::Str(s) => Some(InnerValue::Str(s.clone())),
        QueryValue::Bin(b) => Some(InnerValue::Bin(b.clone())),
        QueryValue::Dec(d) => Some(InnerValue::Dec(*d)),
        QueryValue::Big(b) => Some(InnerValue::Big(b.clone())),
        _ => None,
    }
}

// Check whether a decoded record's `field` matches `value` by name.
//
// Uses `RecordView` scalar probing (zero-copy) when possible; falls back
// to `InnerValue` field traversal for non-map records.
//
// Returns `Err(DbError::Codec)` when the record is genuinely corrupt (see
// `record_field_matches_by_id`).
#[cfg(any(test, feature = "test-util"))]
thread_local! {
    static STAGED_RECHECKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn reset_staged_rechecks() {
    STAGED_RECHECKS.with(|count| count.set(0));
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub fn staged_rechecks() -> u64 {
    STAGED_RECHECKS.with(std::cell::Cell::get)
}

/// Check whether a decoded record's field (by pre-resolved `InternerKey`)
/// matches `value`.
///
/// Factored out of the retired name-based matcher so the staged-probe path can
/// resolve the field id through the tx-layered interner and reuse the same
/// matching logic.
///
/// Returns `Ok(false)` when the record decodes fine but the field is absent
/// — a legitimate "this row doesn't have that field" outcome, not
/// corruption. Returns `Err(DbError::Codec)` only when BOTH decode attempts
/// (`RecordView`, then `InnerValue`) fail on the raw bytes: a genuinely
/// corrupt row must fail the unique/FK check closed, not be silently
/// treated as "no match" — the decode-error twin of the F-65/#891
/// read-error fail-closed fix (see `fk_indexed_action_read_error_tests.rs`).
fn record_field_matches_by_id(
    record_bytes: &[u8],
    field_id: &shamir_types::core::interner::InternerKey,
    value: &QueryValue,
) -> DbResult<bool> {
    #[cfg(any(test, feature = "test-util"))]
    STAGED_RECHECKS.with(|count| count.set(count.get().saturating_add(1)));
    let path = std::slice::from_ref(field_id);
    // Try zero-copy RecordView lens first.
    if let Ok(view) = RecordView::new(record_bytes) {
        return Ok(holds_value(&view, path, value));
    }
    // Fallback: decode InnerValue tree (non-map records).
    match InnerValue::from_bytes(Bytes::copy_from_slice(record_bytes)) {
        Ok(tree) => Ok(holds_value(&tree, path, value)),
        Err(e) => Err(DbError::Codec(format!(
            "ValidatorDb::record_field_matches_by_id: record decode failed \
             (RecordView and InnerValue both failed): {e}"
        ))),
    }
}

/// Whether `record` holds `value` at `path`.
fn holds_value(
    record: &impl RecordRef,
    path: &[shamir_types::core::interner::InternerKey],
    value: &QueryValue,
) -> bool {
    if let Some(actual) = record.scalar_at(path) {
        return scalar_ref_matches_query_value(&actual, value);
    }
    // A big integer is no borrowed scalar.
    match record.materialize_at(path) {
        Some(InnerValue::Big(big)) => numeric_eq_values(&QueryValue::Big(big), value),
        _ => false,
    }
}

/// Compare a `ScalarRef` against a `QueryValue` for equality — THE ONE
/// RULE via [`shamir_types::record_view::scalar_ref_numeric_eq`] (equal
/// canonical numeric keys AND neither side NaN). This is the funnel every
/// FK/unique match path (scan, staged probe, index recheck, insert-side
/// schema FK) goes through. `pub(crate)` so the FK tests can pin the
/// INSERT-side cross-type matching directly.
#[doc(hidden)]
pub fn scalar_ref_matches_query_value(actual: &ScalarRef<'_>, value: &QueryValue) -> bool {
    shamir_types::record_view::scalar_ref_numeric_eq(*actual, value)
}

// ── ValidatorDb ─────────────────────────────────────────────────────────────

/// Tx-scoped read-only database handle for relational validators.
///
/// Carries everything a `foreign_key` (C2) or `unique` (C3) validator needs
/// to inspect database state **on the current transaction's snapshot**
/// without re-entering the write/commit pipeline:
///
/// - `tx` — the active `TxContext`; reads are capped at `tx.snapshot_version`.
/// - `self_table` — the `TableManager` of the table being written (for
///   self-table unique checks).
/// - `resolver` — optional `TableResolver` for cross-table FK lookups.
///   `None` when no resolver is wired (unit tests, standalone table without
///   a repo context).
///
/// **All reads go through the existing read path** (`read_one_tx`,
/// `lookup_by_index`, `list_stream`, `mvcc.get_at`) — never through
/// `DbGateway` (which is autocommit-per-op and would deadlock the batch
/// planner).
pub struct ValidatorDb<'a> {
    /// The active transaction — reads see `snapshot_version`.
    pub tx: &'a shamir_tx::TxContext,
    /// The table being written (self-table for unique checks).
    pub self_table: &'a TableManager,
    /// Cross-table resolver for FK semi-joins. `None` in contexts without a
    /// repo-level resolver (tests, standalone tables).
    pub resolver: Option<&'a dyn TableResolver>,
    /// Optional batch-scoped FK parent-membership cache
    /// (L4-RV-ENGINE-3C71057D). `None` (the default via
    /// [`ValidatorDb::new`]) keeps the historical probe-per-call behavior;
    /// the write executor attaches one per write batch via
    /// [`ValidatorDb::new_with_fk_cache`] so N children referencing the
    /// same parent row perform ONE committed-state probe.
    pub fk_cache: Option<&'a BatchFkCache>,
    /// Repository of the written table: a foreign key names a parent table of
    /// that repository. `None` leaves the parent reference on the default one.
    pub repo_name: Option<&'a str>,
}

/// Grouped optional context threaded into `run_validators_qv` /
/// `run_validators_views` (keeps those signatures within clippy's
/// argument budget): the cross-table [`TableResolver`] and the
/// batch-scoped [`BatchFkCache`].
#[derive(Default)]
pub struct ValidatorFkCtx<'a> {
    /// Repo scope for typed validator faults.
    pub repo: u64,
    /// Repository of the written table, where FK parents are resolved.
    pub repo_name: Option<&'a str>,
    /// Cross-table resolver for FK semi-joins. `None` when unavailable.
    pub resolver: Option<&'a dyn TableResolver>,
    /// Batch-scoped FK parent-membership cache; `None` for probe-per-call.
    pub fk_cache: Option<&'a BatchFkCache>,
}

impl<'a> ValidatorDb<'a> {
    /// Construct a validator DB handle.
    ///
    /// `resolver` may be `None` — cross-table `exists_in` will then return
    /// `Ok(false)` (fail-open for FK when no resolver is available, matching
    /// the Phase B scalar-bridge "skip silently when unavailable" precedent).
    pub fn new(
        tx: &'a shamir_tx::TxContext,
        self_table: &'a TableManager,
        resolver: Option<&'a dyn TableResolver>,
    ) -> Self {
        Self {
            tx,
            self_table,
            resolver,
            fk_cache: None,
            repo_name: None,
        }
    }

    /// Construct a validator DB handle with a batch-scoped FK membership
    /// cache attached (L4-RV-ENGINE-3C71057D). The cache MUST be created
    /// once per write batch and shared by every per-row
    /// `run_validators_qv` invocation of that batch.
    pub fn new_with_fk_cache(
        tx: &'a shamir_tx::TxContext,
        self_table: &'a TableManager,
        resolver: Option<&'a dyn TableResolver>,
        fk_cache: &'a BatchFkCache,
    ) -> Self {
        Self {
            tx,
            self_table,
            resolver,
            fk_cache: Some(fk_cache),
            repo_name: None,
        }
    }

    // ── FK semi-join (cross-table) ──────────────────────────────────────

    /// Check whether a record exists in **another** table where `field`
    /// equals `value`, visible at this tx's snapshot plus its staged overlay.
    ///
    /// This is the `foreign_key` primitive (Phase C2): the validator confirms
    /// that a referenced value exists in the parent table.
    ///
    /// # Read path
    ///
    /// 1. Resolve `table` via the [`TableResolver`] → target `TableManager`.
    /// 2. If an index covers `field`, use `lookup_by_index` (O(log n)) and
    ///    re-check candidates against staged updates and deletes.
    /// 3. Otherwise, scan via `list_stream`, masking staged ids, and match
    ///    by field name.
    /// 4. FG-3: additionally probe THIS tx's own `write_set` entry for the
    ///    resolved target table (a staged insert into the parent table,
    ///    earlier in the SAME tx, not yet committed — e.g. insert-parent then
    ///    insert-child-referencing-it in one batch). Mirrors
    ///    `exists_in_self`'s staged-probe step, generalised to a table other
    ///    than `self_table`.
    ///
    /// All reads are on `tx.snapshot_version` — **no write locks acquired**,
    /// **no commit pipeline re-entry**, **no `DbGateway` (autocommit)**.
    ///
    /// Returns `Ok(false)` when no resolver is attached (fail-open).
    pub async fn exists_in(
        &self,
        table: &TableRef,
        field: shamir_query_types::read::FieldId,
        value: &QueryValue,
    ) -> DbResult<bool> {
        let Some(resolver) = self.resolver else {
            // No cross-table resolver — fail-open (skip the FK check).
            // Matches Phase B scalar-bridge precedent: unavailable capability
            // → silent skip, never panic.
            return Ok(false);
        };
        let target = resolver.resolve(table).await?;
        self.exists_in_table(&target, field, value).await
    }

    /// Internal: probe a resolved target table for `field == value`.
    ///
    /// L4-RV-ENGINE-3C71057D: when a batch-scoped [`BatchFkCache`] is
    /// attached (see [`ValidatorDb::new_with_fk_cache`]), the COMMITTED-state
    /// membership verdict is cached per (target table, field, value) for the
    /// whole write batch. Staged visibility is preserved structurally:
    /// * a cached positive carries the proving `RecordId`, re-checked against
    ///   the staging overlay on every hit (a staged `Removed`, or a staged
    ///   `Set` that no longer matches, voids the cached verdict), and
    /// * a cached negative never short-circuits past the tx's own staged
    ///   writes — `staged_field_matches` still runs on every call, so a
    ///   parent row staged earlier in the SAME batch/tx is always seen.
    async fn exists_in_table(
        &self,
        target: &TableManager,
        field: shamir_query_types::read::FieldId,
        value: &QueryValue,
    ) -> DbResult<bool> {
        let target_token = target.table_token();
        let staging = self.tx.write_set.get(&target_token);
        // Fields are compiled ids: the lens key is the same number wrapped —
        // no dictionary lookup on the probe path at all (§C).
        let field_key = shamir_types::core::interner::InternerKey::new(field.get());
        let staged_field_id = Some(field_key.clone());

        // ── Batch-scoped cache lookup (committed-state verdict only) ──
        if let Some(cache) = self.fk_cache {
            {
                if let Some(hit) = cache.get(target_token, field.get(), value) {
                    match hit {
                        FkCacheEntry::Proven(id) => {
                            // Re-validate the proving row against this tx's
                            // staged overlay. A staged removal/overwrite of
                            // the proving row invalidates the cached verdict —
                            // and because another committed row may still
                            // match (parent fields are not necessarily
                            // unique), invalidation must fall through to a
                            // FULL committed re-probe, not conclude absent
                            // from this one id.
                            let invalidated = match staging.and_then(|s| s.staged_op(id.as_bytes()))
                            {
                                Some(StagedKind::Removed) => true,
                                Some(StagedKind::Set(bytes)) => {
                                    !record_field_matches_by_id(bytes.as_ref(), &field_key, value)?
                                }
                                None => false,
                            };
                            if !invalidated {
                                return Ok(true);
                            }
                            // Fall through to the committed re-probe below;
                            // the staged-overlay probe runs after it as usual.
                        }
                        FkCacheEntry::Absent => {
                            // Cached-absent is safe to combine with the
                            // staged-overlay probe only: this tx's staged
                            // parents stay visible (FG-3), and committed
                            // state at the tx snapshot cannot gain rows.
                            return match staged_field_id.as_ref() {
                                Some(field_id) => {
                                    self.staged_field_matches(target_token, field_id, value)
                                }
                                None => Ok(false),
                            };
                        }
                    }
                }
            }
        }

        // ── Committed-state probe (index fast-path, then full scan) ──
        let proven = self
            .committed_membership_probe(target, field, value)
            .await?;
        if let Some(cache) = self.fk_cache {
            cache.store(
                target_token,
                field.get(),
                value,
                proven.map_or(FkCacheEntry::Absent, FkCacheEntry::Proven),
            );
        }
        // A committed parent satisfies the FK on its own; the staged overlay
        // below only adds parents that exist solely in this tx's write set.
        if let Some(id) = proven {
            // The commit checks that the row still holds the key. A row this
            // transaction changed itself is its own business.
            if staging.is_none_or(|s| s.staged_op(id.as_bytes()).is_none()) {
                self.tx
                    .record_parent_ref(target_token, id, field.get(), value);
            }
            return Ok(true);
        }

        // FG-3: read-your-own-writes for cross-table FK checks — probe this
        // tx's own staged writes to the TARGET table (a parent row inserted
        // earlier in the SAME tx, not yet committed, never reachable via the
        // index or the committed-store scan above, and — now — never
        // short-circuited by the batch cache either). Resolved through the
        // TARGET table's token, not `self_table`'s — this is the key
        // difference from `exists_in_self`'s self-table staged probe.
        if let Some(field_id) = staged_field_id {
            if self.staged_field_matches(target_token, &field_id, value)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Committed-state membership probe for `exists_in_table`: returns the
    /// `RecordId` of a committed (non-staged-superseded) row whose `field`
    /// equals `value`, or `None` when no committed row matches.
    ///
    /// Fast path: single-field index lookup (staging-aware). Fallback: full
    /// scan with field match (committed store only) — the O(parent_rows)
    /// path the batch cache amortizes to once per (table, field, value) key.
    async fn committed_membership_probe(
        &self,
        target: &TableManager,
        field: shamir_query_types::read::FieldId,
        value: &QueryValue,
    ) -> DbResult<Option<RecordId>> {
        let target_token = target.table_token();
        let staging = self.tx.write_set.get(&target_token);
        // Compiled-id probe path: no dictionary lookup at all (§C).
        let field_key = shamir_types::core::interner::InternerKey::new(field.get());

        // Fast path: single-field index lookup.
        if let Some(inner_value) = qv_scalar_to_inner(value) {
            {
                let field_path = [field.get()];
                if let Some(index) = target.plan_equality_index(&field_path) {
                    // P0-3a (#1011): `None` = DROP in its drain→sweep window —
                    // index momentarily unusable; fall through to the full scan
                    // below instead of treating it as "no match" (which would
                    // wrongly let a duplicate pass validation).
                    if let Some(ids) = target
                        .lookup_equal(index, std::slice::from_ref(&inner_value))
                        .await?
                    {
                        for id in ids.iter() {
                            match staging.and_then(|s| s.staged_op(id.as_bytes())) {
                                Some(StagedKind::Removed) => continue,
                                Some(StagedKind::Set(bytes)) => {
                                    if record_field_matches_by_id(
                                        bytes.as_ref(),
                                        &field_key,
                                        value,
                                    )? {
                                        return Ok(Some(*id));
                                    }
                                }
                                None => return Ok(Some(*id)),
                            }
                        }
                        // Index candidates are exhausted after applying staging;
                        // the index already covers the whole store and can only
                        // agree with a scan — conclusive absent.
                        return Ok(None);
                    }
                } else {
                    // Audit group 25 / defect 1: no single-field index covers
                    // this FK's referenced field on the parent table, so the
                    // scan below is O(parent_rows). With a batch-scoped
                    // [`BatchFkCache`] attached (L4-RV-ENGINE-3C71057D) the
                    // scan amortizes to once per (table, field, value) per
                    // write batch instead of once per child row; without one
                    // it still runs per child row.
                    log::warn!(
                        "ValidatorDb::exists_in_table: FK check on field id {} has no \
                         single-field index on the referenced table — falling back to a \
                         full table scan per child row (O(batch_size * parent_rows) for a \
                         multi-row write). Add a single-field index on field id {} to avoid this.",
                        field.get(),
                        field.get()
                    );
                }
            }
        }

        // Fallback: full scan with field match (committed store only).
        #[cfg(any(test, feature = "test-util"))]
        FK_FULL_SCANS.with(|c| c.set(c.get() + 1));
        let batch_size = 1000;
        let stream = target.list_stream(batch_size);
        futures::pin_mut!(stream);
        while let Some(batch_result) = stream.next().await {
            let batch = batch_result?;
            for (id, cow) in batch {
                if staging.is_some_and(|s| s.staged_op(id.as_bytes()).is_some()) {
                    continue;
                }
                let bytes: Bytes = match cow {
                    crate::record_cow::RecordCow::Borrowed(b) => b,
                    crate::record_cow::RecordCow::Owned(tree) => {
                        // Aggregate path: serialize once for uniform matching.
                        tree.to_bytes().map_err(|e| {
                            DbError::Codec(format!(
                                "ValidatorDb::exists_in_table owned serialize: {e}"
                            ))
                        })?
                    }
                };
                if record_field_matches_by_id(bytes.as_ref(), &field_key, value)? {
                    return Ok(Some(id));
                }
            }
        }
        Ok(None)
    }

    /// FG-3 helper: does this tx's own staged (uncommitted) write_set for
    /// `target_token` contain a row where `field_id == value`? Shared by
    /// both `exists_in_table` exit paths (index-conclusive and full-scan
    /// fallback) so the staged-overlay probe isn't duplicated.
    fn staged_field_matches(
        &self,
        target_token: u64,
        field_id: &shamir_types::core::interner::InternerKey,
        value: &QueryValue,
    ) -> DbResult<bool> {
        let Some(staging) = self.tx.write_set.get(&target_token) else {
            return Ok(false);
        };
        // Staged candidates come from the lazy field index; exact matching below
        // preserves predicate semantics while avoiding a full write-set scan.
        for (_, bytes) in staging.probe_field(field_id, value) {
            if record_field_matches_by_id(bytes.as_ref(), field_id, value)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a committed row of this table holds `value`, by reading all.
    async fn scan_self_for(
        &self,
        field_key: &shamir_types::core::interner::InternerKey,
        value: &QueryValue,
        exclude_rid: Option<&RecordId>,
    ) -> DbResult<bool> {
        let table = self.self_table;
        #[cfg(any(test, feature = "test-util"))]
        SELF_FULL_SCANS.with(|c| c.set(c.get() + 1));
        let batch_size = 1000;
        let stream = table.list_stream(batch_size);
        futures::pin_mut!(stream);
        while let Some(batch_result) = stream.next().await {
            let batch = batch_result?;
            for (id, cow) in batch {
                if Some(&id) == exclude_rid {
                    continue;
                }
                let bytes: Bytes = match cow {
                    crate::record_cow::RecordCow::Borrowed(b) => b,
                    crate::record_cow::RecordCow::Owned(tree) => tree.to_bytes().map_err(|e| {
                        DbError::Codec(format!("ValidatorDb::exists_in_self owned serialize: {e}"))
                    })?,
                };
                if record_field_matches_by_id(bytes.as_ref(), field_key, value)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    // ── Unique probe (self-table) ───────────────────────────────────────

    /// Check whether a record exists in the **same** table where `field`
    /// equals `value`, visible at the snapshot **plus** this tx's own
    /// staged writes.
    ///
    /// This is the `unique` primitive (Phase C3). The `exclude_rid` parameter
    /// allows an UPDATE to exclude the record being modified (so changing
    /// a non-unique field does not self-conflict).
    ///
    /// # Read path (committed state)
    ///
    /// Reads **committed** state via `lookup_by_index` (if an index covers
    /// `field`) or `list_stream` (fallback scan). These paths do **not**
    /// call `acquire_pessimistic_read_lock`, so there is no self-deadlock
    /// risk even under Pessimistic isolation.
    ///
    /// # Read-your-own-writes (staged overlay)
    ///
    /// Additionally probes `tx.write_set` for this table — staged inserts in
    /// the same tx that match `field == value`. This catches batch-insert
    /// duplicates within one tx (which `lookup_by_index` cannot see because
    /// postings are applied only at commit).
    ///
    /// Returns `Ok(true)` if any committed record OR staged write matches
    /// (and is not excluded by `exclude_rid`).
    pub async fn exists_in_self(
        &self,
        field: shamir_query_types::read::FieldId,
        value: &QueryValue,
        exclude_rid: Option<&RecordId>,
    ) -> DbResult<bool> {
        let table = self.self_table;
        let field_key = shamir_types::core::interner::InternerKey::new(field.get());

        // --- 1. Committed state via a hash or unique index ---
        let mut answered = false;
        if let Some(inner_value) = qv_scalar_to_inner(value) {
            let field_path = [field.get()];
            if let Some((index, _)) = table.plan_keyed_index(&[&field_path]) {
                // `None` = DROP in its drain→sweep window: the scan below
                // decides, so a duplicate cannot pass.
                if let Some(ids) = table
                    .lookup_equal(index, std::slice::from_ref(&inner_value))
                    .await?
                {
                    if ids.iter().any(|id| Some(id) != exclude_rid) {
                        return Ok(true);
                    }
                    // The index covers every committed row: no other holds it.
                    answered = true;
                }
            }
        }

        // --- 2. Committed state via scan (fallback) ---
        if !answered && self.scan_self_for(&field_key, value, exclude_rid).await? {
            return Ok(true);
        }

        // --- 3. Staged writes in this tx (read-your-own-writes) ---
        //
        // Fields are compiled ids: the staged lens key is the same number
        // wrapped, so overlay-minted staged rows match directly — no
        // dictionary resolution at all (§C).
        let table_token = table.table_token();
        if let Some(staging) = self.tx.write_set.get(&table_token) {
            // Probe indexed staged candidates and retain the exact field recheck.
            for (key, bytes) in staging.probe_field(&field_key, value) {
                if let Some(rid) = exclude_rid {
                    if key.as_ref() == rid.as_bytes() {
                        continue;
                    }
                }
                if record_field_matches_by_id(bytes.as_ref(), &field_key, value)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[async_trait]
impl ValidatorDbProbe for ValidatorDb<'_> {
    fn repo_name(&self) -> Option<&str> {
        self.repo_name
    }

    async fn exists_in(
        &self,
        table: &TableRef,
        field: shamir_query_types::read::FieldId,
        value: &QueryValue,
    ) -> DbResult<bool> {
        ValidatorDb::exists_in(self, table, field, value).await
    }

    async fn exists_in_self(
        &self,
        field: shamir_query_types::read::FieldId,
        value: &QueryValue,
        exclude_rid: Option<&RecordId>,
    ) -> DbResult<bool> {
        ValidatorDb::exists_in_self(self, field, value, exclude_rid).await
    }
}
