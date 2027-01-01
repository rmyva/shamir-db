use shamir_types::core::bounded_text::log_text;
use shamir_types::core::own_frame::on_heap;
use std::sync::Arc;
use std::time::Duration;

use serde::ser::{SerializeMap, SerializeStruct, SerializeStructVariant, Serializer};
use serde::Serialize;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_db::access::{Action, Actor, ResourcePath};
use shamir_db::ShamirDb;
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, BatchTreeVisitor, ExecPolicy,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{OpSlot, QueryResult};
use shamir_query_types::subscription_wire::{
    SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
};
use shamir_query_types::wire::codec::serialize_indexed_struct;
use shamir_query_types::wire::preflight::{encode_reply, ReplyEncodeError};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

use crate::subscriptions::{bridge, SubscriptionRegistry};

#[cfg(test)]
use crate::subscriptions::core::test_hooks as activation_test_hooks;

/// Upper bound on how long a `Subscribe` ack waits for the bridge task to attach its changefeed
/// receivers. Normal attach takes milliseconds; the bound only protects the request from a
/// stuck bridge (the subscription then stays active and the ack goes out as before).
const ACTIVATION_WAIT: Duration = Duration::from_secs(5);

struct RequestActivationGateReleaseGuard {
    gate: Arc<bridge::RequestActivationGate>,
    armed: bool,
}

