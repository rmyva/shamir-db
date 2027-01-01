use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwapOption;
use shamir_collections::TFxMap;
use shamir_connect::common::push_envelope::PushKind;
use shamir_connect::server::conn_services::PushSink;
use shamir_connect::server::session::{Session, SessionStore};
use shamir_db::access::{Action, Actor, ResourcePath};
use shamir_db::engine::table::InternerReadView;
use shamir_db::shamir_db::ChangelogDeliveryGate;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
#[cfg(test)]
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::{QueryRecord, ScopeTable};
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscribe::event_mask::EventMask;
use shamir_query_types::subscribe::source::SubscriptionSource;
use shamir_types::core::bounded_text::log_text;
use tracing::Instrument;

use crate::subscriptions::core::dictionary_watch::{Admission, DictionaryWatch};
#[cfg(test)]
use crate::subscriptions::core::test_hooks as activation_gate_test_hooks;
use crate::subscriptions::db_journal_source::DbJournalSource;
use crate::subscriptions::decode_cache::cache_evict_up_to;
use crate::subscriptions::deliver_cache::deliver_cache_evict_up_to;
use crate::subscriptions::filter_eval::CompiledFilterSlot;
use crate::subscriptions::flow::change_payload::{
    change_payload, decoded_record, ChangeAt, ChangeDelivery,
};
use crate::subscriptions::journal_drain::JournalDrain;
use crate::subscriptions::journal_source::wait_for_closed;
use crate::subscriptions::payload::{
    dval_row_to_query_value, make_snapshot_data, make_snapshot_keys_data,
};
use crate::subscriptions::push::{
    data_with_room, encode_outer_frame, event_fits, push_end, push_journal_gap,
    push_required_gated, slow_consumer_frame, too_large_frame, try_push_event_gated,
};
use crate::subscriptions::registry::SubscriptionRegistry;
use crate::subscriptions::rights::SourceRights;
use crate::subscriptions::target_match::{
    any_target_interested_indexed, build_target_index, matches_any_indexed,
};
#[cfg(test)]
use crate::subscriptions::tests::bridge::bridge_snapshot_cut_tests;

/// RAII drop-guard that removes a subscription's registry slot on EVERY
/// bridge-task exit path — natural stream completion, an early error return,
/// the CRIT-5 "all sources denied" abort, or external task cancellation via
/// `JoinHandle::abort()` (tokio unwinds through in-scope locals at the next
/// await point, firing this `Drop`).
///
/// Without this the `active` counter and `subs` map entry would leak whenever
/// `bridge_task` finishes on its own (finding 2b / former #513): `remove()` /
/// `close_all()` were the ONLY decrement sites, so a bridge that exited
/// without an explicit client `Unsubscribe` permanently consumed a slot.
///
/// Idempotency: in the explicit-`Unsubscribe` path `registry.remove(id)` is
/// already called by the handler *before* the abort lands, so this guard's
/// later `remove` is a no-op — `scc::HashMap::remove` on an already-gone key
/// returns `None`, and [`SubscriptionRegistry::remove`] only decrements
/// `active` when the map entry was actually present, so the counter is never
/// double-decremented.
struct SubscriptionSlotGuard {
    registry: Arc<SubscriptionRegistry>,
    sub_id: u64,
}

impl Drop for SubscriptionSlotGuard {
    fn drop(&mut self) {
        self.registry.remove(self.sub_id);
    }
}

/// Bridge task: subscribes to the changefeed broadcast for the relevant
/// repos, filters events by table name and event mask, and pushes
/// `PushEnvelope` frames through the connection's `PushSink`.
pub(crate) struct RequestActivationGate {
    state: tokio::sync::watch::Sender<Option<bool>>,
    #[cfg(test)]
    activation_hook: Option<Arc<activation_gate_test_hooks::ActivationHook>>,
}

