use std::sync::Arc;
use std::time::Duration;

use shamir_collections::TMap;
use shamir_db::engine::db_instance::logical_export::MaintenanceGate;
use shamir_db::engine::repo::RepoInstance;
use shamir_db::engine::tx::apply_replicated::apply_replicated_batch;
use shamir_db::engine::tx::{ApplyOutcome, ApplyPolicy, ReplicatedEvent};
use shamir_db::query::admin::ReplStream;
use shamir_db::query::read::{QueryResult, ReadQuery};
use shamir_db::repl_binding::SubscriptionBinding;
use shamir_db::types::value::QueryValue;
use shamir_db::{DbResult, SeedRefusal, ShamirDb};
use shamir_query_types::read::OpSlot;
use shamir_types::codecs::basic::from_query_value;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::replication::follower_loop::STALL_VISIBILITY_THRESHOLD;
use crate::replication::source::ReplSource;
use crate::replication::ReplError;

#[cfg(test)]
pub(crate) struct MarkGate {
    pub(crate) entered: tokio::sync::Notify,
    pub(crate) release: tokio::sync::Notify,
    pub(crate) loops_token: tokio_util::sync::CancellationToken,
    pub(crate) completed: tokio::sync::Notify,
}

#[cfg(test)]
static MARK_GATE: std::sync::Mutex<Option<std::sync::Arc<MarkGate>>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) struct MarkGateGuard {
    pub(crate) gate: std::sync::Arc<MarkGate>,
}

#[cfg(test)]
impl Drop for MarkGateGuard {
    fn drop(&mut self) {
        *MARK_GATE.lock().expect("mark gate mutex poisoned") = None;
    }
}

#[cfg(test)]
pub(crate) fn mark_gate_arm() -> MarkGateGuard {
    let gate = std::sync::Arc::new(MarkGate {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        loops_token: tokio_util::sync::CancellationToken::new(),
        completed: tokio::sync::Notify::new(),
    });
    *MARK_GATE.lock().expect("mark gate mutex poisoned") = Some(std::sync::Arc::clone(&gate));
    MarkGateGuard { gate }
}

#[cfg(test)]
pub(crate) async fn mark_gate_wait(loops: tokio_util::sync::CancellationToken) {
    let gate = MARK_GATE
        .lock()
        .expect("mark gate mutex poisoned")
        .as_ref()
        .cloned();
    if let Some(gate) = gate {
        let observed = gate.loops_token.clone();
        tokio::spawn(async move {
            loops.cancelled().await;
            observed.cancel();
        });
        gate.entered.notify_one();
        gate.release.notified().await;
    }
}

#[cfg(test)]
pub(crate) fn mark_gate_complete() {
    if let Some(gate) = MARK_GATE.lock().expect("mark gate mutex poisoned").take() {
        gate.completed.notify_one();
    }
}

/// Round 12 F1: a stall/clear DECISION recorded while the apply-gate READ
/// guard is held. Persistence (which takes the replication control lock
/// inside `set_subscription_status_message`) happens only after the guard
/// is dropped — see the loop's post-`drop(_apply_guard)` block.
pub(crate) enum PendingStall {
    /// Bookmark advanced: overwrite a reported stall with a progress note.
    Clear(u64),
    /// Another swallowed failure: report a stall at the current streak.
    Note(String),
}

/// Applies a pulled batch and names the leader version of its outcome. A
/// rejected batch is replayed event by event to find the rejected one; the
/// events before it are applied, as those before a replaced table are.
pub(crate) async fn apply_batch(
    repo: &RepoInstance,
    events: &[ReplicatedEvent],
    bookmark: u64,
    policy: ApplyPolicy,
) -> (
    u64,
    Result<ApplyOutcome, shamir_db::storage::error::DbError>,
) {
    let first = events.first().map_or(0, |event| event.event.commit_version);
    let whole = apply_replicated_batch(repo.core(), events, bookmark, policy).await;
    if events.len() < 2 || !matches!(whole, Ok(ApplyOutcome::Rejected { .. })) {
        return (first, whole);
    }
    for event in events {
        let one = std::slice::from_ref(event);
        let one = apply_replicated_batch(repo.core(), one, bookmark, policy).await;
        if !matches!(
            one,
            Ok(ApplyOutcome::Applied { .. } | ApplyOutcome::Skipped)
        ) {
            return (event.event.commit_version, one);
        }
    }
    (first, whole)
}