impl RequestActivationGateReleaseGuard {
    fn new(gate: Arc<bridge::RequestActivationGate>) -> Self {
        Self { gate, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RequestActivationGateReleaseGuard {
    fn drop(&mut self) {
        if self.armed {
            self.gate.release(false);
        }
    }
}

/// Per-request activation parameters, grouped to keep
/// [`activate_subscriptions`] under the argument-count gate.
pub(crate) struct ActivationRequest<'a> {
    pub conn: &'a ConnectionServices,
    pub db: &'a Arc<ShamirDb>,
    pub db_name: &'a str,
    pub batch: &'a BatchRequest,
    pub actor: Actor,
    /// The server's execution policy; the delivery runs under it.
    pub policy: ExecPolicy,
    /// Session-liveness probe: when set, each spawned bridge dies with its
    /// session (checked before every push).
    pub liveness: Option<crate::subscriptions::bridge::BridgeLiveness>,
}

/// Outcome of [`activate_subscriptions`] for one request: the request's
/// typed grant leaves, the reservation lifecycle and the held activation
/// gate. The caller MUST resolve the activation through [`Self::abort`]
/// (cancel / failed encode / oversize ack — removes every reservation
/// and emits no Event/Closed) or [`Self::release_ok`] (successful,
/// measured ack — releases the gate before the socket write so early
/// pushes stay legal). Dropping the value un-released closes the gate
/// without success and removes nothing.
pub(crate) struct SubscriptionActivation {
    failed: bool,
    grants: Vec<(OpSlot, SubscriptionResultValue)>,
    registry: Option<Arc<SubscriptionRegistry>>,
    reserved: Vec<u64>,
    gate: Arc<bridge::RequestActivationGate>,
    gate_guard: Option<RequestActivationGateReleaseGuard>,
}

impl SubscriptionActivation {
    /// Whole-request activation failure (the ack is replaced by the
    /// fixed table-unavailable refusal; activate already removed every
    /// reservation and closed the gate without success).
    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    /// The request's typed grant leaves, in request alias order.
    pub(crate) fn grants(&self) -> &[(OpSlot, SubscriptionResultValue)] {
        &self.grants
    }

    /// Cancel / failed encode / oversize ack: remove ALL of this
    /// request's reservations (each removed bridge aborts without
    /// emitting Event/Closed to this request's stream) and close the
    /// gate without success. Never replays or undoes already executed
    /// batch writes.
    pub(crate) fn abort(&mut self) {
        if let Some(registry) = &self.registry {
            for sub_id in self.reserved.drain(..) {
                registry.remove(sub_id);
            }
        }
        self.reserved.clear();
        if let Some(guard) = self.gate_guard.as_mut() {
            guard.disarm();
        }
        self.gate_guard = None;
        self.gate.release(false);
    }

    /// Successful measured ack accepted for emission: release the gate
    /// BEFORE the socket write so early pushes stay legal, keeping the
    /// provisional ids as real registered subscriptions.
    pub(crate) fn release_ok(&mut self) {
        if let Some(guard) = self.gate_guard.as_mut() {
            guard.disarm();
        }
        self.gate_guard = None;
        self.gate.release(true);
    }
}

tokio::task_local! {
    /// Request-local byte handoff for the no-stash path: the projected
    /// reply bytes measured and accepted by `execute_with_rid`. The
    /// security crate's `stash_serialized_response` is a silent no-op
    /// outside its task-local scope and its fallback re-encodes the
    /// UNPROJECTED response value, so when a typed grant projection
    /// exists, the measured projected bytes are handed off HERE and
    /// `RequestHandler::handle` emits exactly these bytes — never a
    /// fresh re-encode of the unprojected batch.
    static PROJECTED_REPLY: std::cell::RefCell<Option<Vec<u8>>>;
}

/// Store the measured projected reply bytes for this request (one-shot
/// slot; a later successful take consumes them).
pub(crate) fn stash_projected_reply(bytes: Vec<u8>) {
    let _ = PROJECTED_REPLY.try_with(|cell| {
        *cell.borrow_mut() = Some(bytes);
    });
}

/// Take the projected reply bytes produced for this request. `None` when the
/// request carried no typed grant projection.
pub(crate) fn take_projected_reply() -> Option<Vec<u8>> {
    PROJECTED_REPLY
        .try_with(|cell| cell.borrow_mut().take())
        .ok()
        .flatten()
}

/// Run `fut` with a fresh, empty request-local projected-reply slot. The
/// slot is NOT shared across requests; the dispatch entry scopes it around
/// the whole decode-to-reply path so [`stash_projected_reply`] (written by
/// `execute_with_rid`) and [`take_projected_reply`] (read by the reply
/// assembly) see the same cell. Outside a scope both are silent no-ops.
pub(crate) async fn with_projected_reply_slot<F, Fut>(make: F) -> Fut::Output
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future,
{
    // The (large) handler future is built INSIDE the scope, not passed by value.
    PROJECTED_REPLY
        .scope(
            std::cell::RefCell::new(None),
            async move { on_heap(make).await },
        )
        .await
}

/// Activates/deactivates subscriptions after a successful batch execute.
/// Called from `execute_with_rid` alongside persist_table_lifecycle.
///
/// # Registration rules (report 451 lane 4)
///
/// Only an EXECUTED, RETURNED live subscribe is registered: a skipped
/// sibling (`when=false`, cascade-skip — `QueryResult::skipped`) and a
/// filtered sibling (`return_result=false` / `return_only` — value
/// cleared) spawn no bridge and reserve no slot. Nested `Batch`/`ForEach`
/// subscribes are refused at pre-validation and never reach this handler
/// (only top-level aliases are visited); `TxBatch` never reaches this
/// handler. An actual executed
/// unsubscribe is preserved even when its result is suppressed — but a
/// skipped unsubscribe removes nothing. Named/embedded grant results and
/// the all-source authorization/denial precedence are unchanged.
///
/// # Activation barrier
///
/// The `sub_id` is not acknowledged to the client until each spawned
/// bridge has attached its changefeed receivers and sampled the
/// activation cut (bounded by [`ACTIVATION_WAIT`]). Without it the ack
/// raced the attach: a write the client issued right after the ack could
/// commit BEFORE the cut and never be delivered, because a live-only
/// subscription starts at the cut.
///
/// On success the activation gate is returned HELD inside the
/// [`SubscriptionActivation`] value: the caller releases it only after
/// the real ack serialization, per-alias cap, envelope feasibility and
/// stash acceptance — before the socket write is allowed — or aborts
/// with all reservations removed.
pub(crate) async fn activate_subscriptions(
    request: ActivationRequest<'_>,
    response: &mut BatchResponse,
) -> SubscriptionActivation {
    let no_op = || SubscriptionActivation {
        failed: false,
        grants: Vec::new(),
        registry: None,
        reserved: Vec::new(),
        gate: Arc::new(bridge::RequestActivationGate::new()),
        gate_guard: None,
    };
    let ActivationRequest {
        conn,
        db,
        db_name,
        batch,
        actor,
        policy,
        liveness,
    } = request;
    // A delivery is bounded like a request: the client's limits, never above
    // the operator's.
    let mut delivery = policy;
    delivery.caps = batch.limits.clamped_to(&delivery.caps);
    let Some(push) = conn.push.as_ref() else {
        return no_op(); // No push channel — can't activate subscriptions.
    };

    // Downcast extensions to an OWNED, independently-cloneable
    // `Arc<SubscriptionRegistry>`: `extensions` is already an
    // `Arc<dyn Any + Send + Sync>`, so `Arc::downcast` yields an
    // `Arc<SubscriptionRegistry>` without any type changes. The owned Arc lets
    // us (a) drive the registry here and (b) hand a clone to each spawned
    // bridge task so it can release its own slot on self-exit (finding 2b /
    // former #513). On downcast failure the original Arc is returned in `Err`
    // and discarded.
    let Some(registry) = conn
        .extensions
        .clone()
        .and_then(|ext| ext.downcast::<SubscriptionRegistry>().ok())
    else {
        tracing::debug!("no subscription registry on connection");
        return no_op();
    };

    let request_activation_gate = Arc::new(bridge::RequestActivationGate::new());
    let mut activation_gate_guard =
        RequestActivationGateReleaseGuard::new(Arc::clone(&request_activation_gate));
    let mut all_sources = Vec::new();
    for visit in BatchTreeVisitor::new(&batch.queries) {
        if let BatchOp::Subscribe(op) = &visit.entry.op {
            all_sources.extend(op.subscribe.iter().cloned());
        }
    }
    let mut ready_waiters = Vec::new();
    let mut own_reservations: Vec<u64> = Vec::new();
    // Subscription ids minted by THIS batch (see the Unsubscribe arm).
    let mut grants: Vec<(OpSlot, SubscriptionResultValue)> = Vec::new();
    for (slot, entry) in &batch.queries {
        // Executed = the engine produced a non-skipped result for the
        // slot (a `when=false` / cascade-skipped op did NOT run).
        let executed = response.results.get(slot).is_some_and(|qr| !qr.skipped);
        // Returned = the result survived the request's return filters.
        let returned = response.results.get(slot).and_then(|qr| qr.value.as_ref());
        match &entry.op {
            BatchOp::Subscribe(op) => {
                // Register only an EXECUTED, returned live subscribe:
                // the pre-activation rewrite replaced the engine-refused
                // Subscribe op with a placeholder and filled the executed
                // slot with a typed pre-activation grant, so a skipped or
                // suppressed slot reaching this arm registers nothing.
                if !executed {
                    continue;
                }
                if returned.is_none() {
                    continue;
                }
                // Per-connection subscription cap (finding 2b-i). Reserve a
                // slot BEFORE spawning the bridge; if the connection is
                // already at its cap, reject this Subscribe (surface the
                // rejection in the slot's typed grant) instead of spawning
                // an unbounded bridge task + broadcast receiver.
                if let Err(cap) = registry.try_reserve() {
                    grants.push((
                        *slot,
                        SubscriptionResultValue::Subscribe(SubscribeGrant::refused(
                            op.subscribe.len() as u64,
                            WireFault::code(WireFaultCode::UnsupportedOperation),
                        )),
                    ));
                    tracing::warn!(cap, "subscription rejected: per-connection limit reached");
                    continue;
                }
                let sub_id = registry.next_id();
                // Reserve a real (handle-less) map entry BEFORE spawning —
                // closes a race `@fl` review found where a fast-exiting
                // bridge task's self-cleanup guard could run before this
                // handler got around to inserting the entry, leaving a
                // permanently-dangling slot once the entry was inserted
                // afterward. See `SubscriptionRegistry::reserve_pending`.
                let Some(ready_rx) = registry.reserve_pending_ready(sub_id) else {
                    continue;
                };
                ready_waiters.push((sub_id, ready_rx));
                own_reservations.push(sub_id);
                let handle = tokio::spawn(bridge::bridge_task_gated(
                    bridge::BridgeTask {
                        sub_id,
                        db: Arc::clone(db),
                        db_name: db_name.to_string(),
                        sources: op.subscribe.clone(),
                        deliver: op.deliver.clone(),
                        actor: actor.clone(),
                        push: Arc::clone(push),
                        from_version: op.from_version,
                        initial: op.initial,
                        policy: delivery.clone(),
                        registry: Arc::clone(&registry),
                        liveness: liveness.clone(),
                        declared: batch.scopes.clone(),
                        incarnations: op.incarnations,
                    },
                    Arc::clone(&request_activation_gate),
                ));
                registry.attach_handle(sub_id, handle);
                let lineage_identity = op
                    .subscribe
                    .first()
                    .filter(|first| {
                        op.subscribe
                            .iter()
                            .all(|source| source.table.repo == first.table.repo)
                    })
                    .and_then(|first| {
                        db.get_db(db_name)
                            .and_then(|repo_db| repo_db.get_repo(&first.table.repo))
                    });
                let grant = SubscribeGrant::granted(op.subscribe.len() as u64, sub_id);
                let grant = if matches!(&actor, shamir_db::access::Actor::User(_)) {
                    if let Some(repo) = lineage_identity {
                        match repo.repo_identity().await {
                            Ok(identity) => {
                                grant.with_identity(identity.lineage_id, identity.history_epoch)
                            }
                            Err(error) => {
                                tracing::warn!(
                                    error = %error,
                                    "subscription identity unavailable; grant remains legacy-compatible"
                                );
                                grant
                            }
                        }
                    } else {
                        grant
                    }
                } else {
                    grant
                };
                grants.push((*slot, SubscriptionResultValue::Subscribe(grant)));
                tracing::debug!(
                    sub_id,
                    from_version = ?op.from_version,
                    initial = op.initial,
                    "subscription bridge spawned; ack waits for the activation barrier",
                );
            }
            BatchOp::Unsubscribe(op) => {
                // Preserve the ACTUAL executed unsubscribe even when its
                // result was suppressed; a skipped unsubscribe removes
                // nothing.
                if !executed {
                    continue;
                }
                // A client can only reference ids acknowledged on this
                // connection BEFORE this batch: the reservations minted below
                // are invisible until the ack, so an unsubscribe of one of
                // THIS batch's own ids is a stale/unknown-id echo — it must
                // not kill the batch's own not-yet-attached bridge (which
                // would fail the whole request from the barrier). The grant
                // still echoes the original id ("unknown/already removed"
                // does not change the ack); the reservation is resolved by
                // the accepted ack or this request's abort cleanup.
                if own_reservations.contains(&op.unsubscribe) {
                    grants.push((
                        *slot,
                        SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(op.unsubscribe)),
                    ));
                    tracing::debug!(
                        sub_id = op.unsubscribe,
                        "unsubscribe of this batch's own unacked reservation: echo only"
                    );
                    continue;
                }
                let removed = registry.remove(op.unsubscribe);
                grants.push((
                    *slot,
                    SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(op.unsubscribe)),
                ));
                if removed {
                    tracing::debug!(sub_id = op.unsubscribe, "subscription deactivated");
                }
            }
            _ => {}
        }
    }
    let activation_ids: Vec<u64> = ready_waiters.iter().map(|(sub_id, _)| *sub_id).collect();
    let mut activation_failed = false;
    for (sub_id, ready_rx) in ready_waiters {
        // `sub_id` remains monotonic, but a failed activation must not leave
        // a registry slot or a client-visible grant.
        let failed = match tokio::time::timeout(ACTIVATION_WAIT, ready_rx).await {
            Ok(Ok(())) => false,
            Ok(Err(_)) => {
                tracing::warn!(sub_id, "bridge exited before attaching; activation failed");
                true
            }
            Err(_) => {
                tracing::warn!(sub_id, "activation barrier timed out; activation failed");
                true
            }
        };
        if failed {
            activation_failed = true;
            break;
        }
    }
    #[cfg(test)]
    activation_test_hooks::pause_request_activation(
        activation_test_hooks::current_activation_hook(),
    )
    .await;

