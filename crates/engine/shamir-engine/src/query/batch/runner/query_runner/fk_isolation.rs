use shamir_query_types::batch::BatchError;
use shamir_query_types::write::{ConflictAction, DVal, InsertConflict, InsertOp, SetOp};
use shamir_types::core::interner::Interner;

use crate::query::batch::executor_traits::BatchResolver;
use crate::query::TableRef;
use crate::table::TableManager;

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct SetAfterBeginHook {
    pub(crate) reached: tokio::sync::Notify,
    pub(crate) resume: tokio::sync::Notify,
    pub(crate) calls: std::sync::atomic::AtomicUsize,
    armed: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl SetAfterBeginHook {
    pub(crate) fn new() -> Self {
        Self {
            reached: tokio::sync::Notify::new(),
            resume: tokio::sync::Notify::new(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            armed: std::sync::atomic::AtomicBool::new(true),
        }
    }

    pub(crate) async fn fire(&self) {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self
            .armed
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
        {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct SetRetryWaitHook {
    pub(crate) reached: tokio::sync::Notify,
    pub(crate) resume: tokio::sync::Notify,
    armed: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl SetRetryWaitHook {
    pub(crate) fn new() -> Self {
        Self {
            reached: tokio::sync::Notify::new(),
            resume: tokio::sync::Notify::new(),
            armed: std::sync::atomic::AtomicBool::new(true),
        }
    }

    async fn fire(&self) {
        if self
            .armed
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
        {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }
}

#[cfg(test)]
pub(crate) static TEST_SET_RETRY_WAIT_HOOK: std::sync::OnceLock<std::sync::Arc<SetRetryWaitHook>> =
    std::sync::OnceLock::new();

#[cfg(test)]
async fn fire_set_retry_wait_hook() {
    if let Some(hook) = TEST_SET_RETRY_WAIT_HOOK.get() {
        hook.fire().await;
    }
}

#[cfg(not(test))]
async fn fire_set_retry_wait_hook() {}

#[cfg(test)]
pub(crate) async fn fire_set_after_begin_hook() {
    if let Some(hook) = TEST_SET_AFTER_BEGIN_HOOK.get() {
        hook.fire().await;
    }
}

#[cfg(test)]
pub(crate) static TEST_SET_AFTER_BEGIN_HOOK: std::sync::OnceLock<
    std::sync::Arc<SetAfterBeginHook>,
> = std::sync::OnceLock::new();

/// Each Notify has one waiter; notify_one retains an early permit.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct FkRoleDecisionHook {
    pub(crate) reached: tokio::sync::Notify,
    pub(crate) resume: tokio::sync::Notify,
    pub(crate) armed: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl FkRoleDecisionHook {
    pub(crate) fn new() -> Self {
        Self {
            reached: tokio::sync::Notify::new(),
            resume: tokio::sync::Notify::new(),
            armed: std::sync::atomic::AtomicBool::new(true),
        }
    }

    async fn fire(&self) {
        if self
            .armed
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
        {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }
}

// Installation assumes nextest's per-test process isolation, as do the
// existing cache seams. Uninstalled hooks never suspend the caller.
#[cfg(test)]
pub(crate) static TEST_PARENT_PRE_ROLE_DECISION_HOOK: std::sync::OnceLock<
    std::sync::Arc<FkRoleDecisionHook>,
> = std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) static TEST_CHILD_PRE_ROLE_DECISION_HOOK: std::sync::OnceLock<
    std::sync::Arc<FkRoleDecisionHook>,
> = std::sync::OnceLock::new();

/// F-28 Step 5 (S3-C) — child-side hook: if `table_ref`'s table is flagged
/// (via `RepoCore::fk_reverse_cache`) as an FK child (it references some
/// OTHER table via a foreign key), require this tx's commit footprint to be
/// published for it, regardless of the tx's own isolation level.
///
/// This is the mechanism that makes a concurrent Serializable FK-parent
/// delete's phantom check (Phase 2-bis) have something to conflict against
/// even when THIS writer is plain Snapshot isolation (the overwhelming
/// common case for an autocommit insert/update) — see
/// `build_footprint_from_tx`'s widened gate in `shamir-tx`'s
/// `repo_tx_gate.rs`. Called at insert/update/set STAGING time, before the
/// write is staged, from both the explicit-tx and implicit-tx arms below —
/// any Snapshot-isolation writer touching an FK-child table needs its
/// footprint published, regardless of which path staged it.
///
/// **F-40: fail-CLOSED on discovery failure.** This hook is a correctness
/// precondition for the FK-race-closure guarantee (without a footprint
/// token, a concurrent Serializable FK-parent-delete's Phase 2-bis check has
/// nothing to conflict against — exactly the silent-corruption outcome S3-C
/// exists to prevent). So when FK-role discovery ITSELF fails — a
/// `resolve_repo` error, or a `get_or_build_snapshot` cache-build error —
/// the hook does NOT fall back to the permissive "assume not an FK child"
/// behavior; it widens the footprint UNCONDITIONALLY by calling
/// `TxContext::require_footprint_for` anyway. This is safe because a
/// `resolve_repo` failure here almost certainly means the SAME resolve will
/// also fail moments later for the actual write this hook precedes (the
/// table was just resolved by the caller; a transient failure tends to
/// recur on the very next FK-discovery call the write path needs), so the
/// operation is very likely to fail downstream regardless — the extra
/// footprint token is a no-practical-cost safety margin, not a source of
/// new spurious aborts on otherwise-healthy repos. A cache-build failure is
/// rarer still and would likewise recur on the next real FK-discovery call.
///
/// The first touch builds the repo graph. Entries and roles come from one
/// populated snapshot, unaffected by invalidation after acquisition.
pub(crate) async fn require_footprint_if_fk_child(
    resolver: &dyn BatchResolver,
    table_ref: &TableRef,
    table_token: u64,
    tx: &mut shamir_tx::TxContext,
) {
    let repo = match resolver.resolve_repo(&table_ref.repo).await {
        Ok(repo) => repo,
        Err(e) => {
            // F-40: fail CLOSED — discovery failed, so we cannot prove the
            // table is NOT an FK child. Widen the footprint unconditionally
            // rather than silently skipping the requirement (the old
            // permissive behavior). See this function's doc comment for why
            // this is safe and the right direction for a correctness-gating
            // hook.
            log::warn!(
                "F-40 fail-closed: require_footprint_if_fk_child: resolve_repo({}) failed ({e}) \
                 — widening footprint for table_token={table_token} anyway (cannot prove \
                 non-FK-child on discovery failure)",
                table_ref.repo
            );
            tx.require_footprint_for(table_token);
            return;
        }
    };
    let cache = repo.fk_reverse_cache();
    let repo_name = table_ref.repo.clone();
    let snapshot = match cache
        .get_or_build_snapshot(|| {
            // Fn is re-callable after a generation CAS loss.
            let repo_name = repo_name.clone();
            async move { crate::query::batch::build_reverse_fk_entries(resolver, &repo_name).await }
        })
        .await
    {
        Ok(snapshot) => snapshot,
        Err(e) => {
            // F-40: fail CLOSED — same rationale as the resolve_repo error path
            // above. A cache-build failure means we cannot prove the table is
            // NOT an FK child, so widen the footprint unconditionally rather
            // than silently skipping the requirement.
            log::warn!(
                "F-40 fail-closed: require_footprint_if_fk_child: reverse-FK scan failed for repo \
                 '{}' ({e}) — widening footprint for table_token={table_token} anyway (cannot prove \
                 non-FK-child on cache-build failure)",
                table_ref.repo
            );
            tx.require_footprint_for(table_token);
            return;
        }
    };
    #[cfg(test)]
    if let Some(hook) = TEST_CHILD_PRE_ROLE_DECISION_HOOK.get() {
        hook.fire().await;
    }
    if snapshot.is_fk_child(&table_ref.table) {
        tx.require_footprint_for(table_token);
    }
}

/// F-28 Step 5 (S3-C) — parent-side hook: decide the isolation level an
/// IMPLICIT batch tx should open at for a delete/update against
/// `table_ref`'s table.
///
/// Returns [`IsolationLevel::Serializable`](shamir_tx::IsolationLevel::Serializable)
/// iff `table_ref`'s table is flagged (via `RepoCore::fk_reverse_cache`)
/// as an FK parent with at least one non-`NoAction` action for the
/// operation kind `op` selects — `FkParentOpKind::Delete` consults
/// `FkSnapshot::is_parent_with_delete_action` (the `on_delete`
/// flag), `FkParentOpKind::Update` consults
/// `FkSnapshot::is_parent_with_update_action` (the `on_update`
/// flag). I.e. a RESTRICT/CASCADE/SET NULL fan-out is about to run against
/// it on that path. Upgrading to Serializable is what makes the fan-out's
/// child-table scans (`fk_restrict.rs`/`fk_actions.rs`/`fk_on_update.rs`)
/// record a real `TableScan` SSI predicate, closing the cross-transaction
/// TOCTOU race between "scan found no conflicting child row" and this tx's
/// eventual commit.
///
/// **F-40: fail-CLOSED on discovery failure.** When FK-role discovery ITSELF
/// fails — a `resolve_repo` error, or a `get_or_build_snapshot` cache-build
/// error — the hook returns `Serializable` (the MORE protective isolation),
/// not `Snapshot`. The old permissive fallback (return `Snapshot`, byte-
/// identical to a non-FK-parent table) was the wrong direction for a
/// correctness-gating mechanism: a discovery failure means we cannot prove
/// the table is NOT an FK parent with a non-`NoAction` action, so assume it
/// is and apply the stronger protection. This is safe for the same reason
/// `require_footprint_if_fk_child`'s fail-closed branch is safe (see that
/// function's doc): a `resolve_repo` failure here almost certainly recurs
/// for the actual delete/update this hook precedes, so the operation very
/// likely fails downstream regardless — the Serializable upgrade is a
/// no-practical-cost safety margin, not a source of new spurious aborts on
/// otherwise-healthy repos.
///
/// F-35: `op` was added because the cache used to carry only a single
/// `action` field (always `on_delete`), so the UPDATE arm — which needs the
/// `on_update` flag — silently never upgraded for an `on_delete = NoAction,
/// on_update = Restrict/Cascade/SetNull` FK. The two arms now ask the
/// cache the question matching their operation kind.
pub(crate) enum FkParentOpKind {
    Delete,
    Update,
}

pub(crate) async fn implicit_tx_isolation_for_fk_parent(
    resolver: &dyn BatchResolver,
    table_ref: &TableRef,
    op: FkParentOpKind,
) -> shamir_tx::IsolationLevel {
    let repo = match resolver.resolve_repo(&table_ref.repo).await {
        Ok(repo) => repo,
        Err(_e) => {
            // F-40: fail CLOSED — discovery failed, so we cannot prove the
            // table is NOT an FK parent with a non-`NoAction` action. Return
            // the MORE protective isolation rather than the old permissive
            // `Snapshot` fallback. See this function's doc comment.
            log::warn!(
                "F-40 fail-closed: implicit_tx_isolation_for_fk_parent: resolve_repo({}) failed \
                 ({_e}) — returning Serializable anyway (cannot prove non-FK-parent on discovery \
                 failure)",
                table_ref.repo
            );
            return shamir_tx::IsolationLevel::Serializable;
        }
    };
    let cache = repo.fk_reverse_cache();
    let repo_name = table_ref.repo.clone();
    let snapshot = match cache
        .get_or_build_snapshot(|| {
            // Fn is re-callable after a generation CAS loss.
            let repo_name = repo_name.clone();
            async move { crate::query::batch::build_reverse_fk_entries(resolver, &repo_name).await }
        })
        .await
    {
        Ok(snapshot) => snapshot,
        Err(_e) => {
            // F-40: fail CLOSED — same rationale as the resolve_repo error path
            // above. A cache-build failure means we cannot prove the table is
            // NOT an FK parent, so return the MORE protective isolation rather
            // than the old permissive `Snapshot` fallback.
            log::warn!(
                "F-40 fail-closed: implicit_tx_isolation_for_fk_parent: reverse-FK scan failed for \
                 repo '{}' — returning Serializable anyway (cannot prove non-FK-parent on \
                 cache-build failure)",
                table_ref.repo
            );
            return shamir_tx::IsolationLevel::Serializable;
        }
    };
    #[cfg(test)]
    if let Some(hook) = TEST_PARENT_PRE_ROLE_DECISION_HOOK.get() {
        hook.fire().await;
    }
    let is_fk_parent = match op {
        FkParentOpKind::Delete => snapshot.is_parent_with_delete_action(&table_ref.table),
        FkParentOpKind::Update => snapshot.is_parent_with_update_action(&table_ref.table),
    };
    if is_fk_parent {
        shamir_tx::IsolationLevel::Serializable
    } else {
        shamir_tx::IsolationLevel::Snapshot
    }
}

/// F-28 Step 5 (S3-C) — bounded retry budget for an implicit FK-relevant
/// delete/update that was opportunistically upgraded to Serializable.
///
/// Upgrading to Serializable means the implicit tx CAN now abort with
/// `CommitError::PhantomConflict`/`SsiConflict` (surfaced as the coded
/// `"tx_conflict"` — see `commit_implicit_batch_tx`) in cases
/// that used to always succeed under plain Snapshot (Snapshot never
/// aborts). A genuine, persistent write-write race SHOULD abort and reach
/// the caller — but an already-resolved race (the conflicting concurrent
/// writer committed first and is simply gone by the next attempt) should
/// not surface as a client-visible error for what is, from the caller's
/// perspective, a perfectly ordinary single delete/update. Re-running the
/// WHOLE attempt (re-plan the FK fan-out against the fresh snapshot, then
/// re-commit) resolves that case transparently.
///
/// This codebase has no pre-existing generic "retry on tx_conflict" wrapper
/// (searched `query_runner.rs` or a `db_execute.rs`-equivalent) to match, so
/// this is intentionally minimal and tightly scoped: a small fixed bound
/// (never unbounded), applied ONLY to the two call sites that perform this
/// specific opportunistic isolation upgrade (implicit DELETE/UPDATE against
/// an FK-flagged parent table). After the bound is exhausted the LAST
/// error is returned unchanged (never swallowed) — the caller sees the same
/// coded `tx_conflict` a non-retried commit would have produced.
const FK_SERIALIZABLE_RETRY_ATTEMPTS: u32 = 3;

/// Run `attempt` up to [`FK_SERIALIZABLE_RETRY_ATTEMPTS`] times, retrying
/// only on a coded `"tx_conflict"` `BatchError` (the SSI/phantom/wound-wait
/// abort family — see `commit_implicit_batch_tx`'s mapping).
/// Any other error, or the final attempt's error once the budget is
/// exhausted, is returned as-is — never swallowed.
///
/// `attempt` is re-invoked from scratch on each retry (a fresh closure call),
/// so the caller's body must be safe to re-run wholesale: re-resolve/re-plan
/// against a fresh implicit tx, not resume a half-finished one. Both call
/// sites below satisfy this — each `attempt` begins a brand-new implicit tx
/// internally.
pub(super) async fn retry_on_tx_conflict<F, Fut, T>(mut attempt: F) -> Result<T, BatchError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, BatchError>>,
{
    let mut last_err = None;
    for _ in 0..FK_SERIALIZABLE_RETRY_ATTEMPTS {
        match attempt().await {
            Ok(v) => return Ok(v),
            Err(e) if e.code() == Some("tx_conflict") => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    // Budget exhausted — surface the last (coded) conflict unchanged.
    #[expect(
        clippy::expect_used,
        reason = "guard: loop budget guarantees a prior error"
    )]
    Err(last_err.expect("loop runs at least once, so an exhausted budget always has an error"))
}

// ---------------------------------------------------------------------------
// #2196 — implicit get-or-create race closure (insert on_conflict select /
// upsert `SetOp`).
// ---------------------------------------------------------------------------

/// #2196: retry budget for the implicit single-op get-or-create race closure.
///
/// A concurrent writer may commit the SAME unique target key between this
/// arm's snapshot and its commit; the commit pipeline's unconditional unique
/// re-validation (or the stage-time validator) then aborts with a
/// `CommitError::UniqueViolation` / `DbError::DuplicateKey` whose violated
/// index id is the op's own target index. The conflict is already RESOLVED
/// on the committed snapshot
/// (the winning writer's row is committed and visible), so a full re-run of
/// the attempt — fresh implicit begin → fresh stage → fresh commit — finds
/// the committed row and returns it (insert `on_conflict select`) or merges
/// into it (upsert). At most [`UNIQUE_CONFLICT_RETRY_ATTEMPTS`] FULL
/// attempts total; after the budget is exhausted the last error is returned
/// unchanged, exactly as a non-retried commit would have surfaced it.
const UNIQUE_CONFLICT_RETRY_ATTEMPTS: u32 = 3;

#[derive(Clone)]
pub(in crate::query::batch) enum UniqueRetryCause {
    /// Stage-time `DuplicateKey` or commit-time `UniqueViolation` whose
    /// parsed violating index id is one of the op's own precomputed target
    /// unique index ids. No same-key or value proof is needed: the target
    /// ids come from the registered definitions before the attempt (stage:
    /// `target_index_ids`; commit: `insert_on_conflict_target_index_ids` and
    /// `set_target_index_ids`, via `commit_unique_retry_cause`), so an id
    /// match is a genuine violation of the op's own target index. No key
    /// bytes are carried; the next attempt re-derives everything from a
    /// fresh snapshot.
    TargetIndexMatch,
    /// The table's typed proof of an implicit stale-snapshot target lookup.
    StaleSnapshotTarget,
}

/// #2196 item B (zero-trust re-review): parse the violating unique index's
/// interned id out of a stage-time `DbError::DuplicateKey` message — the
/// exact format every unique-index validator in
/// `crates/index/shamir-index/src/base_index/index_manager_unique/validate.rs`
/// emits (`validate_unique_for_create_with_released`,
/// `validate_unique_for_create_with_defs`, `validate_unique_for_update`):
///
/// `Unique index '<name_interned>' violated: value already exists for record <id>`
///
/// `name_interned` is always the decimal form of the definition's interned
/// id (`format!("Unique index '{}' violated...", def.name_interned)`), so a
/// strict prefix/separator/middle/decimal parse is total over validator
/// output and yields `None` for everything else — batch-local duplicates
/// ("violated within batch"), DDL messages, and any prose — which the caller
/// treats as fail-closed (never retried).
pub(in crate::query::batch) fn unique_violation_index(detail: &str) -> Option<u64> {
    const PREFIX: &str = "Unique index '";
    const MIDDLE: &str = "' violated: value already exists for record ";
    let rest = detail.strip_prefix(PREFIX)?;
    let end = rest.find(MIDDLE)?;
    rest[..end].parse::<u64>().ok()
}

/// #2196 item B: the target unique index id(s) for an implicit upsert
/// (`SetOp`) — derived CONSERVATIVELY from the registered unique definitions
/// only, with NO post-error lookup of any posting/record: the SET key
/// document's top-level field ids are used directly (a non-map key fails
/// closed to the empty set), and every unique definition whose path
/// set EXACTLY equals that field-id set (same length, all single-segment
/// top-level paths, order-independent set equality) contributes its
/// `name_interned` id. No `IndexState` filter, matching
/// the exact-set rule above: the write path validates ALL
/// registered unique indexes regardless of lifecycle state, so the violating
/// id can originate from a `Building` index too. The caller retries a
/// stage-time `DuplicateKey` ONLY when `unique_violation_index(detail)`
/// parses to one of these ids — a FOREIGN unique index's violation parses to
/// a different id (or to `None`) and never enters the retry budget; no
/// owner id or key value is ever compared after the error.
pub(in crate::query::batch) fn set_target_index_ids(
    table: &TableManager,
    _interner: &Interner,
    op: &SetOp,
) -> Vec<u64> {
    let DVal::Map(map) = &op.key else {
        return Vec::new();
    };
    let key_ids: Vec<u64> = map.keys().map(|field| field.get()).collect();
    target_index_ids_for_field_ids(table, &key_ids)
}

/// Shared exact-field-set target-index-id derivation behind
/// [`set_target_index_ids`] and [`insert_on_conflict_target_index_ids`]:
/// every unique definition whose path set EXACTLY equals that field-id
/// set contributes its `name_interned` id — same rules, same
/// no-IndexState-filter rationale, as documented on [`set_target_index_ids`].
fn target_index_ids_for_field_ids(table: &TableManager, key_ids: &[u64]) -> Vec<u64> {
    if key_ids.is_empty() {
        return Vec::new();
    }
    let mut key_ids: Vec<u64> = key_ids.to_vec();
    key_ids.sort_unstable();
    let manager = table.index_manager_ref();
    let mut ids = Vec::new();
    for def in manager.iter_unique_indexes() {
        if def.paths.len() != key_ids.len() || def.paths.iter().any(|p| p.path.len() != 1) {
            continue;
        }
        let mut def_ids: Vec<u64> = def.paths.iter().map(|p| p.path[0]).collect();
        def_ids.sort_unstable();
        if def_ids == key_ids {
            ids.push(def.name_interned);
        }
    }
    ids
}

/// #2196 item B2: the target unique index id(s) for an implicit INSERT with
/// `on_conflict { action: select }` — derived BEFORE the attempt, purely
/// from the op's `conflict.target` field-id paths through the same exact
/// field-set match as [`set_target_index_ids`] (see its doc): every unique
/// definition whose single-segment top-level path set exactly equals the
/// target-field-id set contributes its id. Subset/superset/unrelated
/// indexes never qualify, so a commit-time violation carrying a FOREIGN
/// index id can never enter the retry budget.
pub(in crate::query::batch) fn insert_on_conflict_target_index_ids(
    table: &TableManager,
    _interner: &Interner,
    op: &InsertOp,
) -> Vec<u64> {
    let conflict: &InsertConflict = match &op.on_conflict {
        Some(conflict) => conflict,
        None => return Vec::new(),
    };
    if !matches!(conflict.action, ConflictAction::Select) {
        return Vec::new();
    }
    if conflict
        .target
        .iter()
        .any(|path| path.segments().len() != 1)
    {
        return Vec::new();
    }
    let key_ids: Vec<u64> = conflict
        .target
        .iter()
        .map(|path| path.segments()[0].get())
        .collect();
    target_index_ids_for_field_ids(table, &key_ids)
}

/// #2196 item B2: parse the violated unique index's interned id out of a
/// COMMIT-time `CommitError::UniqueViolation` key — the exact wire layout of
/// `IndexRecordKey::to_bytes()` (verified in
/// `crates/index/shamir-index/src/base_index/infra/index_record_key.rs`):
///
/// `[namespace byte (UNIQUE_V2 = 0x03)][u64 little-endian name_interned][identity]`
///
/// ONLY the 9-byte namespace + index-id prefix is parsed and compared; the
/// identity bytes (the key's value encoding) are never inspected, so this
/// cause carries NO key/value/owner proof — the trust comes entirely from
/// the caller's pre-error target-index-id derivation. The parsed id is valid
/// regardless of the identity being empty (even a zero-length identity).
///
/// Returns `None` for anything that is not a UNIQUE_V2 v2 record key with at
/// least the 9-byte prefix (empty bytes, short bytes, legacy v1 namespace
/// bytes, regular-index keys) — fail closed: no id, no retry.
pub(in crate::query::batch) fn unique_violation_key_index_id(key: &[u8]) -> Option<u64> {
    if key.len() < 9 || key[0] != shamir_index::model::identity::markers::UNIQUE_V2 {
        return None;
    }
    let id_bytes: [u8; 8] = key[1..9].try_into().ok()?;
    Some(u64::from_le_bytes(id_bytes))
}

/// #2196 item B2: the COMMIT-time retry cause for a probed implicit-batch
/// commit that failed with `CommitError::UniqueViolation` carrying
/// `unique_key` — classified ONLY by the violated index's interned id
/// (parsed from the key's namespace + index-id prefix, see
/// [`unique_violation_key_index_id`]) matching one of the op's PRE-ATTEMPT
/// target index ids (`target_index_ids`, derived from the registered
/// definitions before the attempt). A match maps to
/// [`UniqueRetryCause::TargetIndexMatch`] — the same bounded-budget index-id
/// cause the stage-time path uses. A foreign index id (or an unparseable / non-unique
/// key) returns `None`: exactly one attempt, the `unique_violation` error
/// surfaces unchanged.
pub(in crate::query::batch) fn commit_unique_retry_cause(
    unique_key: Option<&[u8]>,
    target_index_ids: &[u64],
) -> Option<UniqueRetryCause> {
    let key = unique_key?;
    match unique_violation_key_index_id(key) {
        Some(violating) if target_index_ids.contains(&violating) => {
            Some(UniqueRetryCause::TargetIndexMatch)
        }
        _ => None,
    }
}

/// #2196 item B: the STAGE-time retry cause for an implicit SET write that
/// failed with `DbError::DuplicateKey` — classified ONLY by the violating
/// unique index's interned id (parsed from the validator's exact message
/// format by [`unique_violation_index`]) matching one of the op's PRE-ATTEMPT
/// target index ids (`target_index_ids`, derived from the registered
/// definitions before the attempt). A match maps to
/// [`UniqueRetryCause::TargetIndexMatch`]; a foreign index id (or an
/// unparseable / non-validator message) returns `None` — fail closed, never
/// retried. No table/interner/index lookup, key-value comparison, or owner
/// comparison runs here: the classification is a pure function of the error
/// detail and the caller's pre-attempt id slice.
pub(in crate::query::batch) fn stage_unique_retry_cause(
    detail: &str,
    target_index_ids: &[u64],
) -> Option<UniqueRetryCause> {
    match unique_violation_index(detail) {
        Some(violating) if target_index_ids.contains(&violating) => {
            Some(UniqueRetryCause::TargetIndexMatch)
        }
        _ => None,
    }
}

/// Retry an implicit single-op SET only after the repository's contiguous
/// visible prefix covers the versions already allocated when the attempt
/// failed (see [`wait_for_retry_snapshot`] for why that bound — and only
/// that bound — guarantees the fresh snapshot sees the conflicting winner).
/// Current-state index lookups can observe a row before that prefix advances.
/// On budget exhaustion the LAST retryable error is returned unchanged — the
/// same client-facing translation the INSERT wrapper has always produced.
pub(in crate::query::batch) async fn retry_set_on_unique_violation<F, Fut, T>(
    mut attempt: F,
    repo: &crate::tx::RepoCore,
    alias: &str,
    cancel: Option<std::sync::Arc<shamir_tx::CancelHandle>>,
) -> Result<T, BatchError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, (BatchError, Option<UniqueRetryCause>)>>,
{
    let mut last_err: Option<BatchError> = None;
    for attempt_number in 0..UNIQUE_CONFLICT_RETRY_ATTEMPTS {
        match attempt().await {
            Ok(value) => return Ok(value),
            Err((error, Some(UniqueRetryCause::TargetIndexMatch)))
            | Err((error, Some(UniqueRetryCause::StaleSnapshotTarget))) => {
                last_err = Some(error);
                if attempt_number + 1 < UNIQUE_CONFLICT_RETRY_ATTEMPTS {
                    fire_set_retry_wait_hook().await;
                    wait_for_retry_snapshot(repo, alias, cancel.as_deref()).await?;
                }
            }
            Err((error, None)) => return Err(error),
        }
    }
    // Budget exhausted — surface the last retryable error unchanged (the
    // caller's error translation, e.g. `QueryError { code: None,
    // message: "implicit SET target row is outside the transaction snapshot"`
    // } for the typed stale-snapshot race, is the client-facing contract).
    #[expect(
        clippy::expect_used,
        reason = "guard: loop budget guarantees a prior error"
    )]
    Err(last_err.expect("loop runs at least once, so an exhausted budget always has an error"))
}

/// Timeout for the retry visibility wait. Generous enough for normal
/// commit-pipeline settling (a stalled/unsettled commit is anomalous and
/// surfaced to the client instead of stalling the request forever).
const RETRY_VISIBILITY_WAIT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// Wait until every version ALLOCATED as of now is materialized or aborted.
///
/// The target is [`shamir_tx::RepoTxGate::version_allocation_high_water_mark`], read
/// AFTER the failed attempt returned. That counter is incremented BEFORE any
/// commit-phase work (`assign_next_version`, `core.rs`), so the conflicting
/// winner — whether it caused a stage-time `ImplicitSetSnapshotRace` or a
/// commit-time `UniqueViolation` — must already have a version ≤ this bound.
/// A narrower bound such as `last_committed()` is NOT safe: the winner may
/// still be mid-publish (data/index written, `settle_visible` not yet run)
/// when the loser detects it, so only the allocation mark covers it.
/// `await_visible` waits for the CONTIGUOUS completion watermark to pass the
/// bound, so any preexisting gap between the old snapshot floor and the
/// winner is also filled, and later allocations beyond the bound are simply
/// excluded — the wait is bounded by already-started commits, never by
/// unbounded future writers. The next `open_snapshot` registers at the
/// completion watermark (`register_snapshot`, `snapshot.rs`), which by then
/// is ≥ the winner's version, so the retry's snapshot sees the winner's row.
/// BOUNDED: [`shamir_tx::RepoTxGate::await_visible`] polls indefinitely (50 ms slices,
/// `progress.rs`) and only returns on visibility/reopen, so the wait is
/// capped at [`RETRY_VISIBILITY_WAIT_BUDGET`]. On timeout (or `ReopenRequired`)
/// NO further attempt is opened — the caller's `?` returns the typed
/// `QueryError` to the client unchanged. Cancellation-aware: the wait races
/// the request's cancel handle and returns `BatchError::Cancelled` first.
/// `await_visible` is documented cancel-safe, so dropping its future on
/// timeout/cancel only releases the waiter registration.
async fn wait_for_retry_snapshot(
    repo: &crate::tx::RepoCore,
    alias: &str,
    cancel: Option<&shamir_tx::CancelHandle>,
) -> Result<(), BatchError> {
    let gate = repo
        .tx_gate()
        .await
        .map_err(|error| BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("retry visibility gate: {error}"),
            code: error.code().map(str::to_owned),
        })?;
    let visibility_target = gate.version_allocation_high_water_mark();
    let visibility_wait = gate.await_visible(visibility_target);
    tokio::pin!(visibility_wait);
    let timeout = tokio::time::sleep(RETRY_VISIBILITY_WAIT_BUDGET);
    tokio::pin!(timeout);
    let outcome = if let Some(cancel) = cancel {
        tokio::select! {
            biased;
            _ = cancel.wait_cancelled() => return Err(BatchError::Cancelled),
            () = &mut timeout => {
                return Err(BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "unique retry visibility wait exceeded {RETRY_VISIBILITY_WAIT_BUDGET:?} \
                         for version {visibility_target}; no further attempt opened",
                    ),
                    code: Some("unique_retry_visibility_wait_timeout".to_string()),
                });
            }
            outcome = &mut visibility_wait => outcome,
        }
    } else {
        tokio::select! {
            () = &mut timeout => {
                return Err(BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "unique retry visibility wait exceeded {RETRY_VISIBILITY_WAIT_BUDGET:?} \
                         for version {visibility_target}; no further attempt opened",
                    ),
                    code: Some("unique_retry_visibility_wait_timeout".to_string()),
                });
            }
            outcome = &mut visibility_wait => outcome,
        }
    };
    match outcome {
        shamir_tx::repo_tx_gate::VisibleOutcome::Visible => Ok(()),
        shamir_tx::repo_tx_gate::VisibleOutcome::ReopenRequired => Err(BatchError::QueryError {
            alias: alias.to_string(),
            message: "repository requires reopen before unique retry".to_string(),
            code: Some("repo_requires_reopen".to_string()),
        }),
    }
}