/// Says in the subscription's status that one target's loop ended on an error
/// that marks nothing: the row stays active and the target is started again.
pub(crate) async fn note_stopped_target(
    home: &ShamirDb,
    name: &str,
    target: &str,
    error: &ReplError,
    generation: u64,
) {
    if matches!(
        error,
        ReplError::Seed(_) | ReplError::IdentityMismatch { .. }
    ) {
        return;
    }
    let message = format!(
        "{}{error}; it is started again",
        stopped_note_prefix(target)
    );
    let _notes = STATUS_NOTES.lock().await;
    if let Err(mark_error) = home
        .set_subscription_status_message(name, &message, generation)
        .await
    {
        warn!(subscription = %name, error = %mark_error, "failed to report a stopped target");
    }
}

/// Makes "read the note, then replace it" atomic among the writers of
/// `status_message` here. Taken before the replication control lock.
static STATUS_NOTES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const STOPPED_NOTE: &str = "follower of ";

/// Starts the note of a leader key that does not match.
pub(crate) const KEY_NOTE: &str = "leader key mismatch: ";

fn stopped_note_prefix(target: &str) -> String {
    format!("{STOPPED_NOTE}{target} stopped: ")
}

/// The `status_message` of subscription `name`, empty when it has none.
async fn current_note(home: &ShamirDb, name: &str) -> DbResult<String> {
    let table = home.system_store().subscriptions_table().await?;
    let records = read_all(&table, "subscriptions").await?;
    Ok(records
        .iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(name))
        .and_then(|r| r.get("status_message"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned())
}

/// Round-6 item 2 currency check: read the CURRENT `system/subscriptions`
/// row for `name` (server-side read, same path as
/// `supervisor.rs::read_subscription_row`) and report whether it exists with
/// `binding_generation == expected`. Any read error counts as NOT current
/// (fail-safe: the retry aborts rather than mark a possibly-replaced
/// binding).
async fn binding_generation_is_current(local: &ShamirDb, name: &str, expected: u64) -> bool {
    let Ok(table) = local.system_store().subscriptions_table().await else {
        return false;
    };
    let Ok(records) = read_all(&table, "subscriptions").await else {
        return false;
    };
    records
        .into_iter()
        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(name))
        .and_then(|r| r.get("binding_generation").and_then(QueryValue::as_u64))
        .is_some_and(|generation| generation == expected)
}

/// Bounded, cancellation-aware retry for terminal catalogue marking (round 5,
/// B3; round 6 item 2). Up to 5 attempts; backoff 100 ms doubling, capped at
/// 1600 ms. Each wait is a `tokio::select!` against `tok`'s cancellation, and
/// the retry aborts early when `tok` is cancelled, the CURRENT subscription
/// row no longer carries `expected_generation` (a replaced or dropped binding
/// — the mark itself would be a logged no-op inside `ShamirDb`), or the mark
/// succeeded.
///
/// Round-6 item 2 — WHY the guard is generation CURRENCY, not `lease.valid`:
/// the terminal mark itself quiesces/invalidates the subscription's lease
/// first (`admin_replication.rs::mark_subscription_terminal_generation` →
/// `quiesce_subscription_lease_locked`), so after the FIRST persistence
/// failure a `lease.valid` guard sees an already-invalid lease and every
/// later retry exits immediately — the mark never lands. The row's
/// `binding_generation`, by contrast, is untouched by the mark's own quiesce
/// and flips only when the binding is genuinely replaced/dropped.
///
/// Every failed attempt logs `warn!` with the attempt number and error;
/// exhaustion logs "terminal marking retries exhausted".
///
/// LOCK CONSTRAINT: the retry runs AFTER the follower loop returned (its
/// apply-gate read guard is dropped), so taking the replication control lock
/// inside `mark_*` cannot overlap an in-flight apply of THIS loop. NEVER call
/// this while any apply-gate read guard is held.
pub(crate) async fn mark_with_retry<F, Fut>(
    local: &ShamirDb,
    name: &str,
    op: &str,
    tok: &CancellationToken,
    expected_generation: u64,
    mut mark: F,
) where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = DbResult<()>>,
{
    const MAX_ATTEMPTS: u32 = 5;
    let mut delay_ms = 100u64;
    for attempt in 1..=MAX_ATTEMPTS {
        if tok.is_cancelled()
            || !binding_generation_is_current(local, name, expected_generation).await
        {
            return;
        }
        match mark().await {
            Ok(()) => return,
            Err(error) => {
                if attempt == MAX_ATTEMPTS {
                    tracing::warn!(
                        subscription = %name,
                        op = %op,
                        error = %error,
                        "terminal marking retries exhausted"
                    );
                    return;
                }
                tracing::warn!(
                    subscription = %name,
                    op = %op,
                    attempt,
                    error = %error,
                    "terminal marking failed; retrying"
                );
                tokio::select! {
                    _ = tok.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                }
                delay_ms = (delay_ms * 2).min(1600);
            }
        }
    }
}

