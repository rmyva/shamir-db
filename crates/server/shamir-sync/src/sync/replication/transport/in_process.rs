//! R1-c — in-process [`ReplSource`] for tests.
//!
//! Wraps the leader's `Arc<ShamirDb>` and builds [`ReplResponse`]s directly
//! from the durable journal (`read_changelog_from_journal` +
//! `current_commit_version`), bypassing the wire + SCRAM + authorisation
//! stack entirely. This is what the engine / loop tests use: it exercises
//! the real journal-read path and the real follower apply path, without the
//! network.
//!
//! The leader epoch is a configurable field (default `1`); tests that need
//! epoch-fencing regressions mutate it via [`InProcessReplSource::set_epoch`].
//!
//! `hello` advertises durable identity and certified intervals for every repo.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::engine::repo::SeedFollower;
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::repl::{ReplRepoInfo, ReplResponse};
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireReplicatedEvent,
    ReplicatedRecordChange as WireRecordChange,
};
use shamir_query_types::wire::WireFaultCode;
use tokio::sync::Mutex;

#[cfg(test)]
use tokio::sync::Notify;

#[cfg(test)]
pub(crate) struct PullRetryHook {
    pub(crate) entered: Notify,
    pub(crate) release: Notify,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static FAIL_PULL_HEAD_READ: bool;
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static PULL_RETRY_HOOK: Arc<PullRetryHook>;
}

#[cfg(test)]
async fn pause_before_retry_page() {
    if let Ok(hook) = PULL_RETRY_HOOK.try_with(Arc::clone) {
        hook.entered.notify_one();
        hook.release.notified().await;
    }
}

use super::source::{PullClaim, ReplSource};
use crate::replication::{error::ReplError, LeaderStreamMetrics};
pub const MAX_PULL_EVENTS: u32 = 1024;
pub const PULL_MIN_PARK_DWELL: std::time::Duration = std::time::Duration::from_millis(50);
pub const PULL_FALLBACK_STEP: std::time::Duration = std::time::Duration::from_secs(1);
pub const PULL_LAG_BURST: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(5),
    std::time::Duration::from_millis(10),
    std::time::Duration::from_millis(20),
];

/// In-process [`ReplSource`] backed directly by a leader `Arc<ShamirDb>`.
///
/// `pull` reuses `ShamirDb::read_changelog_from_journal` (the same code the
/// wire-side `handle_pull` uses), encodes the events with `rmp_serde`, and
/// stamps the configured `leader_epoch` on every reply. `hello` returns the
/// configured epoch so the loop can seed its max-seen tracker.
///
/// The internal `epoch` is an `AtomicU64` so a test thread can mutate it
/// (to simulate a regressing leader) without taking a lock that the loop
/// task would contend on.
pub struct InProcessReplSource {
    leader: ShamirDb,
    epoch: AtomicU64,
    /// Serialises `pull` calls — the underlying journal read takes `&self`
    /// but we want deterministic ordering in tests with multiple concurrent
    /// pullers (none today, but cheap insurance).
    _pull_lock: Mutex<()>,
}

impl InProcessReplSource {
    /// Wrap a leader `ShamirDb` with `leader_epoch = 1`.
    pub fn new(leader: ShamirDb) -> Self {
        Self::with_epoch(leader, 1)
    }

    /// Wrap a leader `ShamirDb` with a custom starting `leader_epoch`.
    pub fn with_epoch(leader: ShamirDb, epoch: u64) -> Self {
        Self {
            leader,
            epoch: AtomicU64::new(epoch),
            _pull_lock: Mutex::new(()),
        }
    }

    /// Current configured leader epoch (read atomically).
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Set the leader epoch (used by tests to simulate a regression or a
    /// bump).
    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.store(epoch, Ordering::Release);
    }
}

#[async_trait]
impl ReplSource for InProcessReplSource {
    async fn pull_as(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        claim: PullClaim<'_>,
    ) -> Result<ReplResponse, ReplError> {
        if let Some(instance) = self.leader.get_db(db).and_then(|db| db.get_repo(repo)) {
            // No session here: every in-process follower shares one account.
            let follower = SeedFollower {
                user_id: [0; 16],
                user: "in-process".to_owned(),
                follower_id: claim.follower_id.to_owned(),
                node_id: claim.node_id.to_owned(),
            };
            let tracked = instance
                .track_journal_hold(&follower, claim.seed_hold, from_version)
                .await;
            if let Err(error) = tracked {
                tracing::warn!("replication: journal hold for {db}/{repo} failed: {error}");
            }
        }
        self.pull(db, repo, from_version, limit, wait_ms).await
    }

