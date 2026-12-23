//! Two-mode interner wrapper for tx-aware paths.
//!
//! See `docs/dev-artifacts/pre-transactional/03-repo-coordinator.md` §2.3 and D5 in
//! `architectural-decisions.md` for rationale.

use scc::hash_map::Entry::{Occupied, Vacant};
use scc::HashMap as SccHashMap;
use shamir_collections::{TFxMap, THasher};
use shamir_storage::error::DbResult;
use shamir_types::core::interner::{Interner, InternerError, InternerKey};
use std::sync::atomic::{AtomicU64, Ordering};

/// Starting value for overlay ids. Any id >= this value is treated as an
/// unmerged overlay id. On merge it is remapped to a real base id.
///
/// 2^48 is high enough that the real base interner will never reach it in
/// practice, and leaves billions of overlay ids per tx.
pub const OVERLAY_ID_BASE: u64 = 1u64 << 48;

/// Two-mode wrapper over a shared [`Interner`].
///
/// * `Direct` — non-tx path, forwards to `base` directly (zero overhead).
/// * `Layered` — tx path: reads check `base` then `overlay`; new keys are
///   allocated in `overlay` with ids >= [`OVERLAY_ID_BASE`].
pub enum LayeredInterner<'a> {
    Direct(&'a Interner),
    Layered {
        base: &'a Interner,
        overlay: &'a SccHashMap<String, u64, THasher>,
        next_overlay_id: &'a AtomicU64,
    },
}

impl<'a> LayeredInterner<'a> {
    /// cancel-safe: yes — delegates to the synchronous `try_touch_sync` (see
    /// the DEADLOCK FIX note below); once polled it runs to `Ready` without
    /// suspending, so it cannot be dropped mid-execution.
    ///
    /// Return the id for `key`, allocating if necessary.
    ///
    /// * `Direct` → `base.touch_ind`.
    /// * `Layered` → `base.get_ind` first; if absent, inserts into
    ///   `overlay` with an id from `next_overlay_id`.
    ///
    /// DEADLOCK FIX (same class as #589 / `cells` map commit `7a4abf62`,
    /// H1+H2 commit `621776bd`, H3 commit `dcfaf825`, H4+H5 commit
    /// `2d0f4115`): this fn now delegates to the SYNCHRONOUS `try_touch_sync`
    /// instead of acquiring the `overlay` map's bucket lock via
    /// `entry_async`'s lock-HANDOFF path. The `overlay` map is also touched
    /// by the SYNCHRONOUS accessors `try_touch_sync` (`entry_sync`, every tx
    /// write) and `get_str` (`iter_sync`, reverse lookups); mixing `_async`
    /// lock-handoff (saa grants the bucket lock to the suspended waiter
    /// TASK, which then holds it while unpolled in tokio's run queue) with
    /// synchronous accessors that PARK the calling OS thread on the same
    /// bucket is the same whole-runtime deadlock class as #589.
    ///
    /// RISK FRAMING — hygiene, NOT an active hazard (read before
    /// "fixing"): unlike #589 / H1-H5, the `overlay` map is
    /// **per-`TxContext`** (`TxContext::interner_overlay`, one instance per
    /// transaction), and a tx's operations — writes via `try_touch_sync`,
    /// validator reads via `get_id`, the Phase-1 merge via
    /// [`commit_interner_overlay`] — execute SEQUENTIALLY on that tx's
    /// single logical-task timeline. No current call path has two
    /// different tasks concurrently touching the SAME `TxContext`'s overlay
    /// instance, so the cross-task interleaving the #589 fix closes does
    /// NOT exist here today. This conversion is for convention consistency
    /// (workspace rule: every lock-acquiring op on a map that has ANY
    /// synchronous accessor must itself be synchronous) and to close the
    /// landmine for any FUTURE intra-tx parallelism (e.g. concurrent batch
    /// ops sharing one `TxContext`). The fn stays `async` to keep its call
    /// sites / public signature unchanged (it is test-exercised as
    /// `touch(...).await`); it no longer suspends.
    pub async fn touch(&self, key: &str) -> Result<u64, InternerError> {
        self.try_touch_sync(key)
    }