/// [`persist_terminal`] with the round-5 B3 bounded retry (see
/// [`mark_with_retry`] for the retry shape, the generation-currency guard and
/// the lock constraint).
pub(crate) async fn persist_terminal_with_retry(
    home: &ShamirDb,
    name: &str,
    error: &ReplError,
    generation: u64,
    tok: &CancellationToken,
) {
    let (state, message) = match error {
        ReplError::Seed(reason) => (reason.code(), error.to_string()),
        ReplError::IdentityMismatch { code, .. } => (code.code(), error.to_string()),
        _ => return,
    };
    mark_with_retry(home, name, "persist_terminal", tok, generation, || {
        let home = home.clone();
        let name = name.to_string();
        let state = state.to_string();
        let message = message.clone();
        async move {
            home.mark_subscription_terminal_generation(&name, &state, &message, Some(generation))
                .await
        }
    })
    .await;
}

/// Preserve the typed seed refusal code instead of leaving an identity/schema
/// failure as a log line only. The S5c-X PR7 universal identity fence
/// (`ReplError::IdentityMismatch`) is persisted the same way, so the recorded
/// and observed identities remain available in per-repository ReplicationStatus.
/// Other terminal errors keep their prior handling. The mark is
/// generation-aware (`mark_subscription_terminal_generation(..., Some(generation))`):
/// a terminal callback from a task started under an older binding generation
/// is a logged no-op once the row was replaced under a new generation.
// Test-only (loop_tests.rs, `#![cfg(unix)]`): unused on non-Unix test builds.
#[cfg(all(test, unix))]
pub(crate) async fn persist_terminal(
    home: &ShamirDb,
    name: &str,
    error: &ReplError,
    generation: u64,
) {
    let (state, message) = match error {
        ReplError::Seed(reason) => (reason.code(), error.to_string()),
        ReplError::IdentityMismatch { code, .. } => (code.code(), error.to_string()),
        _ => return,
    };
    if let Err(mark_error) = home
        .mark_subscription_terminal_generation(name, state, &message, Some(generation))
        .await
    {
        tracing::warn!(error = %mark_error, "failed to persist terminal replication reason");
    }
}

pub(crate) async fn validate_target(
    home: &ShamirDb,
    streams: &[shamir_query_types::admin::ReplStream],
    db: &str,
    repo: &str,
) -> Result<(), ReplError> {
    if let Some(receipt) = super::fence::load_receipt(home, db, repo).await? {
        if streams.len() != 1
            || streams[0].direction != shamir_query_types::admin::ReplDirection::Pull
            || streams[0].mode != shamir_query_types::admin::ReplMode::ReadOnly
            || streams[0].scope.db != receipt.source_db
            || streams[0].scope.repo.as_deref() != Some(receipt.source_repo.as_str())
            || streams[0].scope.table.is_some()
        {
            return Err(SeedRefusal::WrongScope.into());
        }
    }
    Ok(())
}

// Wait before the DB method takes replication_control, and cancel only the
// wait, not an in-progress write. Reconcile may cancel and join this loop
// while holding a counted writer that a pending freeze is draining.
async fn persist_live_status(
    local: (&ShamirDb, Option<&MaintenanceGate>, &CancellationToken),
    name: &str,
    message: &str,
    generation: u64,
    replaces: impl Fn(&str) -> bool,
) -> Option<DbResult<()>> {
    let (db, gate, cancel) = local;
    let _writer = if let Some(gate) = gate {
        Some(tokio::select! {
            biased;
            _ = cancel.cancelled() => return None,
            writer = gate.wait_for_mutation() => writer,
        })
    } else {
        None
    };
    let _notes = STATUS_NOTES.lock().await;
    Some(match current_note(db, name).await {
        Ok(old) if replaces(&old) => {
            db.set_subscription_status_message(name, message, generation)
                .await
        }
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    })
}