impl RequestActivationGate {
    pub(crate) fn new() -> Self {
        let (state, _) = tokio::sync::watch::channel(None);
        Self {
            state,
            #[cfg(test)]
            activation_hook: activation_gate_test_hooks::current_activation_hook(),
        }
    }

    pub(crate) fn release(&self, succeeded: bool) {
        self.state.send_replace(Some(succeeded));
    }

    async fn wait(&self) -> bool {
        let mut state = self.state.subscribe();
        loop {
            if let Some(succeeded) = *state.borrow_and_update() {
                return succeeded;
            }
            #[cfg(test)]
            if let Some(hook) = &self.activation_hook {
                hook.request_gate_waiters
                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                hook.waiting_on_request_gate.notify_one();
            }
            if state.changed().await.is_err() {
                return false;
            }
        }
    }
}

/// Session-liveness probe the bridge checks before every push: once the
/// session generation that subscribed is removed or replaced (a reconnect)
/// the subscription ends. Probing does not count as session activity.
#[derive(Clone)]
pub(crate) struct BridgeLiveness {
    session_store: Arc<SessionStore>,
    /// `None` when it was already gone when the subscription was created.
    session: Option<Arc<Session>>,
}

/// Poll interval of the session-liveness probe that ends a bridge.
const LIVENESS_POLL_INTERVAL: Duration = Duration::from_millis(100);

impl BridgeLiveness {
    pub(crate) fn new(session_store: Arc<SessionStore>, subscriber: &Session) -> Self {
        let session = session_store
            .peek(&subscriber.session_id)
            .filter(|stored| std::ptr::eq(Arc::as_ptr(stored), subscriber));
        Self {
            session_store,
            session,
        }
    }

    pub(crate) fn is_live(&self) -> bool {
        self.session.as_ref().is_some_and(|mine| {
            self.session_store
                .peek(&mine.session_id)
                .is_some_and(|stored| Arc::ptr_eq(&stored, mine))
        })
    }
}

/// Resolves once the bridge's session is no longer live; an absent probe
/// never resolves.
async fn wait_for_session_end(liveness: &Option<BridgeLiveness>) {
    let Some(liveness) = liveness else {
        std::future::pending::<()>().await;
        return;
    };
    while liveness.is_live() {
        tokio::time::sleep(LIVENESS_POLL_INTERVAL).await;
    }
}