/// #2196: run ONE implicit single-op write attempt up to
/// [`UNIQUE_CONFLICT_RETRY_ATTEMPTS`] times, retrying ONLY when the attempt
/// reports one of the two typed causes:
///
/// - `UniqueRetryCause::TargetIndexMatch` — a stage-time `DuplicateKey` or a
///   commit-time `UniqueViolation` whose violated index id is one of the
///   op's PRE-ATTEMPT target index ids (the classification lives in the
///   stage/commit classifiers and the arm's closure; no same-key/value
///   proof, by design), or
/// - `UniqueRetryCause::StaleSnapshotTarget` — the table's typed
///   stale-snapshot signal (first normal lookup found a row, the snapshot
///   read missed it).
///
/// Everything else surfaces unchanged IMMEDIATELY (a `None` cause returns
/// the error untouched, no second lookup, no extra attempt):
///
/// - a unique violation on a DIFFERENT unique index (a foreign index id),
/// - every non-unique commit error (phase conflicts, WAL, admission, ...),
/// - every STAGE-time error without a typed cause (validation, resolver,
///   FK — the attempt body reports those with cause `None`).
///
/// SCOPE — deliberately narrow, documented on the arms that call it:
///
/// 1. SINGLE-OP ONLY. Each implicit arm below is by construction a single
///    write op inside its own implicit batch tx ("everything is a
///    transaction", F4b), so a full re-run re-executes exactly one known
///    write op. A multi-op implicit batch is NOT re-run by this helper (the
///    begin/execute/commit split arms own their op lists; re-running a
///    multi-op batch here would double-apply siblings), and the runner
///    never routes one through it.
/// 2. EXPLICIT (interactive) TRANSACTIONS ARE NEVER RETRIED. The arms below
///    wrap only their `self.tx == None` implicit branches; the
///    `Some(tx)` branches — the client-owned interactive commit — keep the
///    untouched behavior: their commit reports `unique_violation` as today
///    and the CLIENT decides what to do. Re-running inside someone else's
///    tx would re-stage writes into a transaction the caller believes it
///    controls — forbidden by design.
/// 3. Each attempt is a FRESH closure call: a brand-new implicit tx
///    (`begin_implicit_batch_tx`), fresh staged writes, fresh receipt —
///    nothing from a failed attempt leaks (the aborted tx and its snapshot
///    guard drop = RAII abort, exactly as `run_implicit_batch_tx`'s error
///    path guarantees). The `wait` visibility preference and the request's
///    cancellation handle are re-read inside every attempt.
pub(in crate::query::batch) async fn retry_on_unique_violation<F, Fut, T>(
    mut attempt: F,
) -> Result<T, BatchError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, (BatchError, Option<UniqueRetryCause>)>>,
{
    let mut last_err: Option<BatchError> = None;
    for _ in 0..UNIQUE_CONFLICT_RETRY_ATTEMPTS {
        match attempt().await {
            Ok(v) => return Ok(v),
            // Retry ONLY on the two typed causes. `TargetIndexMatch` trusts
            // the caller's pre-attempt target-index-id derivation; the typed
            // `StaleSnapshotTarget` signal comes from the table itself.
            Err((e, Some(UniqueRetryCause::TargetIndexMatch)))
            | Err((e, Some(UniqueRetryCause::StaleSnapshotTarget))) => {
                last_err = Some(e);
            }
            // `None` (and any other cause) — ordinary, UNCLASSIFIED failure:
            // surface unchanged immediately.
            Err((e, _cause)) => return Err(e),
        }
    }
    // Budget exhausted — surface the last retryable violation unchanged.
    #[expect(
        clippy::expect_used,
        reason = "guard: loop budget guarantees a prior error"
    )]
    Err(last_err.expect("loop runs at least once, so an exhausted budget always has an error"))
}