/// PR6b-3 stall visibility: once [`STALL_VISIBILITY_THRESHOLD`] consecutive
/// swallowed failures accumulate without durable-bookmark progress, persist
/// a `status_message` on the subscription row so operators (and tests) can
/// OBSERVE the stalled loop via the existing status/list admin surface.
///
/// Mechanism (round 12 F2): [`ShamirDb::set_subscription_status_message`] —
/// a status-ONLY writer. It rewrites the row's `status_message` and nothing
/// else: no `state` change, no quarantine, no `last_terminal_reason`, and —
/// critically — NO lease quiesce. The earlier mechanism
/// (`mark_subscription_terminal(name, "active", …)`) self-invalidated the
/// loop's own lease (the terminal writer quiesces first), so a retryable
/// status report killed the loop at the next top-of-iteration check.
/// With the status-only writer the row stays `active`, the lease stays
/// valid and the loop keeps retrying: the stall stays visible, not terminal.
///
/// The write is generation-fenced with `generation` (the loop lease's
/// binding generation): a stale loop's stall report on a replaced binding's
/// row is a logged no-op inside `ShamirDb`. `subscription = None`
/// (unsupervised loop) does nothing, as before.
///
/// Fires once per stall streak (`stall_reported` guard); cleared by
/// [`clear_stall`] on the next durable progress.
///
/// LOCK CONSTRAINT (round 12 F1): this writer takes the replication control
/// lock internally, so it must NEVER be awaited while the loop holds its
/// apply-gate READ guard (control lock → apply_gate.write() is the
/// documented order; taking the control lock under the read guard inverts
/// it and self-deadlocks on the quiesce barrier). Guard-held loop arms
/// defer the call until after the guard is dropped.
pub(crate) async fn note_swallowed_failure(
    local: (&ShamirDb, Option<&MaintenanceGate>, &CancellationToken),
    node_id: &str,
    subscription: Option<&str>,
    generation: u64,
    failures: usize,
    last_error: &str,
    stall_reported: &mut bool,
) {
    if failures < STALL_VISIBILITY_THRESHOLD || *stall_reported {
        return;
    }
    let message = format!(
        "follower stalled: {failures} consecutive failures without progress; \
         last error: {last_error}"
    );
    let Some(name) = subscription else {
        warn!(
            node_id = %node_id,
            failures,
            "follower_loop: stalled without progress (no subscription row to mark)"
        );
        return;
    };
    // R7-5: the latch is set ONLY after a SUCCESSFUL persistence — on Err it
    // stays clear so the NEXT failure retries the write (a failed write must
    // never silence the stall permanently).
    let Some(result) = persist_live_status(local, name, &message, generation, |_| true).await
    else {
        return;
    };
    match result {
        Ok(()) => {
            *stall_reported = true;
            warn!(
                node_id = %node_id,
                subscription = %name,
                failures,
                "follower_loop: stall persisted to subscription status_message"
            );
        }
        Err(e) => warn!(
            node_id = %node_id,
            subscription = %name,
            error = %e,
            "follower_loop: failed to persist stall status_message (will retry on next failure)"
        ),
    }
}

/// Writes a note about a running loop to its subscription's `status_message`,
/// with the writer and the lock constraint of [`note_swallowed_failure`].
/// `false` when it has to be tried again.
pub(crate) async fn report_note(
    local: (&ShamirDb, Option<&MaintenanceGate>, &CancellationToken),
    node_id: &str,
    subscription: Option<&str>,
    generation: u64,
    note: &str,
) -> bool {
    warn!(node_id = %node_id, "follower_loop: {note}");
    let Some(name) = subscription else {
        return true;
    };
    match persist_live_status(local, name, note, generation, |_| true).await {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            warn!(
                node_id = %node_id,
                subscription = %name,
                error = %e,
                "follower_loop: failed to persist status_message (will retry)"
            );
            false
        }
        None => false,
    }
}

