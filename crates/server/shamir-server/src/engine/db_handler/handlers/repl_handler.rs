//! Leader-side handler for the privileged replication pull-API
//! (REPLICATION §5.1/§5.2/§5.4/§5.6).
//!
//! Dispatched from `handler.rs` as `DbRequest::Repl(repl_req) =>
//! DbResponse::Repl(self.handle_repl(session, repl_req).await)`.
//!
//! # Authorisation model
//!
//! Replication is a **privileged** operation: the calling session must hold
//! the `replicator` capability flag (task #621; or be a superuser). On top
//! of that, every repo
//! advertised in `Hello` / served by `Pull` is individually authorised via
//! `authorize_access(actor, store(db,repo), Read)` — repos the caller cannot
//! read are silently omitted from `Hello` (no existence leak) and rejected
//! with `denied_repo` on direct `Pull`.
//!
//! # Long-poll (§5.1 / §5.6)
//!
//! `Pull.wait_ms` requests a polite long-poll. An empty initial journal read
//! arms a shared per-repository visibility wake before the final re-read, then
//! waits for that wake, a coarse fallback, or the unchanged deadline. A bounded
//! completion-lag burst and minimum dwell limit wake-driven retries. This is
//! **not** a subscription — the only per-follower state is the follower's
//! journal hold, and writers are never blocked. The wait is bounded by
//! `~wait_ms`.

use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use tokio::sync::Notify;

#[cfg(test)]
tokio::task_local! {
    pub(crate) static FAIL_PULL_HEAD_READ: bool;
}

#[cfg(test)]
pub(crate) struct PullRetryHook {
    pub(crate) entered: Notify,
    pub(crate) release: Notify,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static PULL_RETRY_HOOK: Arc<PullRetryHook>;
}

use shamir_connect::server::session::Session;
use shamir_db::access::{Action, ResourcePath};
use shamir_db::engine::repo::{RepoInstance, SeedFollower};
use shamir_query_types::admin::CreatePublicationOp;
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::repl::{
    follower_of, seed_hold_of, ReplRepoInfo, ReplRequest, ReplResponse, CURRENT_REPL_PROTO_VER,
    REPL_CAP_IDENTITY_FENCE,
};
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireReplicatedEvent,
    ReplicatedRecordChange as WireRecordChange,
};
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_query_types::ReplicationServe;
use shamir_sync::replication::{LeaderStreamMetrics, ReplError};
use shamir_types::core::bounded_text::log_text;

use crate::replication::in_process::{
    MAX_PULL_EVENTS, PULL_FALLBACK_STEP, PULL_LAG_BURST, PULL_MIN_PARK_DWELL,
};
use crate::replication::source::{
    advertised_tables, authorized_publications, encode_pull_page, live_schema, pull_gap_range,
    pull_read_fault, PULL_EVENTS_BYTES,
};

use crate::db_handler::handler::{session_actor, ShamirDbHandler};

/// Pure decision: is the identity-capability fence REQUIRED for the repos
/// with these serve modes? Required iff ANY repo runs
/// `replication_serve = completed_reseed` — such a repo must never be served
/// to a follower that has not advertised [`REPL_CAP_IDENTITY_FENCE`]
/// (a legacy follower cannot hold a completed-reseed lineage).
fn fence_required(mut modes: impl Iterator<Item = ReplicationServe>) -> bool {
    modes.any(|mode| mode == ReplicationServe::CompletedReseed)
}

/// Does the request advertise the identity-fence capability?
fn advertises_identity_fence(capabilities: Option<&[String]>) -> bool {
    capabilities.is_some_and(|caps| caps.iter().any(|cap| cap == REPL_CAP_IDENTITY_FENCE))
}

/// Add the independent per-repository encoded lengths. This is a lower bound
/// on the final list, so exceeding the frame limit can fail early without
/// repeatedly serializing an ever-growing repository vector (O(n²)).
fn encoded_repo_lower_bound(info: &ReplRepoInfo) -> Result<usize, WireFaultCode> {
    encode_reply(info)
        .map(|bytes| bytes.len())
        .map_err(|_| WireFaultCode::Internal)
}