    /// Fallible sync intern. `Direct` forwards the base interner's typed
    /// quota error (RU8); `Layered` cannot fail on a base miss — new names
    /// go to the per-tx overlay, so only a pre-existing base error surfaces.
    pub fn try_touch_sync(&self, key: &str) -> Result<u64, InternerError> {
        match self {
            Self::Direct(base) => base.touch_ind(key).map(|t| t.key().id()),
            Self::Layered {
                base,
                overlay,
                next_overlay_id,
            } => {
                if let Some(ik) = base.get_ind(key) {
                    return Ok(ik.id());
                }
                let entry = overlay.entry_sync(key.to_string());
                match entry {
                    Occupied(oe) => Ok(*oe.get()),
                    Vacant(ve) => {
                        let id = next_overlay_id.fetch_add(1, Ordering::SeqCst);
                        Ok(*ve.insert_entry(id).get())
                    }
                }
            }
        }
    }

    /// cancel-safe: yes — read-only lookup. `Direct` branch is sync;
    /// `Layered` branch issues at most one `overlay.read_sync` which
    /// performs no state mutation (and no longer suspends — see the
    /// DEADLOCK FIX note).
    ///
    /// Lookup without allocating an id.
    ///
    /// * `Direct` → `base.get_ind`.
    /// * `Layered` → `base.get_ind`, then `overlay.read_sync`.
    ///
    /// DEADLOCK FIX (same class as #589 / `cells` map commit `7a4abf62`):
    /// `read_sync`, NOT `read_async`. The `overlay` map is also touched by
    /// the SYNCHRONOUS accessors `try_touch_sync` (`entry_sync`, every tx
    /// write) and `get_str` (`iter_sync`, reverse lookups); `read_async`'s
    /// wait path is lock-HANDOFF — saa grants the shared bucket lock to the
    /// suspended reader TASK, which then holds it while unpolled in tokio's
    /// run queue — while the synchronous accessors PARK the calling OS
    /// thread on the same bucket. Mixing them is the same whole-runtime
    /// deadlock class as #589.
    ///
    /// RISK FRAMING — hygiene, NOT an active hazard: the `overlay` map is
    /// **per-`TxContext`** (one instance per transaction) and this fn runs
    /// on a single tx's sequential validator timeline — no current call
    /// path has two tasks concurrently touching the SAME `TxContext`'s
    /// overlay. This is a convention / future-proofing conversion (see the
    /// `touch` DEADLOCK FIX note for the full rationale), closing the
    /// landmine for any future intra-tx parallelism. The fn stays `async`
    /// to keep its call site (`validator_db.rs`, which `.await`s it)
    /// unchanged; this call no longer suspends.
    pub async fn get_id(&self, key: &str) -> Option<u64> {
        match self {
            Self::Direct(base) => base.get_ind(key).map(|k| k.id()),
            Self::Layered { base, overlay, .. } => {
                if let Some(ik) = base.get_ind(key) {
                    return Some(ik.id());
                }
                overlay.read_sync(key, |_, v| *v)
            }
        }
    }

    /// Reverse lookup: id → string.
    ///
    /// * `Direct` → `base.get_str`.
    /// * `Layered` → if id < [`OVERLAY_ID_BASE`] → base; otherwise linear
    ///   scan of overlay.
    pub fn get_str(&self, id: u64) -> Option<String> {
        match self {
            Self::Direct(base) => base
                .get_str(&InternerKey::new(id))
                .map(|arc| arc.to_string()),
            Self::Layered { base, overlay, .. } => {
                if id < OVERLAY_ID_BASE {
                    base.get_str(&InternerKey::new(id))
                        .map(|arc| arc.to_string())
                } else {
                    let mut found: Option<String> = None;
                    overlay.iter_sync(|k: &String, v: &u64| {
                        if *v == id {
                            found = Some(k.clone());
                            return false;
                        }
                        true
                    });
                    found
                }
            }
        }
    }
}

