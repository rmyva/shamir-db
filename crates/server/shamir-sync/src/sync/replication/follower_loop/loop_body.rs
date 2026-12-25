use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_connect::common::msgpack_extent;
use shamir_db::engine::tx::apply_replicated::ApplyRejectReason;
use shamir_db::engine::tx::{
    ApplyOutcome, ApplyPolicy, ChangelogEvent, RecordChange, ReplicatedEvent,
};
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireReplicatedEvent,
};
use shamir_query_types::wire::{ReplResponse, WireFaultCode};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::replication::error::ReplError;
use crate::replication::identity_fence::followed_tables::FollowedTables;
use crate::replication::identity_fence::greeting::Greeting;
use crate::replication::source;
use crate::replication::source::seed::terminal::{
    apply_batch, clear_stall, clear_stopped_note, note_swallowed_failure, report_note, PendingStall,
};
use crate::replication::source::{leader_epoch_of, PullClaim, ReplSource};

use super::config::FollowerLoopConfig;
use super::metrics::{self, sleep_backoff, INITIAL_BACKOFF_MS};
use shamir_server_security::observability::StreamState;

#[cfg(test)]
use super::test_hooks::{apply_park_wait, IdentityStoreOverride};

/// Default pull batch size (REPLICATION §6.1 `pull_limit`). Each pull returns
/// up to this many events; a larger batch amortises the per-pull overhead,
/// a smaller one bounds the work per iteration.
const DEFAULT_PULL_LIMIT: u32 = 1000;

/// Small backoff inserted after an iteration that returned no events, even
/// though the leader already long-polled `wait_ms`. Keeps the loop polite
/// without relying solely on the leader's wait budget.
const IDLE_BACKOFF_MS: u64 = 50;

/// PR6b-3 stall visibility: after this many consecutive swallowed failures
/// WITHOUT durable-bookmark progress, persist a `status_message` on the
/// subscription row so the stall is observable via status/list (a stalled
/// follower must never be silent again — CI showed `state=active`,
/// `status_message=null` while a loop retried forever).
///
/// Bound justification: it is strictly greater than the engine's inline
/// retry budget of 3, so the `receipt_io_pause_retry_convergence` scenario
/// (3 failures, then convergence) can NEVER trip it by construction. 10 is
/// also small enough that, under the capped exponential backoff (200 ms →
/// 30 s), a genuinely stuck loop surfaces within minutes.
pub(crate) const STALL_VISIBILITY_THRESHOLD: usize = 10;

/// Decode exactly one numeric Pull event payload and preserve loop refusal.
pub(super) fn decode_events_strict(bytes: &[u8]) -> Result<Vec<ReplicatedEvent>, ReplError> {
    if msgpack_extent::depth_exceeds(bytes, msgpack_extent::DEFAULT_MAX_INPUT, MAX_RAW_WIRE_DEPTH) {
        return Err(ReplError::Decode(
            "replication event nesting exceeds wire depth limit".into(),
        ));
    }
    let wire_events: Vec<WireReplicatedEvent> =
        wire_decode(bytes).map_err(|error| ReplError::Decode(error.to_string()))?;
    wire_events
        .into_iter()
        .map(|event| -> Result<ReplicatedEvent, ReplError> {
            let table_incarnations = event.table_incarnations().ok_or_else(|| {
                ReplError::Decode("one table with two incarnations in an event".into())
            })?;
            Ok(ReplicatedEvent {
                event: ChangelogEvent {
                    repo: event.repo,
                    commit_version: event.commit_version,
                    tx_id: event.tx_id,
                    actor: event.actor,
                    timestamp_ns: event.timestamp_ns,
                    changes: event
                        .changes
                        .into_iter()
                        .map(|change| RecordChange {
                            table: change.table,
                            key: bytes::Bytes::from(change.key),
                            op: match change.op {
                                WireChangeOp::Put => shamir_db::engine::tx::ChangeOp::Put,
                                WireChangeOp::Delete => shamir_db::engine::tx::ChangeOp::Delete,
                            },
                            value: change.value.map(bytes::Bytes::from),
                        })
                        .collect(),
                    table_incarnations,
                },
                field_bindings: event.field_bindings,
            })
        })
        .collect()
}