    for source in all_sources {
        let member = db
            .get_db(db_name)
            .is_some_and(|repo_db| repo_db.has_table(&source.table.repo, &source.table.table));
        let path = ResourcePath::Table {
            db: db_name.to_string(),
            store: source.table.repo.clone(),
            table: source.table.table.clone(),
        };
        if !member
            || db
                .authorize_access(&actor, &path, Action::Read)
                .await
                .is_err()
        {
            tracing::warn!(
                repo = %log_text(&source.table.repo),
                table = %log_text(&source.table.table),
                "subscription activation failed: source is no longer readable",
            );
            activation_failed = true;
        }
    }
    if activation_failed {
        // Remove every reservation/grant from this batch, including bridges
        // which were ready before a different (possibly cap-skipped) source
        // failed; the whole ack becomes the fixed refusal, so no typed
        // grant leaf survives either.
        for reserved_id in &activation_ids {
            registry.remove(*reserved_id);
        }
        grants.clear();
        activation_gate_guard.disarm();
    }
    let activation = SubscriptionActivation {
        failed: activation_failed,
        grants,
        registry: Some(Arc::clone(&registry)),
        reserved: if activation_failed {
            Vec::new()
        } else {
            activation_ids
        },
        gate: Arc::clone(&request_activation_gate),
        gate_guard: Some(activation_gate_guard),
    };
    if activation_failed {
        request_activation_gate.release(false);
    }
    activation
}