/// cancel-safe: yes (after the H6 lock-fix) — `overlay.iter_sync` builds
/// the pending list and the loop then calls `base.touch_ind` (sync), all in
/// ONE non-suspending sweep. With `_sync` accessors (see the DEADLOCK FIX
/// note at the `iter_sync` call below) this fn has NO `.await` point, so
/// once polled it runs to `Ready` and cannot be dropped mid-loop.
/// (Previously, with `iter_async`, a mid-loop cancellation could leave base
/// with a subset of merged ids and the caller without a complete remap —
/// harmless because `touch_ind` is idempotent, but the fn had to be re-run
/// under the same `commit_mutex` to obtain a usable remap.) The fn stays
/// `async` to keep its call site unchanged.
///
/// # Calling contract & safety argument
///
/// In the current P2c / lock-free commit path this is called from
/// `pre_commit_prelock`, i.e. OUTSIDE `RepoTxGate::commit_mutex`
/// (the pre-lock phase runs concurrently with other committers —
/// see `pre_commit.rs::pre_commit_prelock`). It is still correct
/// WITHOUT the mutex because the only mutation it performs on `base`
/// is [`Interner::touch_ind`] / `touch_with_id`, which is a CAS-based
/// idempotent insert: a concurrent committer performing the same merge
/// on the same `base` interner either observes the mapping already
/// present (no-op) or inserts it (and the loser's CAS fails harmlessly).
/// The `(name → id)` assignment is deterministic per name, so two
/// concurrent merges of the same overlay entry converge to the SAME
/// base id without coordination. This CAS-idempotency of `touch_ind`
/// is the load-bearing safety property — it is NOT documented as a
/// contract on `Interner` itself, so any future change to `touch_ind`
/// that breaks idempotency would silently break this function.
///
/// The `remap` returned to the caller IS caller-local (built into a
/// fresh `TFxMap` per call), so concurrent callers do not share remap
/// state — each gets its own `{overlay_id → final_base_id}` view.
///
/// Atomically merge `overlay` into `base`. Returns a remap:
/// `overlay_id → final_base_id`. The caller rewrites any bytes
/// referencing overlay ids before flush. Result of
/// [`commit_interner_overlay`]: the id remap, the delta of genuinely new
/// entries inserted into base during merge, and EVERY entry merged.
#[derive(Debug)]
pub struct OverlayCommitResult {
    /// `overlay_id → final_base_id` for every overlay entry.
    pub remap: TFxMap<u64, u64>,
    /// Entries that were **new** to base (not previously present).
    /// Each tuple is `(field_name, base_id)`. Subset of [`merged`](Self::merged).
    pub delta: Vec<(String, u64)>,
    /// EVERY entry merged — new AND already present in base:
    /// `(field_name, final_base_id)`. A pre-existing entry can still be
    /// UNDURABLE (its base mapping may have been created in-memory by
    /// another tx that aborted before its own WAL write), so callers that
    /// must guarantee WAL coverage for ids above the persisted high-water
    /// mark filter on `merged`, not on `delta` alone. See A8 in
    /// `pre_commit_prelock`.
    pub merged: Vec<(String, u64)>,
}

pub async fn commit_interner_overlay(
    base: &Interner,
    overlay: &SccHashMap<String, u64, THasher>,
) -> DbResult<OverlayCommitResult> {
    let mut remap = TFxMap::default();
    let mut delta = Vec::new();
    let mut merged: Vec<(String, u64)> = Vec::new();
    let mut pending: Vec<(String, u64)> = Vec::new();
    // DEADLOCK FIX (same class as #589 / `cells` map commit `7a4abf62`):
    // `iter_sync`, NOT `iter_async`. The `overlay` map is also touched by
    // the SYNCHRONOUS accessors `try_touch_sync` (`entry_sync`, every tx write)
    // and `get_str` (`iter_sync`, reverse lookups); `iter_async`'s wait path
    // is lock-HANDOFF — saa grants each bucket lock to the suspended
    // iterator TASK, which then holds it while unpolled in tokio's run queue
    // — while the synchronous accessors PARK the calling OS thread on the
    // same buckets. Mixing them is the same whole-runtime deadlock class as
    // #589.
    //
    // RISK FRAMING — hygiene, NOT an active hazard: this runs EXACTLY ONCE
    // per tx, at commit time, after that tx's own writes/reads have
    // completed (nothing else touches this `TxContext`'s overlay
    // concurrently with commit), and the map is per-`TxContext` (see the
    // `touch` DEADLOCK FIX note for the full rationale). Convention /
    // future-proofing conversion only. As a side effect the whole fn is
    // now non-suspending (see the `cancel-safe` doc above). The fn stays
    // `async` to keep its call site (`pre_commit.rs`) unchanged.
    overlay.iter_sync(|k, v| {
        pending.push((k.clone(), *v));
        true
    });

    for (key, overlay_id) in pending {
        let (final_id, is_new) = match base.get_ind(&key) {
            Some(existing) => (existing.id(), false),
            None => {
                // From<InternerError> keeps the typed wire code intact.
                let ti = base
                    .touch_ind(&key)
                    .map_err(shamir_storage::error::DbError::from)?;
                (ti.key().id(), ti.is_new())
            }
        };
        remap.insert(overlay_id, final_id);
        merged.push((key.clone(), final_id));
        if is_new {
            delta.push((key, final_id));
        }
    }
    Ok(OverlayCommitResult {
        remap,
        delta,
        merged,
    })
}