/// Run the follower replication pull-loop for one `(db, repo)` against
/// `source`, applying events to `db` (the follower's local `ShamirDb`).
///
/// The loop runs until:
///   * `cancel` is cancelled (graceful shutdown) → returns `Ok(())`;
///   * a [`ReplError::StaleLeaderEpoch`] is observed → returns the error
///     (the loop MUST stop; a stale leader is a fencing violation);
///   * a [`ReplError::JournalGap`] is observed → returns the error (the loop
///     MUST stop; the follower is permanently missing the gapped range and
///     must not silently resume past it — see the module docs);
///   * `cfg.max_iterations` is reached, if `Some` (used by tests to bound
///     the loop without relying on cancellation).
///
/// `cfg.poll_wait_ms` is forwarded to each `pull` as the long-poll budget;
/// the leader blocks up to that many milliseconds waiting for new events
/// before returning an empty batch (§5.1).
///
/// **§5.6:** the loop owns NO follower locks and never participates in the
/// follower's commit path. It is safe to `tokio::spawn` this and let it run
/// for the lifetime of the follower.
pub async fn run_follower_loop(
    db: Arc<ShamirDb>,
    source: Arc<dyn ReplSource>,
    cfg: FollowerLoopConfig,
    cancel: CancellationToken,
) -> Result<(), ReplError> {
    run_follower_loop_internal(
        db,
        source,
        cfg,
        cancel,
        #[cfg(test)]
        None,
    )
    .await
}