/// Whether one alias's executed result is safe to re-serialize with the
/// typed grant substituted at its `value` slot: a grant-leaf result
/// (marker map only, no rows/receipt/stats/versions/corrupt rows, not
/// skipped). A result that does not match keeps the legacy
/// named-embedded bytes for that alias — never silently reinterpreted.
fn grant_slot_compatible(result: &QueryResult) -> bool {
    result.receipt.is_none()
        && result.records.is_empty()
        && result.stats.is_none()
        && result.pagination.is_none()
        && result.explain.is_none()
        && !result.skipped
        && result.versions.is_none()
        && result.corrupt_records.is_empty()
        && result.op_id.is_none()
        && result.ddl_status.is_none()
        && matches!(&result.value, Some(QueryResultValue::Grant(_)))
}

/// Serialize the alias results map, substituting the typed grant union at
/// each designated grant leaf and delegating every other entry (and every
/// other `QueryResult` field) to the existing codecs byte-identically.
struct GrantProjectedResults<'a> {
    results: &'a shamir_collections::TMap<OpSlot, QueryResult>,
    grants: &'a [(OpSlot, SubscriptionResultValue)],
}

impl Serialize for GrantProjectedResults<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.results.len()))?;
        for (slot, result) in self.results {
            let grant = self
                .grants
                .iter()
                .find(|(grant_slot, _)| grant_slot == slot)
                .filter(|_| grant_slot_compatible(result))
                .map(|(_, grant)| grant);
            match grant {
                Some(grant) => map.serialize_entry(slot, &GrantSlotResult { result, grant })?,
                None => map.serialize_entry(slot, result)?,
            }
        }
        map.end()
    }
}