    async fn hello(&self, _node_id: &str) -> Result<ReplResponse, ReplError> {
        let mut repos = Vec::new();
        for db in self.leader.list_dbs() {
            let Some(database) = self.leader.get_db(&db) else {
                continue;
            };
            for repo in database.list_repos() {
                let Some(instance) = database.get_repo(&repo) else {
                    continue;
                };
                if self
                    .leader
                    .has_resync_required_subscription_covering(&db, &repo)
                    .await
                    .map_err(|error| ReplError::Transport(error.to_string()))?
                {
                    return Ok(ReplResponse::Error {
                        leader_epoch: self.epoch(),
                        fault_code: WireFaultCode::Validation,
                    });
                }
                let identity = instance
                    .repo_identity()
                    .await
                    .map_err(|e| ReplError::Transport(e.to_string()))?;
                let gap = instance
                    .certified_gap_interval()
                    .await
                    .map_err(|e| ReplError::Transport(e.to_string()))?;
                let cut = instance
                    .journal_cut_horizon()
                    .await
                    .map_err(|e| ReplError::Transport(e.to_string()))?;
                // As the wire handler: a repository that cannot answer is left out.
                let Ok(schema_digest) =
                    super::source::seed::fence::live_schema(&self.leader, &db, &repo).await
                else {
                    continue;
                };
                // Before `current_version`: see `ReplRepoInfo::tables`.
                let tables = super::source::advertised_tables(&instance);
                repos.push(ReplRepoInfo {
                    tables,
                    schema_digest: Some(schema_digest),
                    settled_version: Some(
                        instance
                            .consistent_version()
                            .await
                            .map_err(|e| ReplError::Transport(e.to_string()))?,
                    ),
                    publications: super::source::seed::fence::publications(&self.leader).await?,
                    db: db.clone(),
                    repo,
                    current_version: instance
                        .current_commit_version()
                        .await
                        .map_err(|e| ReplError::Transport(e.to_string()))?,
                    journal_floor: if cut > 0 { cut.saturating_add(1) } else { 0 },
                    repo_lineage_id: Some(identity.lineage_id),
                    history_epoch: Some(identity.history_epoch),
                    gap_first: gap.map(|(first, _)| first),
                    gap_through: gap.map(|(_, through)| through),
                });
            }
        }
        Ok(ReplResponse::Hello {
            leader_epoch: self.epoch(),
            repos,
        })
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let _guard = self._pull_lock.lock().await;

        let Some(instance) = self.leader.get_db(db).and_then(|db| db.get_repo(repo)) else {
            return Ok(ReplResponse::Error {
                leader_epoch: self.epoch(),
                fault_code: WireFaultCode::AccessDenied,
            });
        };
        // Resolve once after confirming the repo exists; all later updates use
        // this handle rather than looking up the key again.
        let stream_metrics = LeaderStreamMetrics::new(db, repo);
        // S5c-X PR8b: refuse to serve a quarantined repo — the same
        // serve-entry refusal the wire handler performs via
        // `has_resync_required_subscription_covering`.
        if self.leader.read_quarantine_reason(db, repo).is_some() {
            return Ok(ReplResponse::Error {
                leader_epoch: self.epoch(),
                fault_code: WireFaultCode::Validation,
            });
        }
        // Reuse the same journal-read path as the wire handler.
        // Effective limit floor of 1, mirroring `handle_pull`.
        let effective_limit = limit.clamp(1, MAX_PULL_EVENTS) as usize;
        let mut jr = match self
            .leader
            .read_changelog_for_replication(db, repo, from_version, effective_limit)
            .await
        {
            Ok(Some(jr)) => jr,
            Ok(None) => {
                return Ok(ReplResponse::Error {
                    leader_epoch: self.epoch(),
                    fault_code: WireFaultCode::AccessDenied,
                });
            }
            Err(error) => {
                return Ok(ReplResponse::Error {
                    leader_epoch: self.epoch(),
                    fault_code: if matches!(error, shamir_db::DbError::ResyncRequired { .. }) {
                        WireFaultCode::Validation
                    } else {
                        WireFaultCode::Internal
                    },
                });
            }
        };

        // Optional long-poll: if the first read was empty and the caller
        // supplied a positive wait budget, poll until events land or the
        // budget expires. Mirrors `handle_pull`'s behaviour.
        if jr.0.is_empty() {
            if let Some(ms) = wait_ms.map(|ms| ms.min(30_000)) {
                if ms > 0 {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(u64::from(ms));
                    let Some(notify) = self.leader.changelog_tail_notify(db, repo) else {
                        return Ok(ReplResponse::Error {
                            leader_epoch: self.epoch(),
                            fault_code: WireFaultCode::AccessDenied,
                        });
                    };
                    let mut wait_config = shamir_db::replication_wait::PullWaitConfig::new(
                        Arc::clone(&notify),
                        deadline,
                        PULL_MIN_PARK_DWELL,
                        PULL_FALLBACK_STEP,
                        &PULL_LAG_BURST,
                    );
                    #[cfg(test)]
                    let mut retry = false;
                    loop {
                        match shamir_db::replication_wait::wait_page_step(
                            &mut wait_config,
                            || {
                                // Copied out before the async block so the future owns it.
                                #[cfg(test)]
                                let pause = std::mem::replace(&mut retry, true);
                                async move {
                                    #[cfg(test)]
                                    if pause {
                                        pause_before_retry_page().await;
                                    }
                                    self.leader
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
                                return Ok(ReplResponse::Error {
                                    leader_epoch: self.epoch(),
                                    fault_code: WireFaultCode::AccessDenied,
                                });
                            }
                            Err(error) => {
                                return Ok(ReplResponse::Error {
                                    leader_epoch: self.epoch(),
                                    fault_code: if matches!(
                                        error,
                                        shamir_db::DbError::ResyncRequired { .. }
                                    ) {
                                        WireFaultCode::Validation
                                    } else {
                                        WireFaultCode::Internal
                                    },
                                })
                            }
                        }
                    }
                    if self.leader.read_quarantine_reason(db, repo).is_some() {
                        return Ok(ReplResponse::Error {
                            leader_epoch: self.epoch(),
                            fault_code: WireFaultCode::Validation,
                        });
                    }
                }
            }
        }

        // Mirrors `handle_pull`: the events belong to this instance's dictionary.
        let still_served = self
            .leader
            .get_db(db)
            .and_then(|db| db.get_repo(repo))
            .is_some_and(|live| Arc::ptr_eq(live.write_domain(), instance.write_domain()));
        let dictionary = match instance.dictionary_incarnation().await {
            Ok(dictionary) if still_served => Some(dictionary),
            _ => {
                return Ok(ReplResponse::Error {
                    leader_epoch: self.epoch(),
                    fault_code: WireFaultCode::Internal,
                });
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
                    dictionary,
                })
                .collect();
        let events_bytes = wire_encode(&wire_events)
            .map_err(|error| ReplError::Transport(format!("encode events: {error}")))?;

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
            let gap = instance.certified_gap_interval().await?;
            Ok::<_, shamir_db::DbError>((current_version, identity, gap))
        }
        .await;
        let (current_version, identity, gap) = match metadata {
            Ok(metadata) => metadata,
            Err(_) => {
                return Ok(ReplResponse::Error {
                    leader_epoch: self.epoch(),
                    fault_code: WireFaultCode::Internal,
                });
            }
        };

        let schema_digest = super::source::seed::fence::live_schema(&self.leader, db, repo).await?;
        if self.leader.read_quarantine_reason(db, repo).is_some() {
            return Ok(ReplResponse::Error {
                leader_epoch: self.epoch(),
                fault_code: WireFaultCode::Validation,
            });
        }

        // Mark only a successful Pull; the reported bookmark is the request's
        // durable progress, not the final event in this returned page.
        stream_metrics.observe_pull(current_version, from_version.saturating_sub(1));
        Ok(ReplResponse::Pull {
            leader_epoch: self.epoch(),
            schema_digest: Some(schema_digest),
            events: events_bytes,
            repo_lineage_id: Some(identity.lineage_id),
            history_epoch: Some(identity.history_epoch),
            gap_first: gap.map(|(first, _)| first),
            gap_through: gap.map(|(_, through)| through),
            gap_at: jr.1,
            current_version,
        })
    }
}