pub(super) async fn run_follower_loop_internal(
    db: Arc<ShamirDb>,
    source: Arc<dyn ReplSource>,
    cfg: FollowerLoopConfig,
    cancel: CancellationToken,
    #[cfg(test)] identity_store: Option<IdentityStoreOverride>,
) -> Result<(), ReplError> {
    let FollowerLoopConfig {
        node_id,
        db: db_name,
        repo,
        poll_wait_ms,
        validate_replicated_payload,
        #[cfg(test)]
        identity_fence,
        max_iterations,
        subscription,
        lease,
        maintenance_gate,
        #[cfg(test)]
        apply_park,
        #[cfg(test)]
            exit_hook: _,
        #[cfg(test)]
        metrics_registry,
    } = cfg;
    let subscription = if subscription.is_empty() {
        None
    } else {
        Some(subscription.as_str())
    };
    // Resolve the bounded owner cell once, before startup awaits. The guard's
    // Drop publishes Stopped on every return or cancellation path.
    let stream_metrics = metrics::StreamMetrics::start(
        &db_name,
        &repo,
        #[cfg(test)]
        metrics_registry.as_deref(),
    );
    #[cfg(not(test))]
    let identity_fence = true;
    let apply_policy = if validate_replicated_payload {
        ApplyPolicy::ValidatePayload
    } else {
        ApplyPolicy::Trusted
    };
    // 1. hello → seed max-seen epoch (§5.2).
    let seed_receipt = source::seed::fence::load_receipt(&db, &db_name, &repo).await?;
    #[cfg(test)]
    let startup_reflush = identity_store
        .as_ref()
        .is_none_or(|store| store.startup_reflush);
    #[cfg(not(test))]
    let startup_reflush = true;
    if identity_fence && startup_reflush {
        crate::replication::identity_fence::checks::prepare_subscription(
            &db,
            &db_name,
            &repo,
            #[cfg(test)]
            identity_store.as_ref().map(|store| &store.info),
        )
        .await?;
    }
    // S5c-X round 4: lease-based start gate. The loop holds the lease the
    // supervisor took under the control lock; it never starts when the lease
    // was already superseded (DROP / PAUSE / rebind ran their quiesce before
    // the hand-off). Unsupervised loops (no lease) skip the check.
    if let Some(l) = &lease {
        if !l.valid.load(Ordering::Acquire) {
            info!(
                node_id = %node_id,
                db = %db_name,
                repo = %repo,
                subscription = %subscription.unwrap_or(""),
                "follower_loop: binding lease already superseded; exiting"
            );
            return Ok(());
        }
    }
    #[cfg(test)]
    let info_override = identity_store.as_ref().map(|store| &store.info);
    #[cfg(not(test))]
    let info_override: Option<&Arc<dyn shamir_db::storage::types::Store>> = None;
    let mut greeting = Greeting {
        db: db.as_ref(),
        db_name: &db_name,
        repo_name: &repo,
        node_id: &node_id,
        source: source.as_ref(),
        receipt: seed_receipt.as_ref(),
        info_override,
        identity_fence,
        accepted: false,
        journal_floor: 0,
        required: false,
        session: 0,
        failures: 0,
        failure: String::new(),
        reported: false,
        key_mismatch: None,
        key_reported: None,
        retry_at: None,
        followed: None,
        trust: Default::default(),
    };
    let mut max_seen_epoch = 0;
    greeting.ask(&mut max_seen_epoch, &cancel).await?;
    // A later Hello is asked for once a pull has shown the upstream answers.
    let mut upstream_answers = false;
    info!(
        node_id = %node_id,
        db = %db_name,
        repo = %repo,
        leader_epoch = max_seen_epoch,
        "follower_loop: started"
    );
    let mut backoff_ms = INITIAL_BACKOFF_MS;
    // Halved after a failed pull: a smaller page may fit a reply.
    let mut pull_limit = DEFAULT_PULL_LIMIT;
    let mut iter = 0usize;
    // Rule (round 13 G2): unsupervised loop (lease: None) = never writes; supervised loop = writes with its lease generation; tests driving a supervised loop must attach the row's REAL binding_generation (no 0 special-case in production — 0 is fenced out as stale).
    let lease_generation = lease.as_ref().map_or(0, |l| l.generation);
    let status_local = (db.as_ref(), maintenance_gate.as_ref(), &cancel);
    // PR6b-3 stall visibility: consecutive swallowed failures and the last
    // durable bookmark observed. Progress = the bookmark advancing beyond
    // the previous iteration's value; any progress resets the counter.
    let mut consecutive_failures: usize = 0;
    let mut prev_bookmark: Option<u64> = None;
    let mut stall_reported = false;
    // An earlier run may have left a note saying that this target stopped.
    let mut stopped_note_pending = true;
    // Names this follower's journal hold on the leader: the local repository's
    // lineage, which survives restarts. Read once per run.
    let mut follower_id: Option<String> = None;

    loop {
        // Cancellation check — cheap and race-free (CancellationToken).
        if cancel.is_cancelled() {
            info!(node_id = %node_id, "follower_loop: cancelled, exiting");
            return Ok(());
        }
        if let Some(cap) = max_iterations {
            if iter >= cap {
                debug!(
                    node_id = %node_id,
                    iterations = iter,
                    "follower_loop: reached max_iterations, exiting"
                );
                return Ok(());
            }
        }
        iter += 1;

        // S5c-X round 4: re-check the lease at the TOP of every iteration,
        // BEFORE the bookmark read / pull / apply. A superseded lease means
        // the binding was mutated (DROP / PAUSE / rebind); the loop exits
        // cleanly and reconcile owns any restart.
        if let Some(l) = &lease {
            if !l.valid.load(Ordering::Acquire) {
                info!(
                    node_id = %node_id,
                    subscription = %subscription.unwrap_or(""),
                    "follower_loop: binding lease superseded; exiting"
                );
                return Ok(());
            }
        }

        // 2. read the durable bookmark on the follower (R1-b).
        let repo_instance = match db.get_db(&db_name).and_then(|d| d.get_repo(&repo)) {
            Some(r) => r,
            None => {
                // Follower repo doesn't exist yet — backoff and retry; an
                // admin DDL may create it later.
                let e = ReplError::UnknownFollowerRepo {
                    db: db_name.clone(),
                    repo: repo.clone(),
                };
                warn!(node_id = %node_id, error = %e, "follower_loop: backing off");
                consecutive_failures += 1;
                // Round 12 F1 classification: GUARD-FREE arm (repo missing —
                // `continue` before the apply guard exists), so the status
                // writer's control lock may be taken directly.
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &e.to_string(),
                    &mut stall_reported,
                )
                .await;
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            }
        };
        let gate = repo_instance
            .tx_gate()
            .await
            .map_err(|error| ReplError::Bookmark(error.to_string()))?;
        if gate.requires_reopen() {
            return Err(ReplError::ReopenRequired {
                db: db_name.clone(),
                repo: repo.clone(),
                detail: "destination gate requires reopen".into(),
            });
        }
        let bookmark = match repo_instance.replication_bookmark().await {
            Ok(v) => {
                // PR6b-3: durable progress resets the stall counter (and
                // clears a previously reported stall message).
                if prev_bookmark.is_some_and(|prev| v > prev) {
                    consecutive_failures = 0;
                    if stall_reported {
                        clear_stall(
                            status_local,
                            &node_id,
                            subscription,
                            v,
                            lease_generation,
                            &mut stall_reported,
                            greeting.trust.note().as_deref(),
                        )
                        .await;
                    }
                }
                prev_bookmark = Some(v);
                v
            }
            Err(e) => {
                // PR6b-3: a refused durable follower state is TERMINAL — no
                // migration exists, the operator reseeds. Never retry it.
                if let shamir_db::storage::error::DbError::FollowerStateRefused { reason } = &e {
                    return Err(ReplError::FollowerStateRefused { reason: *reason });
                }
                let re = ReplError::Bookmark(e.to_string());
                warn!(node_id = %node_id, error = %re, "follower_loop: bookmark read failed");
                consecutive_failures += 1;
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &re.to_string(),
                    &mut stall_reported,
                )
                .await;
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            }
        };

        // Before anything of this run is applied, and before the loop's apply
        // gate: the status writer takes the replication control lock.
        greeting.trust.survey(&repo_instance, bookmark).await;
        greeting.observe_session();
        if greeting.due(upstream_answers) {
            greeting.ask(&mut max_seen_epoch, &cancel).await?;
            if cancel.is_cancelled() {
                return Ok(());
            }
            if greeting.accepted {
                if std::mem::take(&mut greeting.reported) {
                    clear_stall(
                        status_local,
                        &node_id,
                        subscription,
                        bookmark,
                        lease_generation,
                        &mut stall_reported,
                        greeting.trust.note().as_deref(),
                    )
                    .await;
                }
            } else if greeting.required {
                consecutive_failures += 1;
                greeting
                    .report_blocked(
                        status_local,
                        subscription,
                        lease_generation,
                        consecutive_failures,
                        &mut stall_reported,
                    )
                    .await;
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            } else {
                // Pulls go on, so their progress must not hide the Hello.
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    greeting.failures,
                    &greeting.failure,
                    &mut greeting.reported,
                )
                .await;
            }
        }
        if let Some(note) = greeting.trust.unwritten() {
            if report_note(
                status_local,
                &node_id,
                subscription,
                lease_generation,
                &note,
            )
            .await
            {
                greeting.trust.written(note);
            }
        }

        // 3. pull — always from the durable bookmark; a journal gap is now
        // terminal (see step 6), so there is no cursor-shift state to track
        // across iterations.
        let from_version = bookmark
            .checked_add(1)
            .ok_or(shamir_db::SeedRefusal::BookmarkOverflow)?;
        // Cancellation-aware like the Hello above: nothing was applied yet, so
        // dropping the request is safe and the next start pulls again from the
        // durable bookmark.
        let pull = async {
            if follower_id.is_none() {
                follower_id = repo_instance
                    .repo_identity()
                    .await
                    .ok()
                    .map(|identity| hex::encode(identity.lineage_id));
            }
            let claim = PullClaim {
                follower_id: follower_id.as_deref().unwrap_or_default(),
                node_id: &node_id,
                seed_hold: seed_receipt
                    .as_ref()
                    .map(|receipt| receipt.artifact_digest.as_str()),
            };
            source
                .pull_as(
                    &db_name,
                    &repo,
                    from_version,
                    pull_limit,
                    Some(poll_wait_ms),
                    claim,
                )
                .await
        };
        let pulled = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            reply = pull => reply,
        };
        let resp = match pulled {
            Ok(r) => r,
            Err(e @ ReplError::StaleLeaderEpoch { .. })
            | Err(e @ ReplError::ReopenRequired { .. })
            | Err(e @ ReplError::IdentityMismatch { .. })
            | Err(e @ ReplError::Seed(_)) => return Err(e),
            Err(e) => {
                // Also after a failed first Hello, when pulls went on without one.
                greeting.required |= matches!(e, ReplError::NoSession);
                greeting.accepted &= !greeting.required;
                warn!(node_id = %node_id, error = %e, "follower_loop: pull failed, backing off");
                pull_limit = (pull_limit / 2).max(1);
                consecutive_failures += 1;
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &e.to_string(),
                    &mut stall_reported,
                )
                .await;
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            }
        };
        // A stop requested while the reply was in flight admits no apply; an
        // apply that is already admitted always finishes.
        if cancel.is_cancelled() {
            return Ok(());
        }

        // S5c-X PR7: universal identity fence — verify (or adopt at first
        // contact) on EVERY Pull, BEFORE any event of this response is
        // applied. Terminal on mismatch: nothing below runs.
        if identity_fence {
            #[cfg(test)]
            let info = match identity_store.as_ref() {
                Some(store) => store.info.clone(),
                None => repo_instance
                    .tx_info_store()
                    .await
                    .map_err(|error| ReplError::Bookmark(error.to_string()))?,
            };
            #[cfg(not(test))]
            let info = repo_instance
                .tx_info_store()
                .await
                .map_err(|error| ReplError::Bookmark(error.to_string()))?;
            crate::replication::identity_fence::checks::fence_pull_identity(
                &info,
                &resp,
                seed_receipt.as_ref(),
                Some(&repo_instance),
            )
            .await?;
        } else {
            source::seed::fence::fence_pull(seed_receipt.as_ref(), &resp)?;
        }

        // 4. epoch-fence (§5.2) — check BEFORE touching the payload.
        let resp_epoch = leader_epoch_of(&resp);
        if resp_epoch < max_seen_epoch {
            // Stale leader — terminate the loop.
            return Err(ReplError::StaleLeaderEpoch {
                observed: resp_epoch,
                max_seen: max_seen_epoch,
            });
        }
        if resp_epoch > max_seen_epoch {
            debug!(
                node_id = %node_id,
                old = max_seen_epoch,
                new = resp_epoch,
                "follower_loop: leader epoch advanced"
            );
            max_seen_epoch = resp_epoch;
        }

        // 5. dispatch on the reply payload.
        //
        // D3B174F4: only a dispatched pull resets `backoff_ms` (below the gap
        // check); `Hello`, `Error` and unconfirmed gaps must not busy-loop.
        let (events_bytes, gap_at, gap_range, current_version) = match resp {
            ReplResponse::Pull {
                events,
                gap_at,
                gap_first,
                gap_through,
                current_version,
                ..
            } => {
                upstream_answers = true;
                stream_metrics.set_state(StreamState::Streaming);
                stream_metrics.set_lag(current_version.saturating_sub(bookmark));
                (events, gap_at, (gap_first, gap_through), current_version)
            }
            ReplResponse::Error { fault_code, .. } => {
                // S5c-X 2c: the leader refuses to serve a completed_reseed
                // repo to a legacy follower. New enough to understand the
                // refusal → map it to the typed, terminal identity refusal
                // (the supervisor's quarantine arm marks `resync_required`).
                // NOTE the asymmetry: a truly OLD follower that cannot parse
                // this semantic keeps retrying with backoff below — but the
                // leader still refuses to serve it every time (fail closed at
                // the leader); the typed quarantine only applies to followers
                // that understand the refusal code.
                if fault_code == WireFaultCode::UnsupportedOperation {
                    return Err(ReplError::Seed(shamir_db::SeedRefusal::MissingIdentity));
                }
                // Any other structured error (e.g. denied_repo,
                // unknown_repo): treat as transient — log + backoff.
                warn!(
                    node_id = %node_id,
                    code = ?fault_code,
                    "follower_loop: leader returned numeric fault"
                );
                if fault_code == WireFaultCode::ResultTooLarge {
                    pull_limit = (pull_limit / 2).max(1);
                }
                consecutive_failures += 1;
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &source::pull_fault_note(fault_code, from_version),
                    &mut stall_reported,
                )
                .await;
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            }
            ReplResponse::Hello { .. } => {
                // RV-SERVER-D3B174F4 — unexpected reply variant for a pull.
                // Back off (not a bare `continue`): a malformed/replaying
                // upstream that answers every pull with a Hello must not be
                // retried at latency-limited (busy-loop) speed.
                warn!(
                    node_id = %node_id,
                    "follower_loop: expected Pull, got Hello; backing off"
                );
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            }
        };

        // 6. gap-stop (§5.3): a confirmed gap is terminal, never skipped, and
        // nothing that came with it is applied. `gap_at < from_version` is
        // behind us; an unconfirmed one may be a failed read, so ask again.
        if let Some(g) = gap_at.filter(|g| *g >= from_version) {
            if source::gap_confirmed(g, from_version, gap_range, greeting.journal_floor) {
                return Err(ReplError::JournalGap {
                    gap_at: g,
                    from_version,
                });
            }
            greeting.ask_again();
            consecutive_failures += 1;
            note_swallowed_failure(
                status_local,
                &node_id,
                subscription,
                lease_generation,
                consecutive_failures,
                &format!("leader reports a journal gap at {g} that it does not confirm"),
                &mut stall_reported,
            )
            .await;
            sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
            continue;
        }
        backoff_ms = INITIAL_BACKOFF_MS;
        pull_limit = pull_limit.saturating_mul(2).min(DEFAULT_PULL_LIMIT);

        // 7. decode + apply each event in order. STRICT-DECODERS (#2203):
        // the events payload is leader peer bytes on the wire transport;
        // it must be exactly one MessagePack value spanning the whole
        // payload. `rmp_serde::from_slice` would stop after the first
        // value and silently ignore appended bytes; the strict decoder
        // refuses them instead, surfacing through the existing typed
        // `ReplError::Decode` transient-refusal flow unchanged.
        let events: Vec<ReplicatedEvent> = match decode_events_strict(&events_bytes) {
            Ok(v) => v,
            Err(re) => {
                warn!(node_id = %node_id, error = %re, "follower_loop: decode failed, backing off");
                consecutive_failures += 1;
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &re.to_string(),
                    &mut stall_reported,
                )
                .await;
                sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                continue;
            }
        };

        for event in &events {
            if event.event.commit_version > current_version {
                return Err(ReplError::EventAboveHead {
                    event_version: event.event.commit_version,
                    current_version,
                });
            }
        }

        if stopped_note_pending {
            stopped_note_pending = !clear_stopped_note(
                status_local,
                subscription,
                (&db_name, &repo),
                bookmark,
                lease_generation,
                greeting.trust.note().as_deref(),
            )
            .await;
        }

        // Before the apply below: its changes may follow those tables.
        FollowedTables::record_when_due(
            &mut greeting.followed,
            &repo_instance,
            bookmark,
            events.is_empty(),
            maintenance_gate.as_ref(),
            lease.as_deref(),
            &cancel,
        )
        .await;

        if events.is_empty() {
            if max_iterations.is_some_and(|cap| iter >= cap) {
                return Ok(());
            }
            // R7-5: a SUCCESSFUL pull can still be a NO-PROGRESS iteration —
            // the leader advertises a backlog (`current_version` past our
            // durable bookmark) yet returned nothing. Feed the stall measure
            // so an indefinitely stuck-but-GREEN loop is visible too. A
            // genuinely caught-up leader (`current_version == bookmark`) is
            // healthy idle and must NOT count.
            if current_version > bookmark {
                if prev_bookmark.is_some_and(|previous| bookmark > previous) {
                    consecutive_failures = 0;
                    if stall_reported {
                        // Guard-free arm (before the apply guard exists): direct call.
                        clear_stall(
                            status_local,
                            &node_id,
                            subscription,
                            bookmark,
                            lease_generation,
                            &mut stall_reported,
                            greeting.trust.note().as_deref(),
                        )
                        .await;
                    }
                }
                consecutive_failures += 1;
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &format!(
                        "leader advertises backlog through version {current_version} \
                         but returned no events from {from_version}"
                    ),
                    &mut stall_reported,
                )
                .await;
            } else {
                // Caught up: the failures before this pull are over.
                consecutive_failures = 0;
                if stall_reported {
                    clear_stall(
                        status_local,
                        &node_id,
                        subscription,
                        bookmark,
                        lease_generation,
                        &mut stall_reported,
                        greeting.trust.note().as_deref(),
                    )
                    .await;
                }
            }
            // The leader already long-polled `poll_wait_ms`; a tiny extra
            // backoff keeps us polite but is not required.
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep(std::time::Duration::from_millis(IDLE_BACKOFF_MS)) => {}
            }
            continue;
        }

        // PR6b-3: the receipt pipeline is the ONLY apply path; admission
        // refuses unsupported durable follower states with a typed error.
        // Round-4 lease: hold the READ guard across the engine apply. A
        // concurrent lifecycle mutation (DROP/PAUSE/terminal/rebind) takes
        // the WRITE gate under the control lock and waits for this apply to
        // finish. The loop NEVER takes the control lock while holding this
        // guard.
        // Server-wide maintenance gate (online logical-export enrolment):
        // BEFORE the lease read, wait for any raised export freeze to thaw.
        // `biased;` gives cancellation deterministic priority so a loop
        // stopped while a freeze is held never waits forever. The returned
        // counted writer is retained through the live apply below and
        // dropped with `_apply_guard` BEFORE the post-apply control-lock
        // updates, so the export's writer-drain observes this apply end to
        // end and the lock order stays (control lock ← gate guard).
        let maintenance_guard = match &maintenance_gate {
            Some(gate) => {
                let guard = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Ok(()),
                    guard = gate.wait_for_mutation() => guard,
                };
                Some(guard)
            }
            None => None,
        };

        let _apply_guard = match &lease {
            Some(l) => {
                let g = l.apply_gate.read().await;
                if !l.valid.load(Ordering::Acquire) {
                    info!(node_id = %node_id, subscription = %subscription.unwrap_or(""),
                        "follower_loop: binding superseded before apply; exiting");
                    return Ok(());
                }
                Some(g)
            }
            None => None,
        };
        // The reply may have waited on the identity fence or on the gate while a
        // stop arrived: admit no apply that has not started. Once the apply below
        // is entered it always finishes.
        if cancel.is_cancelled() {
            return Ok(());
        }

        #[cfg(test)]
        if let Some(hook) = apply_park.as_deref() {
            if !hook.after_apply && !apply_park_wait(&repo, Some(hook), &cancel).await {
                return Ok(());
            }
        }
        // Round 12 F1: guard-held stall/clear DECISIONS are recorded here and
        // persisted only after `drop(_apply_guard)` below — the persistence
        // takes the replication control lock, and awaiting it under the
        // apply-gate read guard would invert the documented lock order
        // (control lock → apply_gate.write()) and self-deadlock on the lease
        // quiesce.
        let mut pending_stall: Option<PendingStall> = None;
        let mut backoff_after_apply = false;
        let (leader_version, outcome) =
            apply_batch(&repo_instance, &events, bookmark, apply_policy).await;
        match outcome {
            Ok(_outcome @ (ApplyOutcome::Applied { .. } | ApplyOutcome::Skipped)) => {
                let post_apply_bookmark = repo_instance
                    .replication_bookmark()
                    .await
                    .map_err(|error| ReplError::Bookmark(error.to_string()))?;
                let advanced = post_apply_bookmark > bookmark;
                stream_metrics.set_lag(current_version.saturating_sub(post_apply_bookmark));
                if advanced {
                    stream_metrics.note_durable_progress(
                        current_version.saturating_sub(post_apply_bookmark),
                        metrics::unix_now_ns(),
                    );
                    consecutive_failures = 0;
                    if stall_reported {
                        pending_stall = Some(PendingStall::Clear(post_apply_bookmark));
                    }
                }
                if !advanced {
                    consecutive_failures += 1;
                    let detail = format!(
                        "successful apply left durable bookmark at {post_apply_bookmark} (previously {bookmark})"
                    );
                    pending_stall = Some(PendingStall::Note(detail));
                }
            }
            Ok(ApplyOutcome::Rejected { reason }) => {
                return Err(match reason {
                    ApplyRejectReason::TableReplaced { table } => ReplError::TableReplaced {
                        leader_version,
                        table,
                    },
                    reason => ReplError::ApplyRejected {
                        leader_version,
                        reason,
                    },
                });
            }
            Err(e) => {
                // PR6b-3 R7-2(ii): an unsupported backend (MemBuffer-wrapped
                // destination) is TERMINAL — the receipt pipeline can never
                // activate, so retrying is an infinite spin. Check BEFORE any
                // backoff classification.
                if let shamir_db::storage::error::DbError::AtomicBatchUnsupported(_) = &e {
                    return Err(ReplError::AtomicBatchUnsupported {
                        db: db_name.clone(),
                        repo: repo.clone(),
                    });
                }
                // PR6b-3: a refused durable follower state is TERMINAL —
                // check BEFORE the requires_reopen probe and never back off.
                if let shamir_db::storage::error::DbError::FollowerStateRefused { reason } = &e {
                    return Err(ReplError::FollowerStateRefused { reason: *reason });
                }
                // PR6b-3 (W5): the receipt pipeline's `RepoRequiresReopen`
                // error kind IS the producer's explicit terminal
                // classification (corrupt receipt pointer, vanished
                // bookmark, double-Uncertain). The engine deliberately keeps
                // the RAM gate flag clean on these failures — the parked
                // guards keep the repo serving — so the loop must trust the
                // error KIND, not only the flag: retrying it in-process
                // would contradict its meaning and the design's
                // machine-readable-terminal requirement.
                if let shamir_db::storage::error::DbError::RepoRequiresReopen(detail) = &e {
                    return Err(ReplError::ReopenRequired {
                        db: db_name.clone(),
                        repo: repo.clone(),
                        detail: detail.clone(),
                    });
                }
                let gate = repo_instance
                    .tx_gate()
                    .await
                    .map_err(|error| ReplError::Bookmark(error.to_string()))?;
                if gate.requires_reopen() {
                    return Err(ReplError::ReopenRequired {
                        db: db_name.clone(),
                        repo: repo.clone(),
                        detail: e.to_string(),
                    });
                }
                warn!(error = %e, "follower_loop: batch apply failed, backing off");
                consecutive_failures += 1;
                // Guard-held: DEFERRED — persisted after the guard drop below.
                pending_stall = Some(PendingStall::Note(e.to_string()));
                if maintenance_guard.is_some() {
                    // A retry sleep must not delay the export's writer drain.
                    backoff_after_apply = true;
                } else {
                    // Preserve the ungated loop's original lease/backoff order.
                    sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
                }
            }
        }
        drop(_apply_guard);
        // Gate guard goes with the apply guard, BEFORE the pending
        // stall/clear persistence below (which takes the replication
        // control lock): the exported-drain view of this apply is complete
        // and a pending status write acquires its own admission.
        drop(maintenance_guard);
        if backoff_after_apply {
            sleep_backoff(&cancel, &mut backoff_ms, &stream_metrics).await;
        }
        // Round 12 F1: the guard is gone — persistence may now safely take
        // the replication control lock inside the status writer.
        match pending_stall {
            Some(PendingStall::Clear(progress_bookmark)) => {
                clear_stall(
                    status_local,
                    &node_id,
                    subscription,
                    progress_bookmark,
                    lease_generation,
                    &mut stall_reported,
                    greeting.trust.note().as_deref(),
                )
                .await;
            }
            Some(PendingStall::Note(detail)) => {
                note_swallowed_failure(
                    status_local,
                    &node_id,
                    subscription,
                    lease_generation,
                    consecutive_failures,
                    &detail,
                    &mut stall_reported,
                )
                .await;
            }
            None => {}
        }
        #[cfg(test)]
        if let Some(hook) = apply_park.as_deref() {
            if hook.after_apply && !apply_park_wait(&repo, Some(hook), &cancel).await {
                return Ok(());
            }
        }
    }
}