/// PR6b-3: the bookmark advanced after a reported stall — overwrite the
/// stall `status_message` with a progress note so a RECOVERED loop is as
/// visible as a stalled one was. Uses the same generation-fenced,
/// non-quiescing status-only writer as [`note_swallowed_failure`] (round 12
/// F1/F2); the same lock constraint applies: never call while an apply-gate
/// read guard is held.
pub(crate) async fn clear_stall(
    local: (&ShamirDb, Option<&MaintenanceGate>, &CancellationToken),
    node_id: &str,
    subscription: Option<&str>,
    bookmark: u64,
    generation: u64,
    stall_reported: &mut bool,
    standing_note: Option<&str>,
) {
    *stall_reported = false;
    let Some(name) = subscription else {
        return;
    };
    let message = progress_note(bookmark, standing_note);
    // A stopped target's note is cleared by that target only.
    let keeps_stopped = |old: &str| !old.starts_with(STOPPED_NOTE);
    let Some(result) = persist_live_status(local, name, &message, generation, keeps_stopped).await
    else {
        return;
    };
    if let Err(e) = result {
        warn!(
            node_id = %node_id,
            subscription = %name,
            error = %e,
            "follower_loop: failed to persist progress status_message"
        );
    } else {
        info!(
            node_id = %node_id,
            subscription = %name,
            bookmark,
            "follower_loop: stall cleared (bookmark advanced)"
        );
    }
}

fn progress_note(bookmark: u64, standing_note: Option<&str>) -> String {
    let mut message = format!("replication progress restored; durable bookmark at {bookmark}");
    // The note being replaced hid what the status has to keep saying.
    if let Some(note) = standing_note {
        message.push_str("; ");
        message.push_str(note);
    }
    message
}

/// On a run's first successful pull: replaces the note saying that this target
/// had stopped, or that the leader's key did not match,
/// and no other. `false` when it has to be tried again.
pub(crate) async fn clear_stopped_note(
    local: (&ShamirDb, Option<&MaintenanceGate>, &CancellationToken),
    subscription: Option<&str>,
    target: (&str, &str),
    bookmark: u64,
    generation: u64,
    standing_note: Option<&str>,
) -> bool {
    let Some(name) = subscription else {
        return true;
    };
    let prefix = stopped_note_prefix(&format!("{}/{}", target.0, target.1));
    let message = progress_note(bookmark, standing_note);
    let own = |old: &str| old.starts_with(&prefix) || old.starts_with(KEY_NOTE);
    match persist_live_status(local, name, &message, generation, own).await {
        Some(Ok(())) => true,
        Some(Err(error)) => {
            warn!(subscription = %name, error = %error, "failed to clear a stopped note (will retry)");
            false
        }
        None => false,
    }
}

/// A subscription resolved from `system/subscriptions` (386-a schema).
///
/// Passed to the [`ReplSourceFactory`] so it can build the transport
/// (`WireReplSource` in prod, `InProcessReplSource` in tests) with the
/// subscription's `upstream` endpoint and credentials.
#[derive(Debug, Clone)]
pub struct Subscription {
    /// Subscription name (registry key).
    pub name: String,
    /// Upstream leader endpoint string (e.g. `tcp://leader:9000`). For R1 the
    /// factory owns credential resolution (see the module TODO on creds).
    pub upstream: String,
    /// Publication name advertised by the upstream.
    pub publication: String,
    /// Bound replication-profile name (resolved to `pull` streams).
    pub profile: String,
    /// `active` → loop should run; `paused` (or anything else) → stopped.
    pub state: String,
    /// S5c-X PR8b-2: the row's durable binding generation. The DURABLE
    /// authority for loop identity on reconcile — a loop started under an
    /// older generation must never survive to mark or clear a replacement
    /// binding.
    pub binding_generation: u64,
    /// S5c-X PR8b-2: the row's durable destination set — the ENFORCED write
    /// boundary for follower targets and the coverage authority for
    /// quarantine. The replication profile is NOT the authority.
    pub binding_destinations: Vec<(String, String)>,
}

impl Subscription {
    /// `true` when the row's `state` field is exactly `active`.
    pub(crate) fn is_active(&self) -> bool {
        self.state == "active"
    }
}

/// Factory that builds a [`ReplSource`] for a subscription.
///
/// This is the seam that makes the supervisor unit-testable: production wires
/// a `WireReplSource` (a TLS+SCRAM `shamir_client::Client` connected to
/// `sub.upstream` under a `replicator` account), tests wire an
/// `InProcessReplSource` over a leader `Arc<ShamirDb>`. The supervisor never
/// looks at credentials — the factory owns them.
///
/// TODO(386-c): upstream credentials. Today the factory carries whatever creds
/// it needs (prod: a config/env `replicator` account keyed by `upstream`).
/// A dedicated per-subscription credential store on the catalogue row is
/// future work — `Subscription.upstream` is the only endpoint hint available.
pub type ReplSourceFactory =
    Arc<dyn Fn(&Subscription) -> Arc<dyn ReplSource> + Send + Sync + 'static>;