/// Outer response envelope size for the largest request id. It serializes as
/// `[ROLE_RESPONSE, u32::MAX, bin(response)]`; the frame cap excludes TCP's
/// four-byte length prefix. The boundary is checked against `to_msgpack()` in
/// the replication budget test to keep this accounting tied to the actual API.
fn response_envelope_frame_size(response_bytes: usize) -> Option<usize> {
    let response_bytes_u32 = u32::try_from(response_bytes).ok()?;
    let bin_header = if response_bytes_u32 <= u8::MAX as u32 {
        2usize
    } else if response_bytes_u32 <= u16::MAX as u32 {
        3
    } else {
        5
    };
    response_bytes.checked_add(7 + bin_header)
}

/// Encoded response frame-body size, including the numeric `DbResponse`
/// wrapper and outer response envelope. The largest request id makes this
/// safe for every request without allocating a second full-sized frame.
fn response_frame_size(response: &DbResponse) -> Option<usize> {
    let response_bytes = encode_reply(response).ok()?;
    response_envelope_frame_size(response_bytes.len())
}

/// Check and return the exact response that was measured. The production path
/// keeps ownership of the repository list and does not clone it for sizing.
pub(crate) fn checked_hello_response(
    leader_epoch: u64,
    repos: Vec<ReplRepoInfo>,
    max_frame_size: usize,
) -> Result<ReplResponse, WireFaultCode> {
    let response = DbResponse::Repl(ReplResponse::Hello {
        leader_epoch,
        repos,
    });
    let frame_size = response_frame_size(&response).ok_or(WireFaultCode::Internal)?;
    if frame_size > max_frame_size {
        return Err(WireFaultCode::ResultTooLarge);
    }
    match response {
        DbResponse::Repl(repl_response) => Ok(repl_response),
        _ => unreachable!("constructed a replication response"),
    }
}

impl ShamirDbHandler {
    /// Entry point for `DbRequest::Repl`. Enforces the capability gate, then
    /// dispatches to [`Self::handle_hello`] / [`Self::handle_pull`].
    pub(crate) async fn handle_repl(&self, session: &Session, req: ReplRequest) -> ReplResponse {
        // Capability gate — deny-by-default. Superuser bypasses (§5.4).
        //
        // Task #621: `replicator` is now an authoritative
        // `SessionPermissions::is_replicator` flag (mirrors `is_superuser`),
        // NOT a role string — the literal `"replicator"` string is reserved
        // at the directory write boundary (`FjallUserDirectory::update_roles`),
        // so `has_role("replicator")` would never match a real account.
        if !(session.permissions.is_superuser || session.permissions.is_replicator) {
            return ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code: WireFaultCode::AccessDenied,
            };
        }