/// One alias's `QueryResult` with the typed grant union at the `value`
/// slot. The manual `Serialize` impl mirrors the derived field order and
/// skip rules of `QueryResult` exactly (receipt None, records empty,
/// stats/pagination/explain/versions/op_id/ddl_status None, corrupt
/// records empty, skipped false — guaranteed by `grant_slot_compatible`),
/// so the field ids under both codecs stay aligned with the derive. The
/// declared map length counts ONLY the members actually written (`records`
/// and `value`); in the numeric codec the map header is the number of
/// written entries, so a constant length over a skipped member would be a
/// malformed map.
struct GrantSlotResult<'a> {
    result: &'a QueryResult,
    grant: &'a SubscriptionResultValue,
}

impl Serialize for GrantSlotResult<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields: [(&'static str, bool); 11] = [
            ("receipt", false),
            ("records", true),
            ("stats", false),
            ("pagination", false),
            ("value", true),
            ("explain", false),
            ("skipped", false),
            ("versions", false),
            ("corrupt_records", false),
            ("op_id", false),
            ("ddl_status", false),
        ];
        serialize_indexed_struct(
            serializer,
            "QueryResult",
            &fields,
            |state, index| match index {
                1 => state.serialize_field("records", &self.result.records),
                4 => state.serialize_field("value", self.grant),
                _ => Err(<S::Error as serde::ser::Error>::custom(
                    "grant slot wrote an unexpected QueryResult field",
                )),
            },
        )
    }
}

/// Group the per-request activation parameters into their value type
/// (keeps callers under the argument-count gate).
pub(crate) fn activation_request<'a>(
    conn: &'a ConnectionServices,
    db: &'a Arc<ShamirDb>,
    db_name: &'a str,
    batch: &'a BatchRequest,
    actor: Actor,
    policy: ExecPolicy,
    liveness: Option<crate::subscriptions::bridge::BridgeLiveness>,
) -> ActivationRequest<'a> {
    ActivationRequest {
        conn,
        db,
        db_name,
        batch,
        actor,
        policy,
        liveness,
    }
}