pub(crate) struct BridgeTask {
    pub(crate) sub_id: u64,
    pub(crate) db: Arc<ShamirDb>,
    pub(crate) db_name: String,
    pub(crate) sources: Vec<SubscriptionSource>,
    pub(crate) deliver: DeliverMode,
    pub(crate) actor: Actor,
    pub(crate) push: Arc<dyn PushSink>,
    pub(crate) from_version: Option<u64>,
    pub(crate) initial: bool,
    /// What each delivery runs under; `caps` are its limits.
    pub(crate) policy: ExecPolicy,
    pub(crate) registry: Arc<SubscriptionRegistry>,
    pub(crate) liveness: Option<BridgeLiveness>,
    /// The scope table of the `Subscribe` request.
    pub(crate) declared: Vec<ScopeTable>,
    /// `SubscribeOp::incarnations`.
    pub(crate) incarnations: bool,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn bridge_task(
    sub_id: u64,
    db: Arc<ShamirDb>,
    db_name: String,
    sources: Vec<SubscriptionSource>,
    deliver: DeliverMode,
    actor: Actor,
    push: Arc<dyn PushSink>,
    from_version: Option<u64>,
    initial: bool,
    query_limits: BatchLimits,
    registry: Arc<SubscriptionRegistry>,
) {
    bridge_task_inner(
        BridgeTask {
            sub_id,
            db,
            db_name,
            sources,
            deliver,
            actor,
            push,
            from_version,
            initial,
            policy: ExecPolicy {
                caps: query_limits,
                ..ExecPolicy::EMBEDDED
            },
            registry,
            liveness: None,
            declared: Vec::new(),
            incarnations: false,
        },
        None,
    )
    .await;
}

pub(crate) async fn bridge_task_gated(
    task: BridgeTask,
    activation_gate: Arc<RequestActivationGate>,
) {
    bridge_task_inner(task, Some(activation_gate)).await;
}

async fn bridge_task_inner(task: BridgeTask, activation_gate: Option<Arc<RequestActivationGate>>) {
    let BridgeTask {
        sub_id,
        db,
        db_name,
        sources,
        deliver,
        actor,
        push,
        from_version,
        initial,
        policy,
        registry,
        liveness,
        declared,
        incarnations,
    } = task;
    // Release this subscription's registry slot on EVERY exit path. Bound
    // before any `.await` so cancellation-unwind fires its `Drop` too.
    let slot_guard = SubscriptionSlotGuard { registry, sub_id };

    let started = std::time::Instant::now();
    let activated = AtomicBool::new(false);
    let seq = AtomicU64::new(0);
    let slow = AtomicBool::new(false);
    let too_large = AtomicBool::new(false);
    let mut watch = DictionaryWatch::default();

    let run = async {
        // Authorization is rechecked at activation in case ACLs changed
        // after Authorized preflight. Any unavailable source fails the whole
        // activation; never filter it out and continue with a partial stream.
        let rights = SourceRights::new(&db, &db_name, &actor, &sources).await;
        for source in &sources {
            let member = db
                .get_db(&db_name)
                .is_some_and(|repo_db| repo_db.has_table(&source.table.repo, &source.table.table));
            let path = ResourcePath::Table {
                db: db_name.clone(),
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
                    sub_id,
                    repo = %log_text(&source.table.repo),
                    table = %log_text(&source.table.table),
                    "subscription activation failed: source is no longer readable",
                );
                #[cfg(test)]
                activation_gate_test_hooks::pause_failing_alias(
                    activation_gate
                        .as_ref()
                        .and_then(|gate| gate.activation_hook.clone()),
                )
                .await;
                return;
            }
        }
        let targets: Vec<(String, String, EventMask, Option<Filter>)> = sources
            .iter()
            .map(|s| {
                (
                    s.table.repo.clone(),
                    s.table.table.clone(),
                    s.events.clone(),
                    s.filter.clone(),
                )
            })
            .collect();

        // Gather unique repos.
        let repos: Vec<String> = {
            let mut r: Vec<String> = targets.iter().map(|(repo, _, _, _)| repo.clone()).collect();
            r.sort();
            r.dedup();
            r
        };

        watch = DictionaryWatch::open(&db, &db_name, &sources, &deliver, &declared).await;

        // Subscribe to each repo's changefeed FIRST -- before journal backfill --
        // so we don't miss events between journal read and live subscription.
        let mut receivers = Vec::with_capacity(repos.len());
        let mut delivery_gates: Vec<ChangelogDeliveryGate> = Vec::with_capacity(repos.len());
        let mut states = Vec::with_capacity(repos.len());
        for repo in &repos {
            match db.subscribe_changelog(&db_name, repo).await {
                Ok(Some(rx)) => {
                    delivery_gates.push(rx.delivery_gate());
                    receivers.push(rx);
                    // Attach before sampling W; never use a post-snapshot maximum.
                    let Some(w) = db.changelog_visible_floor(&db_name, repo).await else {
                        tracing::warn!(sub_id, repo, "activation cut unavailable");
                        return;
                    };
                    watch.attached(&db, &db_name, repo, w);
                    // Journal versions start at 1: resume 0 includes all history,
                    // just like resume 1; saturating subtraction preserves both.
                    let cursor = from_version.map_or(w, |fv| fv.saturating_sub(1));
                    states.push(JournalDrain::new(cursor));
                    tracing::info!(
                        sub_id,
                        repo = %repo,
                        activation_floor = w,
                        cursor,
                        from_version = ?from_version,
                        attach_us = started.elapsed().as_micros() as u64,
                        "changefeed attached; commits above the cursor are delivered live",
                    );
                }
                // S5c-X PR8b: a quarantined (`resync_required`) repo is
                // refused (`DbError::ResyncRequired`) — the bridge must NOT
                // attach a live event stream (nor run the initial snapshot)
                // against a repo whose reads are quarantined.
                Ok(None) => {
                    tracing::warn!(sub_id, repo = %repo, "changefeed not available");
                    return;
                }
                Err(error) => {
                    tracing::warn!(sub_id, repo = %repo, error = %log_text(&error), "changefeed refused");
                    return;
                }
            }
        }

        // The changefeed receivers are attached and the activation cut is sampled: from here
        // every commit is delivered live. Release the activation barrier the `Subscribe`
        // handler is waiting on, so the client's ack never precedes the attach.
        tracing::info!(
            sub_id,
            ready_us = started.elapsed().as_micros() as u64,
            "bridge live; releasing the activation barrier",
        );
        slot_guard.registry.signal_ready(sub_id);
        #[cfg(test)]
        activation_gate_test_hooks::pause_activation_gate(
            activation_gate
                .as_ref()
                .and_then(|gate| gate.activation_hook.clone()),
        )
        .await;
        if let Some(activation_gate) = &activation_gate {
            if !activation_gate.wait().await {
                return;
            }
        }
        activated.store(true, Ordering::Release);
        let watch = &watch;
        if watch.is_replaced() {
            return;
        }

        let terminal_gates = delivery_gates.clone();
        let bridge_work = async {
            // repo name -> index (built once; repos are fixed at subscribe time).
            let repo_idx: TFxMap<String, usize> = repos
                .iter()
                .enumerate()
                .map(|(i, r)| (r.clone(), i))
                .collect();
            // O(1) target index: (repo_idx, table) -> target indices.
            // Built once at subscribe time; replaces the two O(T) linear scans.
            let target_index = build_target_index(&targets, &repo_idx);

            // Per-target compiled-filter cache slots (parallel to `targets`).
            // `Some(slot)` for targets with a filter (lazily populated on first
            // event, recompiled when the interner grows); `None` for targets
            // without a filter. This avoids re-running `compile_filter` (which
            // includes `Regex::new`, `TSet` construction, `String` clones) on
            // every event × every subscriber.
            let filter_slots: Vec<Option<CompiledFilterSlot>> = targets
                .iter()
                .map(|(_, _, _, filter)| filter.as_ref().map(|_| ArcSwapOption::empty()))
                .collect();
            // The activation W remains the live-only floor; initial snapshots
            // replace it with their pinned transaction cut before live delivery.
            let source = DbJournalSource {
                db: &db,
                name: &db_name,
                watch,
            };
            // The shared caches are keyed by the repository instance.
            let repo_instances: Vec<Option<u64>> =
                repos.iter().map(|repo| watch.repo_instance(repo)).collect();
            // B10-1: tie the process-global decode/deliver caches to the
            // bridge's lifetime. Each active bridge holds one guard per
            // repository instance it reads; when the LAST guard of an
            // instance drops (its last subscription ended), the instance's
            // entries and eviction mark are purged from both caches, so a
            // removed repository no longer parks record bytes, interner
            // views and payloads for the rest of the process.
            let _instance_guards: Vec<crate::subscriptions::instance_guard::InstanceGuard> =
                repo_instances
                    .iter()
                    .filter_map(|instance| {
                        instance.map(crate::subscriptions::instance_guard::acquire_instance_guard)
                    })
                    .collect();
            let deliver_event = |ri: usize, event: shamir_tx::ChangelogEvent| {
                let liveness = liveness.clone();
                let repo = &repos[ri];
                let repo_instance = repo_instances[ri];
                let gate = &delivery_gates[ri];
                let targets = &targets;
                let target_index = &target_index;
                let filter_slots = &filter_slots;
                let deliver = &deliver;
                let db = &db;
                let db_name = &db_name;
                let actor = &actor;
                let policy = &policy;
                let push = &push;
                let seq = &seq;
                let slow = &slow;
                let too_large = &too_large;
                let rights = &rights;
                async move {
                    if let Some(liveness) = liveness.as_ref() {
                        if !liveness.is_live() {
                            tracing::info!(
                                sub_id,
                                "subscription closed: session is no longer live"
                            );
                            return false;
                        }
                    }
                    log_journal_delivery(sub_id, repo, event.commit_version, event.changes.len());
                    // Any page may have been read before quarantine. A closed gate
                    // aborts before examining or accepting page contents.
                    if gate.closed_now() {
                        return false;
                    }
                    if !rights.hold(watch).await {
                        tracing::info!(
                            sub_id,
                            "subscription closed: a source is no longer readable"
                        );
                        return false;
                    }
                    for (change_idx, change) in event.changes.iter().enumerate() {
                        let written = event.incarnation_of(&change.table);
                        // O(1) pre-check via target index: skip the async
                        // interner lookup entirely when no target could match.
                        if !any_target_interested_indexed(
                            targets,
                            target_index,
                            ri,
                            &change.table,
                            &change.op,
                        ) {
                            tracing::trace!(
                                sub_id,
                                repo = %repo,
                                commit_version = event.commit_version,
                                table = ?change.table,
                                "change skipped: no interested target",
                            );
                            continue;
                        }
                        let source_ordinal = target_index
                            .get(&(ri, change.table.clone()))
                            .and_then(|indices| indices.first().copied())
                            .unwrap_or(0);
                        // Before the record is looked at: whether a filter
                        // matched must not tell what another table held.
                        match watch.admits_change(
                            db,
                            db_name,
                            source_ordinal,
                            written,
                            event.commit_version,
                            rights.unrestricted(),
                        ) {
                            Admission::Deliver => {}
                            Admission::Pass => continue,
                            Admission::End => {
                                tracing::info!(
                                    sub_id,
                                    "subscription closed: a change is not of the subscribed table"
                                );
                                return false;
                            }
                        }
                        if !rights.delivers(source_ordinal) {
                            continue;
                        }
                        // #2628: a restricted subscriber must not see the
                        // journal events of purged versions. If the change's
                        // version is covered by the table's persisted
                        // purge-through marker, send one gap through the
                        // watermark and close the stream (the journal drain
                        // ends on `false`); resuming after the watermark is
                        // the subscriber's re-sync. An unreadable marker
                        // fails closed: gap, never the event.
                        if !rights.unrestricted() {
                            let gap_at =
                                match watch.purge_watermark_of(db, db_name, source_ordinal).await {
                                    Some(watermark) if event.commit_version <= watermark => {
                                        Some(watermark)
                                    }
                                    Some(_) => None,
                                    None => Some(event.commit_version), // fail closed
                                };
                            if let Some(gap_at) = gap_at {
                                if let Ok(frame) = encode_outer_frame(
                                    PushKind::Gap,
                                    sub_id,
                                    seq.load(Ordering::Relaxed),
                                    None,
                                    Some(gap_at),
                                ) {
                                    let _ =
                                        push_required_gated(gate, push, sub_id, seq, slow, frame)
                                            .await;
                                }
                                return false;
                            }
                        }
                        let at = ChangeAt {
                            db,
                            db_name,
                            repo,
                            repo_instance,
                            change,
                            commit_version: event.commit_version,
                            change_idx,
                        };
                        let decoded_arc = decoded_record(&at, watch).await;
                        let bytes_ref = (*decoded_arc).as_ref();
                        if !matches_any_indexed(
                            targets,
                            filter_slots,
                            target_index,
                            ri,
                            &change.table,
                            &change.op,
                            bytes_ref,
                        ) {
                            tracing::debug!(
                                sub_id,
                                repo = %repo,
                                commit_version = event.commit_version,
                                table = ?change.table,
                                "change skipped: filtered out by the subscription",
                            );
                            continue;
                        }
                        let data = match change_payload(ChangeDelivery {
                            at,
                            deliver,
                            actor,
                            record: bytes_ref,
                            source_ordinal: source_ordinal as u64,
                            incarnations,
                            written,
                            policy,
                        })
                        .await
                        {
                            Ok(data) => data,
                            Err(error) => {
                                tracing::warn!(
                                    sub_id,
                                    error = %log_text(&error),
                                    "deliver payload encoding failed; closing the subscription",
                                );
                                return false;
                            }
                        };
                        if watch.is_replaced() {
                            return false;
                        }
                        let Some(data) = data_with_room(push, deliver, data) else {
                            // The gap names the version to go on behind.
                            let version = event.commit_version;
                            if push_journal_gap(gate, push, sub_id, seq, slow, version).await {
                                too_large.store(true, Ordering::Relaxed);
                            }
                            return false;
                        };
                        if !try_push_event_gated(gate, push, sub_id, seq, slow, &data).await {
                            tracing::warn!(
                                sub_id,
                                repo = %repo,
                                commit_version = event.commit_version,
                                "event push failed; closing the subscription",
                            );
                            return false;
                        }
                        tracing::debug!(
                            sub_id,
                            repo = %repo,
                            commit_version = event.commit_version,
                            table = ?change.table,
                            seq = seq.load(Ordering::Relaxed),
                            bytes = data.len(),
                            "event pushed",
                        );
                    }
                    // Eviction is performance-only: slower subscribers rebuild misses
                    // from their own journal pages; cursors need not agree.
                    if let Some(instance) = repo_instance.filter(|_| event.commit_version > 1) {
                        cache_evict_up_to(instance, event.commit_version - 1);
                        deliver_cache_evict_up_to(instance, event.commit_version - 1);
                    }
                    true
                }
            };
            let emit_gap = |ri: usize, at| {
                let gap = push_journal_gap(&delivery_gates[ri], &push, sub_id, &seq, &slow, at);
                async move {
                    let _ = gap.await;
                }
            };
            if from_version.is_some() {
                if let Err(error) = JournalDrain::run(
                    &source,
                    &repos,
                    &mut receivers,
                    &mut states,
                    true,
                    deliver_event,
                    emit_gap,
                )
                .await
                {
                    tracing::warn!(sub_id, error = %log_text(&error), "journal resume terminated");
                    return;
                }
            }

            // Initial snapshot: read existing records for subscribed tables. A
            // table already gone has none; the drain below ends the stream.
            if initial && !watch.source_gone(&db, &db_name, None) {
                #[cfg(test)]
                bridge_snapshot_cut_tests::pause(0, 0).await;
                for (ri, repo) in repos.iter().enumerate() {
                    let (mut tx, guard, _) = match db
                        .tx_begin_as(actor.clone(), &db_name, repo, "snapshot")
                        .await
                    {
                        Ok(open) => open,
                        Err(error) => {
                            tracing::warn!(sub_id, error = %log_text(&error), "initial snapshot begin failed");
                            return;
                        }
                    };
                    let cut = tx.snapshot_version;
                    #[cfg(test)]
                    bridge_snapshot_cut_tests::pause(1, cut).await;
                    #[cfg(test)]
                    let mut first_target_of_repo = true;
                    for (source_ordinal, (target_repo, target_table, _mask, filter)) in
                        targets.iter().enumerate()
                    {
                        if target_repo != repo {
                            continue;
                        }
                        let mut query = match Query::with_repo(
                            target_repo.as_str(),
                            target_table.as_str(),
                        )
                        .build()
                        {
                            Ok(query) => query,
                            Err(error) => {
                                tracing::warn!(sub_id, error = %log_text(&error), "snapshot query build failed");
                                return;
                            }
                        };
                        if filter.is_some() {
                            query.r#where = filter.clone();
                        }
                        let mut batch = Batch::new();
                        batch.query("_snapshot", query);
                        batch.return_all();
                        // Match the existing server-owned reactive-read limits policy.
                        // Each target read has its own cooperative execution budget.
                        batch.limits(policy.caps.clone());
                        let find_req = match batch.try_build() {
                            Ok(req) => req,
                            Err(error) => {
                                tracing::warn!(sub_id, error = %log_text(&error), "snapshot batch build failed");
                                return;
                            }
                        };

                        // The `DVal` payload conversion needs the table's
                        // interner to resolve record map keys to canonical
                        // `FieldId`s (report 451 §2).
                        let snapshot_interner: Option<Arc<InternerReadView>> = db
                            .get_table_interner_read_view(&db_name, repo, target_table)
                            .await;
                        match db
                            .tx_execute_with_policy(
                                actor.clone(),
                                &db_name,
                                &find_req,
                                &mut tx,
                                policy.clone(),
                            )
                            .await
                        {
                            Ok(response) => {
                                #[cfg(test)]
                                bridge_snapshot_cut_tests::pause(4, cut).await;
                                // The rows were read by name.
                                if !watch.holds(&db, &db_name, source_ordinal) {
                                    return;
                                }
                                let carried =
                                    watch.opened_table(source_ordinal).filter(|_| incarnations);
                                for qr in response.results.values() {
                                    for record in &qr.records {
                                        let record_id = match record {
                                            QueryRecord::Full(_, id)
                                            | QueryRecord::Projection(_, id)
                                            | QueryRecord::Result(_, id) => *id,
                                            QueryRecord::Inserted(inserted) => inserted.id,
                                            QueryRecord::Direct(_)
                                            | QueryRecord::IdBytes(_)
                                            | QueryRecord::TypedReply(_) => None,
                                        };
                                        let Some(record_id) = record_id else {
                                            tracing::warn!(
                                                sub_id,
                                                table = %log_text(target_table),
                                                "snapshot record has no storage key; closing the subscription"
                                            );
                                            return;
                                        };
                                        let value_qv: QueryValue = match record {
                                            QueryRecord::Full(dval, _) => dval_row_to_query_value(
                                                dval,
                                                snapshot_interner.as_deref(),
                                            ),
                                            other => other.as_value().into_owned(),
                                        };
                                        let encoded = if matches!(deliver, DeliverMode::Keys) {
                                            make_snapshot_keys_data(
                                                target_table,
                                                record_id.as_bytes(),
                                                source_ordinal as u64,
                                                carried,
                                            )
                                        } else {
                                            make_snapshot_data(
                                                target_table,
                                                record_id.as_bytes(),
                                                &value_qv,
                                                snapshot_interner.as_deref(),
                                                source_ordinal as u64,
                                                carried,
                                            )
                                        };
                                        let data = match encoded {
                                            Ok(data) => data,
                                            Err(error) => {
                                                tracing::warn!(
                                                    sub_id,
                                                    error = %log_text(&error),
                                                    "snapshot serialization failed",
                                                );
                                                return;
                                            }
                                        };
                                        if liveness.as_ref().is_some_and(|l| !l.is_live()) {
                                            return;
                                        }
                                        if delivery_gates[ri].closed_now() || watch.is_replaced() {
                                            return;
                                        }
                                        if !rights.hold(watch).await {
                                            return;
                                        }
                                        if !rights.delivers(source_ordinal) {
                                            continue;
                                        }
                                        if !event_fits(&push, data.len()) {
                                            too_large.store(true, Ordering::Relaxed);
                                            return;
                                        }
                                        if !try_push_event_gated(
                                            &delivery_gates[ri],
                                            &push,
                                            sub_id,
                                            &seq,
                                            &slow,
                                            &data,
                                        )
                                        .await
                                        {
                                            return;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!(
                                    sub_id,
                                    table = %log_text(target_table),
                                    "initial snapshot failed: {}",
                                    log_text(&e),
                                );
                                return;
                            }
                        }
                        #[cfg(test)]
                        if std::mem::take(&mut first_target_of_repo) {
                            bridge_snapshot_cut_tests::pause(2, cut).await;
                        }
                    }
                    // Read-only rollback is synchronous: TxContext drops staged
                    // state without I/O; SnapshotGuard removes the GC pin on every
                    // exit, including query/push failure and task cancellation.
                    drop(tx);
                    drop(guard);
                    states[ri].cursor = states[ri].cursor.max(cut);
                }

                let s = seq.load(Ordering::Relaxed);
                let frame = match encode_outer_frame(PushKind::Ready, sub_id, s, None, None) {
                    Ok(frame) => frame,
                    Err(error) => {
                        tracing::warn!(sub_id, error = %log_text(&error), "control serialization failed");
                        return;
                    }
                };
                if let Some(gate) = delivery_gates.first() {
                    if !push_required_gated(gate, &push, sub_id, &seq, &slow, frame).await {
                        return;
                    }
                }
            }

            // Initial drain is mandatory even without a future broadcast hint.
            for state in &mut states {
                state.request_drain();
            }
            if let Err(error) = JournalDrain::run(
                &source,
                &repos,
                &mut receivers,
                &mut states,
                false,
                deliver_event,
                emit_gap,
            )
            .await
            {
                tracing::warn!(sub_id, error = %log_text(&error), "journal subscription terminated");
            }
        };
        let first_closed = wait_for_closed(&terminal_gates);
        let session_end = wait_for_session_end(&liveness);
        tokio::select! {
            biased;
            _ = first_closed => (),
            _ = session_end => (),
            () = watch.wait_replaced() => (),
            () = bridge_work => (),
        }
    };

    let span = tracing::info_span!("sub_bridge", sub_id);
    run.instrument(span.clone()).await;
    span.in_scope(|| {
        log_bridge_exit(
            sub_id,
            seq.load(Ordering::Relaxed),
            started.elapsed().as_millis() as u64,
        );
    });

    // A bridge that exits before signalling readiness failed activation. It has
    // no client-visible grant, so emitting Closed would leak a frame for an
    // unknown subscription. Once activated, self-exits remain observable.
    if activated.load(Ordering::Acquire) {
        // `run` is gone here, and with it the snapshot, the receivers and the
        // caches it held.
        let reason = if slow.load(Ordering::Relaxed) {
            slow_consumer_frame(sub_id, &seq)
        } else if too_large.load(Ordering::Relaxed) {
            too_large_frame(sub_id, &seq)
        } else {
            watch.reason_frame(&db, &db_name, sub_id, seq.load(Ordering::Relaxed))
        };
        // The watch holds the stores of the tables: a dropped one could not
        // leave the disk during the wait, which keeps only the frame.
        drop(watch);
        drop(db);
        push_end(&push, sub_id, &seq, reason).await;
    }
}

/// Delivery line (report #2702): `sub_id` as an EVENT field — a span
/// created while INFO was disabled never activates after a level raise.
pub(crate) fn log_journal_delivery(sub_id: u64, repo: &str, commit_version: u64, changes: usize) {
    tracing::debug!(
        sub_id,
        repo = %repo,
        commit_version,
        changes,
        "delivering journal event",
    );
}

/// Exit line: same explicit `sub_id` field.
pub(crate) fn log_bridge_exit(sub_id: u64, delivered_frames: u64, lifetime_ms: u64) {
    tracing::info!(sub_id, delivered_frames, lifetime_ms, "bridge exited");
}