/// Result of [`merge_interner_overlay_existing_names`].
#[derive(Debug)]
pub struct OverlayPartialMergeResult {
    /// `overlay_id → final_base_id` for the SUBSET of overlay entries whose
    /// name was already present in base (those were remapped; the rest are
    /// untouched and keep their overlay ids).
    pub remap: TFxMap<u64, u64>,
    /// Every entry merged: `(field_name, base_id)`. By construction these
    /// were all pre-existing in base — none was created by this call — so
    /// none is a genuinely-new delta entry, but any of them may still be
    /// undurable (id above the persisted high-water mark) and need a WAL
    /// delta from this committer (see A8 in `pre_commit_prelock`).
    pub merged: Vec<(String, u64)>,
}

/// cancel-safe: yes — read-only against `base` (`get_ind` only; NO
/// `touch_ind`), so it performs ZERO durable or shared-state mutation. A
/// cancellation mid-call leaves base untouched and the caller's overlay
/// intact; re-running is idempotent.
///
/// #2196 leak fix (commit-retry path): merge ONLY the overlay entries whose
/// name is ALREADY present in `base`, remapping those to their existing base
/// ids, and leave every truly-new name overlay-scoped. Unlike
/// [`commit_interner_overlay`] this adds NOTHING to base, so an abort after
/// this call (notably the Phase 2.6 unique-violation abort on the implicit
/// on-conflict retry path) leaks no name into the shared repo interner.
///
/// Why remapping existing names alone is sufficient for the pre-unique-
/// validation re-derivations (`rederive_base_index_ops_post_stage` /
/// `rederive_stale_value_ops_post_stage`): every base_index index definition
/// resolves its `paths` (and `name_interned`) through the BASE interner at
/// DDL time (`TableManager::intern_path` / `intern_string` call
/// `Interner::touch_ind` directly), and any DDL that registers a definition
/// on a table this tx touched is serialized behind the same per-table
/// `unique_write_lock` / writer-drain barrier this tx holds from Phase 2.5
/// until after materialize. So every definition the rederivations can see
/// references a name that was in base BEFORE the caller's first partial
/// merge — remapping exactly those names makes every record field a
/// definition references readable under base ids, and no definition can
/// reference a still-overlay (truly-new) name.
pub async fn merge_interner_overlay_existing_names(
    base: &Interner,
    overlay: &SccHashMap<String, u64, THasher>,
) -> DbResult<OverlayPartialMergeResult> {
    let mut remap = TFxMap::default();
    let mut merged: Vec<(String, u64)> = Vec::new();
    let mut pending: Vec<(String, u64)> = Vec::new();
    // `iter_sync` (NOT `iter_async`) — same DEADLOCK FIX class as
    // `commit_interner_overlay` above; see its note.
    overlay.iter_sync(|k, v| {
        pending.push((k.clone(), *v));
        true
    });

    for (key, overlay_id) in pending {
        // get_ind ONLY — never touch_ind. A name absent from base keeps its
        // overlay id and is merged later, after unique revalidation.
        if let Some(existing) = base.get_ind(&key) {
            let final_id = existing.id();
            remap.insert(overlay_id, final_id);
            merged.push((key, final_id));
        }
    }
    Ok(OverlayPartialMergeResult { remap, merged })
}