/// Encode the final reply as numeric, substituting typed grant unions at the designated value slots.
pub(crate) fn encode_activation_reply(
    final_response: &DbResponse,
    activation: Option<&SubscriptionActivation>,
) -> (Result<Vec<u8>, ReplyEncodeError>, bool) {
    let projected = activation.is_some_and(|activation| !activation.grants().is_empty());
    let encoded = match final_response {
        DbResponse::Batch { response } if projected => {
            let activation = activation.expect("projected implies an activation");
            project_reply_bytes(response, activation.grants())
        }
        _ => encode_reply(final_response),
    };
    (encoded, projected)
}

/// Resolve the held activation against the REAL ack serialization
/// (report 451 lane 4): on cancel, failed encode or oversize ALL of this
/// request's reservations are removed and no Event/Closed is emitted;
/// otherwise the gate is released only after the per-alias cap, envelope
/// feasibility and stash acceptance — before the socket write is allowed,
/// so early pushes stay legal. `budget_guard` is shrunk to the measured
/// size and stashed for the writer exactly like the pre-lane-4 flow.
/// Returns `Some(replacement)` when the measured reply exceeds `size_cap`
/// (the fixed `result_too_large` refusal) or when the projected encode
/// fails (the fixed `internal_error` refusal — never a silent fallback to
/// the unprojected response, which would show grants for removed ids).
pub(crate) fn finalize_reply(
    final_response: &DbResponse,
    activation: Option<&mut SubscriptionActivation>,
    control_op: bool,
    size_cap: usize,
    budget_guard: Option<crate::byte_budget::ByteBudgetGuard>,
) -> Option<DbResponse> {
    let (encoded, projected) = encode_activation_reply(final_response, activation.as_deref());
    match encoded {
        Ok(bytes) => {
            if !control_op && bytes.len() > size_cap {
                // Release before returning; never stash the rejected payload, and remove
                // every reservation this request made — the stream must not stay claimable.
                if let Some(held) = activation {
                    held.abort();
                }
                drop(budget_guard);
                return Some(crate::db_handler::db_error_response(
                    "result_too_large".to_string(),
                    format!(
                        "encoded response is {} bytes; maximum is {size_cap}",
                        bytes.len()
                    ),
                ));
            }
            let mut guard = budget_guard;
            // Checked reconciliation (#2617): an underestimate may only be
            // charged while the cap and the session's reply-budget share
            // have room — never unconditionally past them.
            let mut budget_refused = false;
            if let Some(guard) = guard.as_mut() {
                let over = bytes.len().saturating_sub(guard.bytes_reserved());
                if guard.grow_checked(over) {
                    guard.shrink_to(bytes.len());
                } else {
                    budget_refused = true;
                }
            }
            if budget_refused {
                // The encoded reply cannot fit the budget: abort the
                // activation (no Event/Closed, no claimable stream), never
                // stash the refused bytes, and answer the budget refusal.
                if let Some(held) = activation {
                    held.abort();
                }
                drop(guard);
                return Some(crate::engine::db_handler::activity::server_busy_response());
            }
            if let Some(guard) = guard {
                crate::byte_budget::stash_guard(guard);
            }
            if projected {
                // Explicit request-local byte handoff: the measured projected bytes
                // are emitted exactly as measured; never re-encoded from the
                // unprojected batch value.
                crate::byte_budget::stash_serialized_response(bytes.clone());
                stash_projected_reply(bytes);
            } else {
                crate::byte_budget::stash_serialized_response(bytes);
            }
            if let Some(held) = activation {
                held.release_ok();
            }
            None
        }
        Err(error) => {
            // A failed projected encode must NEVER look like success: the
            // caller must not fall back to a fresh re-encode of the
            // UNPROJECTED response, because that reply carries real
            // `sub` ids whose reservations `abort()` is about to remove —
            // the client would see grants for ids that no longer exist.
            // Remove every reservation (each removed bridge aborts without
            // emitting Event/Closed), emit no bytes, and replace the reply
            // with the existing internal-error response.
            if let Some(held) = activation {
                held.abort();
            }
            drop(budget_guard);
            Some(failed_projection_reply(&error))
        }
    }
}