impl crate::replication::supervisor::SubscriptionSupervisor {
    /// Read the CURRENT catalogue row for one subscription by name,
    /// mirroring [`Self::read_subscriptions`]' public read path.
    pub(crate) async fn read_subscription_row(
        &self,
        name: &str,
    ) -> Result<Option<QueryValue>, String> {
        let table = self
            .local
            .system_store()
            .subscriptions_table()
            .await
            .map_err(|e| e.to_string())?;
        let records = read_all(&table, "subscriptions")
            .await
            .map_err(|e| e.to_string())?;
        Ok(records
            .into_iter()
            .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(name)))
    }

    /// Resolve a profile name → its `streams` by reading
    /// `system/replication_profiles` (386-a schema: `{name, streams}`).
    pub(crate) async fn resolve_profile_streams(
        &self,
        profile: &str,
    ) -> Result<Vec<ReplStream>, String> {
        let table = self
            .local
            .system_store()
            .replication_profiles_table()
            .await
            .map_err(|e| e.to_string())?;
        let records = read_all(&table, "replication_profiles")
            .await
            .map_err(|e| e.to_string())?;
        let row = records
            .into_iter()
            .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(profile))
            .ok_or_else(|| format!("replication profile '{profile}' not found"))?;
        let streams_val = row
            .get("streams")
            .cloned()
            .ok_or_else(|| format!("profile '{profile}' has no streams field"))?;
        // `streams` was persisted via `to_qv(&Vec<ReplStream>)` (a msgpack
        // round-trip); reverse it the same way.
        decode_streams(&streams_val)
    }

    /// Read `system/subscriptions` into typed [`Subscription`]s.
    pub(crate) async fn read_subscriptions(&self) -> Result<Vec<Subscription>, String> {
        let table = self
            .local
            .system_store()
            .subscriptions_table()
            .await
            .map_err(|e| e.to_string())?;
        let records = read_all(&table, "subscriptions")
            .await
            .map_err(|e| e.to_string())?;
        records
            .into_iter()
            .map(|r| {
                // S5c-X PR8b-2: the binding is strictly validated; a row
                // that fails is a typed catalogue error naming the
                // subscription. Reconcile logs a warning and leaves running
                // loops alone — fail-safe, never fail-open.
                let binding = SubscriptionBinding::from_row(&r).map_err(|e| e.to_string())?;
                let (binding_generation, binding_destinations) =
                    (binding.generation(), binding.destinations().to_vec());
                Ok(Subscription {
                    name: r
                        .get("name")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| "subscription row is missing its 'name' string".to_string())?
                        .to_string(),
                    upstream: r
                        .get("upstream")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    publication: r
                        .get("publication")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    profile: r
                        .get("profile")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    state: r
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    binding_generation,
                    binding_destinations,
                })
            })
            .collect()
    }
}

/// The typed streams of a stored replication profile row.
pub(crate) fn decode_streams(v: &QueryValue) -> Result<Vec<ReplStream>, String> {
    from_query_value(v).map_err(|e| format!("decode streams: {e}"))
}

/// Read every record of a system-store table as owned `QueryValue`s.
///
/// Mirrors `admin_replication.rs::read_all` — the system catalogue read path.
/// `pub(crate)` (round-6 item 2): `seed/terminal.rs`'s generation-currency
/// check reuses this reader instead of duplicating it.
pub(crate) async fn read_all(
    table: &shamir_db::engine::table::TableManager,
    table_name: &str,
) -> shamir_db::DbResult<Vec<QueryValue>> {
    let refs: TMap<OpSlot, QueryResult> = TMap::default();
    // S5c-X F1 (Round 6): the FilterContext is built engine-side; no
    // `&Interner` crosses the boundary.
    let ctx = table.info_store_read_view().filter_context(&refs).await?;
    let query = ReadQuery::new(table_name);
    let result = table.read(&query, &ctx).await?;
    Ok(result
        .records
        .into_iter()
        .map(|r| r.as_value().into_owned())
        .collect())
}