        match req {
            ReplRequest::Hello {
                proto_ver,
                node_id: _,
                ref capabilities,
            } => {
                // Upper-bound reject only: a follower speaking a NEWER,
                // unrecognized protocol version is rejected; an OLDER (or
                // equal) follower is accepted. Full bidirectional
                // negotiation is unnecessary until a second protocol
                // version is actually introduced.
                if proto_ver > CURRENT_REPL_PROTO_VER {
                    return ReplResponse::Error {
                        leader_epoch: self.leader_epoch,
                        fault_code: WireFaultCode::UnsupportedOperation,
                    };
                }
                self.handle_hello(session, capabilities.as_deref()).await
            }
            ReplRequest::Pull {
                db,
                repo,
                from_version,
                limit,
                wait_ms,
                ref capabilities,
            } => {
                self.handle_pull(
                    session,
                    &db,
                    &repo,
                    from_version,
                    limit,
                    wait_ms,
                    capabilities.as_deref(),
                )
                .await
            }
        }
    }

    /// Gather the set of repos this leader can replicate to the caller.
    /// Repos the caller cannot read are omitted (no existence leak).
    async fn handle_hello(
        &self,
        session: &Session,
        capabilities: Option<&[String]>,
    ) -> ReplResponse {
        let actor = session_actor(session);
        let publications = match authorized_publications(&self.db, &actor).await {
            Ok(publications) => publications,
            Err(_) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::Internal,
                }
            }
        };
        // First pass — collect the authorized (db, repo, instance) candidates
        // so the capability fence can be evaluated BEFORE any payload work
        // (fail closed, before the hello is built).
        let mut candidates = Vec::new();
        for db_name in self.db.list_dbs() {
            let Some(db_instance) = self.db.get_db(&db_name) else {
                continue;
            };
            for repo_name in db_instance.list_repos() {
                let path = ResourcePath::store(&db_name, &repo_name);
                // Skip repos the caller cannot read — do NOT leak existence.
                if self
                    .db
                    .authorize_access(&actor, &path, Action::Read)
                    .await
                    .is_err()
                {
                    continue;
                }
                let Some(instance) = db_instance.get_repo(&repo_name) else {
                    continue;
                };
                candidates.push((db_name.clone(), repo_name, instance));
            }
        }

        // S5c-X 2c: a leader whose advertised repos run
        // `replication_serve = completed_reseed` refuses legacy followers
        // (no `identity_fence` capability) BEFORE building the payload.
        if fence_required(
            candidates
                .iter()
                .map(|(_, _, instance)| instance.durability_policy().replication_serve()),
        ) && !advertises_identity_fence(capabilities)
        {
            return ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code: WireFaultCode::UnsupportedOperation,
            };
        }

        let mut repos = Vec::new();
        let mut encoded_repo_bytes = 0usize;
        for (db_name, repo_name, instance) in &candidates {
            // A repository that cannot answer is left out: the others are
            // served, and its follower asks again.
            match self
                .repo_info(db_name, repo_name, instance, &publications)
                .await
            {
                Ok(Some(info)) => {
                    let candidate_bytes = match encoded_repo_lower_bound(&info) {
                        Ok(bytes) => bytes,
                        Err(fault_code) => {
                            return ReplResponse::Error {
                                leader_epoch: self.leader_epoch,
                                fault_code,
                            }
                        }
                    };
                    encoded_repo_bytes = encoded_repo_bytes.saturating_add(candidate_bytes);
                    // Independent encoded entries form a linear-time lower
                    // bound; full nested and envelope overhead is checked once.
                    if encoded_repo_bytes > shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT {
                        return ReplResponse::Error {
                            leader_epoch: self.leader_epoch,
                            fault_code: WireFaultCode::ResultTooLarge,
                        };
                    }
                    repos.push(info);
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        "replication: {db_name}/{repo_name} left out of Hello: {}",
                        log_text(&error)
                    );
                }
            }
        }

        match checked_hello_response(
            self.leader_epoch,
            repos,
            shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT,
        ) {
            Ok(response) => response,
            Err(fault_code) => ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code,
            },
        }
    }

    /// One repository's Hello entry; `None` when it is withheld.
    async fn repo_info(
        &self,
        db_name: &str,
        repo_name: &str,
        instance: &RepoInstance,
        publications: &[CreatePublicationOp],
    ) -> Result<Option<ReplRepoInfo>, ReplError> {
        let storage = |error: shamir_db::DbError| ReplError::Transport(error.to_string());
        // S5c-X 2e: a repo whose downstream subscription is `resync_required`
        // is excluded from advertisement — fail closed rather than serving a
        // lineage that is being reseeded.
        if self
            .db
            .has_resync_required_subscription_covering(db_name, repo_name)
            .await
            .map_err(storage)?
        {
            return Ok(None);
        }
        // Before `current_version`: see `ReplRepoInfo::tables`.
        let tables = advertised_tables(instance);
        let current_version = self
            .db
            .current_commit_version(db_name, repo_name)
            .await
            .unwrap_or(0);
        let identity = instance.repo_identity().await.map_err(storage)?;
        let gap = instance.certified_gap_interval().await.map_err(storage)?;
        let cut = instance.journal_cut_horizon().await.map_err(storage)?;
        let schema_digest = live_schema(&self.db, db_name, repo_name).await?;
        let settled_version = instance.consistent_version().await.map_err(storage)?;
        Ok(Some(ReplRepoInfo {
            tables,
            schema_digest: Some(schema_digest),
            settled_version: Some(settled_version),
            publications: publications.to_vec(),
            db: db_name.to_owned(),
            repo: repo_name.to_owned(),
            current_version,
            // Lowest version the journal still serves; 0 while it was never cut.
            journal_floor: if cut > 0 { cut.saturating_add(1) } else { 0 },
            repo_lineage_id: Some(identity.lineage_id),
            history_epoch: Some(identity.history_epoch),
            gap_first: gap.map(|(first, _)| first),
            gap_through: gap.map(|(_, through)| through),
        }))
    }

    /// Pull a batch of changelog events for one repo, with optional
    /// deadline-bounded long-poll.
    #[allow(clippy::too_many_arguments)] // the fields of one `ReplRequest::Pull`, not groupable further
    async fn handle_pull(
        &self,
        session: &Session,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        capabilities: Option<&[String]>,
    ) -> ReplResponse {
        let actor = session_actor(session);

        // Per-repo authorisation.
        let path = ResourcePath::store(db, repo);
        if self
            .db
            .authorize_access(&actor, &path, Action::Read)
            .await
            .is_err()
        {
            return ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code: WireFaultCode::AccessDenied,
            };
        }

        let Some(instance) = self.db.get_db(db).and_then(|db| db.get_repo(repo)) else {
            return ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code: WireFaultCode::AccessDenied,
            };
        };
        // The authorized, existing repo is now known; only now register its
        // leader-stream metrics so denied or unknown keys never enter the registry.
        let stream_metrics = LeaderStreamMetrics::new(db, repo);
        // Serve order (fail closed earliest-first): authorisation (denied_repo)
        // → unknown_repo → downstream_resync_required → legacy_follower_refused
        // → serve.
        // S5c-X 2e: refuse to serve a repo whose downstream subscription is
        // `resync_required` — the destination is being reseeded and must not
        // be treated as a healthy upstream.
        match self
            .db
            .has_resync_required_subscription_covering(db, repo)
            .await
        {
            Ok(true) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::ResyncRequired,
                };
            }
            Ok(false) => {}
            Err(_) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::Internal,
                };
            }
        }
        // S5c-X 2c: the target repo runs `completed_reseed` → the follower
        // must have advertised the identity-fence capability (on this same
        // request; the leader is stateless between requests).
        if fence_required(std::iter::once(
            instance.durability_policy().replication_serve(),
        )) && !advertises_identity_fence(capabilities)
        {
            return ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code: WireFaultCode::UnsupportedOperation,
            };
        }
        // A follower's first load keeps the journal it still needs in its own
        // hold, bound to the authenticated account (best-effort: a hold that
        // is not extended only expires sooner).
        let (follower_id, node_id) = follower_of(capabilities).unwrap_or_default();
        let follower = SeedFollower {
            user_id: session.user_id,
            user: session.username.clone(),
            follower_id: follower_id.to_owned(),
            node_id: node_id.to_owned(),
        };
        let tracked = instance
            .track_journal_hold(&follower, seed_hold_of(capabilities), from_version)
            .await;
        if let Err(error) = tracked {
            tracing::warn!(
                "replication: journal hold for {}/{} failed: {}",
                log_text(db),
                log_text(repo),
                log_text(&error)
            );
        }
        // Clamp limit to a non-zero floor so the journal read always has
        // room to return at least one event. A `limit == 0` request is
        // treated as "give me what you can" — we use 1 as the effective
        // floor. (The wire layer allows 0 as "no events requested"; we
        // interpret it as the minimum useful batch.)
        let effective_limit = limit.clamp(1, MAX_PULL_EVENTS) as usize;

        // First read — if we get events or the caller didn't ask to wait,
        // return immediately.
        let mut jr = match self
            .db
            .read_changelog_for_replication(db, repo, from_version, effective_limit)
            .await
        {
            Ok(Some(jr)) => jr,
            Ok(None) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::AccessDenied,
                };
            }
            Err(error) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: pull_read_fault(&error),
                };
            }
        };

        // Long-poll loop (§5.1): only when the first read was empty AND the
        // caller supplied a positive wait budget. Deadline-bounded so the
        // handler never hangs.
        if jr.0.is_empty() {
            if let Some(ms) = wait_ms.map(|ms| ms.min(30_000)) {
                if ms > 0 {
                    let deadline = Instant::now() + Duration::from_millis(u64::from(ms));
                    let Some(notify) = self.db.changelog_tail_notify(db, repo) else {
                        return ReplResponse::Error {
                            leader_epoch: self.leader_epoch,
                            fault_code: WireFaultCode::AccessDenied,
                        };
                    };
                    #[cfg(test)]
                    let guard = shamir_test_diag::FlakeGuard::with_watchdog(
                        "repl_idle_reads_bounded",
                        Duration::from_secs(5),
                    );
                    let mut wait_config = shamir_db::replication_wait::PullWaitConfig::new(
                        Arc::clone(&notify),
                        deadline,
                        PULL_MIN_PARK_DWELL,
                        PULL_FALLBACK_STEP,
                        &PULL_LAG_BURST,
                    );
                    #[cfg(test)]
                    let retry_hook = PULL_RETRY_HOOK.try_with(Arc::clone).ok();
                    loop {
                        match shamir_db::replication_wait::wait_page_step(
                            &mut wait_config,
                            || {
                                #[cfg(test)]
                                let retry_hook = retry_hook.clone();
                                async move {
                                    #[cfg(test)]
                                    if let Some(hook) = retry_hook {
                                        hook.entered.notify_one();
                                        hook.release.notified().await;
                                    }
                                    self.db
                                        .read_changelog_for_replication(
                                            db,
                                            repo,
                                            from_version,
                                            effective_limit,
                                        )
                                        .await
                                }
                            },
                            |page| page.as_ref().is_some_and(|page| page.0.is_empty()),
                        )
                        .await
                        {
                            Ok(shamir_db::replication_wait::PullWaitStep::Page(Some(page)))
                            | Ok(shamir_db::replication_wait::PullWaitStep::Deadline(Some(page))) =>
                            {
                                jr = page;
                                break;
                            }
                            Ok(shamir_db::replication_wait::PullWaitStep::Retry) => continue,
                            Ok(shamir_db::replication_wait::PullWaitStep::Page(None))
                            | Ok(shamir_db::replication_wait::PullWaitStep::Deadline(None)) => {
                                return ReplResponse::Error {
                                    leader_epoch: self.leader_epoch,
                                    fault_code: WireFaultCode::AccessDenied,
                                };
                            }
                            Err(error) => {
                                return ReplResponse::Error {
                                    leader_epoch: self.leader_epoch,
                                    fault_code: pull_read_fault(&error),
                                };
                            }
                        }
                    }
                    #[cfg(test)]
                    drop(guard);
                }
            }
        }

        // The events were read by name: a repository replaced meanwhile has
        // another dictionary, so serve nothing from it under this one.
        let still_served = self
            .db
            .get_db(db)
            .and_then(|db| db.get_repo(repo))
            .is_some_and(|live| Arc::ptr_eq(live.write_domain(), instance.write_domain()));
        let dictionary = match instance.dictionary_incarnation().await {
            Ok(dictionary) if still_served => dictionary,
            _ => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::Internal,
                };
            }
        };

        let wire_events: Vec<WireReplicatedEvent> =
            jr.0.iter()
                .map(|event| WireReplicatedEvent {
                    repo: event.event.repo.clone(),
                    commit_version: event.event.commit_version,
                    tx_id: event.event.tx_id,
                    actor: event.event.actor.clone(),
                    timestamp_ns: event.event.timestamp_ns,
                    changes: event
                        .event
                        .changes
                        .iter()
                        .map(|change| WireRecordChange {
                            table: change.table.clone(),
                            key: change.key.to_vec(),
                            op: match change.op {
                                shamir_db::engine::tx::ChangeOp::Put => WireChangeOp::Put,
                                shamir_db::engine::tx::ChangeOp::Delete => WireChangeOp::Delete,
                            },
                            value: change.value.as_ref().map(|value| value.to_vec()),
                            incarnation: event.event.incarnation_of(&change.table),
                        })
                        .collect(),
                    field_bindings: event.field_bindings.clone(),
                    dictionary: Some(dictionary),
                })
                .collect();
        let events_bytes = match encode_pull_page(&wire_events, PULL_EVENTS_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::ResultTooLarge,
                };
            }
            Err(_) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::Internal,
                };
            }
        };

        let metadata = async {
            #[cfg(test)]
            let current_version = if FAIL_PULL_HEAD_READ.try_with(|fail| *fail).unwrap_or(false) {
                Err(shamir_db::DbError::Internal(
                    "injected Pull head read failure".into(),
                ))
            } else {
                instance.current_commit_version().await
            };
            #[cfg(not(test))]
            let current_version = instance.current_commit_version().await;
            let current_version = current_version?;
            let identity = instance.repo_identity().await?;
            let certified = instance.certified_gap_interval().await?;
            let cut = instance.journal_cut_horizon().await?;
            let gap = pull_gap_range(certified, jr.1, cut, from_version);
            Ok::<_, shamir_db::DbError>((current_version, identity, gap))
        }
        .await;
        let (current_version, identity, gap) = match metadata {
            Ok(metadata) => metadata,
            Err(_) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::Internal,
                };
            }
        };

        let schema_digest = match live_schema(&self.db, db, repo).await {
            Ok(digest) => digest,
            Err(_) => {
                return ReplResponse::Error {
                    leader_epoch: self.leader_epoch,
                    fault_code: WireFaultCode::Internal,
                }
            }
        };
        if self.db.read_quarantine_reason(db, repo).is_some() {
            return ReplResponse::Error {
                leader_epoch: self.leader_epoch,
                fault_code: WireFaultCode::ReplicationDestinationQuarantined,
            };
        }
        // The reported bookmark is durable progress, not the last event in this
        // response. The first reported bookmark establishes a baseline; only later
        // advances update the receipt observation timestamp.
        stream_metrics.observe_pull(current_version, from_version.saturating_sub(1));
        ReplResponse::Pull {
            schema_digest: Some(schema_digest),
            leader_epoch: self.leader_epoch,
            events: events_bytes,
            repo_lineage_id: Some(identity.lineage_id),
            history_epoch: Some(identity.history_epoch),
            gap_first: gap.0,
            gap_through: gap.1,
            gap_at: jr.1,
            current_version,
        }
    }
}

#[cfg(test)]
mod fence_required_tests {
    use super::*;

    /// No advertised repos at all → nothing to fence.
    #[test]
    fn empty_modes_do_not_require_fencing() {
        assert!(!fence_required(std::iter::empty()));
    }

    /// Default durable (or push/both-mode) repos never demand the fence.
    #[test]
    fn durable_only_does_not_require_fencing() {
        assert!(!fence_required(
            [ReplicationServe::Durable, ReplicationServe::Durable,].into_iter()
        ));
    }

    /// Any `completed_reseed` repo among the advertised set demands the
    /// fence — fail closed even if other repos are durable.
    #[test]
    fn any_completed_reseed_requires_fencing() {
        assert!(fence_required(
            [ReplicationServe::Durable, ReplicationServe::CompletedReseed].into_iter()
        ));
        assert!(fence_required(std::iter::once(
            ReplicationServe::CompletedReseed
        )));
    }
}