/// The fixed error reply replacing a batch whose projected (typed-grant)
/// encode failed: the existing `internal_error` code (the same code the
/// execute path uses for unrecoverable internal failures), with the
/// encoder's own diagnostics in the message.
pub(crate) fn failed_projection_reply(error: &ReplyEncodeError) -> DbResponse {
    tracing::error!(source = %log_text(&error.source), "projected reply encode failed");
    // "internal_error" is the existing code the execute path uses for
    // unrecoverable internal failures (`repo_admin/execute.rs`); there is
    // no constant for it in `wire::error_code` (only `CANCELLED`), so the
    // established literal is reused — no new wire code is introduced.
    crate::db_handler::db_error_response(
        "internal_error".to_string(),
        format!(
            "failed to encode the subscription-projected reply: {}",
            error.source
        ),
    )
}

/// The reply bytes for one batch with the typed grant unions substituted
/// at the designated value slots. The body mirrors `BatchResponse`'s
/// derived field order and skip rules; the whole reply is wrapped in the
/// full numeric `DbResponse::Batch` envelope (variant id 3, one-field
/// payload map, field id 0 holding the batch — the `DB_RESPONSE_BATCH_*`
/// oracle literals), never a bare `BatchResponse`.
pub(crate) fn project_reply_bytes(
    response: &BatchResponse,
    grants: &[(OpSlot, SubscriptionResultValue)],
) -> Result<Vec<u8>, ReplyEncodeError> {
    encode_reply(&ProjectedBatchReply {
        body: GrantProjectedBatch { response, grants },
    })
}

/// The `DbResponse::Batch` envelope around a projected batch body: the
/// same externally-tagged shape the `DbResponse` derive emits for
/// `Batch { response }`. Variant id 3 and the field id 0 follow the
/// declaration order pinned by the shared oracle literals; serialization
/// goes through `serialize_struct_variant`, so the numeric codec
/// reproduces the derive's bytes for the same payload.
struct ProjectedBatchReply<'a> {
    body: GrantProjectedBatch<'a>,
}

impl Serialize for ProjectedBatchReply<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct_variant("DbResponse", 3, "Batch", 1)?;
        state.serialize_field("response", &self.body)?;
        state.end()
    }
}

struct GrantProjectedBatch<'a> {
    response: &'a BatchResponse,
    grants: &'a [(OpSlot, SubscriptionResultValue)],
}

impl Serialize for GrantProjectedBatch<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // The declared map length counts ONLY the members actually
        // written: in the numeric codec the header IS the number of
        // written entries (`skip_field` advances the member id without
        // emitting a pair), so a constant length over a skipped optional
        // member would be a malformed map — exactly what the derived
        // serializer computes for the same value.
        // Member 6 `interner_delta` is a tombstone on `BatchResponse`:
        // never emitted, so the projected body writes exactly the six
        // live members (ids 0..=5), matching the shared encoder.
        let fields: [(&'static str, bool); 6] = [
            ("id", true),
            ("results", true),
            ("execution_plan", true),
            ("edge_provenance", !self.response.edge_provenance.is_empty()),
            ("execution_time_us", true),
            ("transaction", self.response.transaction.is_some()),
        ];
        let response = self.response;
        serialize_indexed_struct(
            serializer,
            "BatchResponse",
            &fields,
            |state, index| match index {
                0 => state.serialize_field("id", &response.id),
                1 => state.serialize_field(
                    "results",
                    &GrantProjectedResults {
                        results: &response.results,
                        grants: self.grants,
                    },
                ),
                2 => state.serialize_field("execution_plan", &response.execution_plan),
                3 => state.serialize_field("edge_provenance", &response.edge_provenance),
                4 => state.serialize_field("execution_time_us", &response.execution_time_us),
                5 => state.serialize_field(
                    "transaction",
                    response.transaction.as_ref().ok_or_else(|| {
                        <S::Error as serde::ser::Error>::custom(
                            "indexed body omitted an included field",
                        )
                    })?,
                ),
                _ => Err(<S::Error as serde::ser::Error>::custom(
                    "indexed body wrote an unexpected field",
                )),
            },
        )
    }
}
