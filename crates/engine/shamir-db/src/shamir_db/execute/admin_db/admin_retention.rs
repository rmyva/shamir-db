//! Admin handlers: SetRetention, PurgeHistory, ChangesSince, and the journal
//! holds that keep WAL retention off a replica's first load.

use crate::access::{Action, Actor, ResourcePath};
use crate::engine::repo::{RepoInstance, SeedFollower, SeedHold};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::{QueryRecord, QueryResult};
use crate::types::value::QueryValue;
use shamir_query_types::admin::types::ChangeOpKind;
use shamir_query_types::admin::{CancelJournalHoldOp, ChangesSinceResponse, ListJournalHoldsOp};
use shamir_tx::changefeed::{ChangeOp, ChangelogEvent, RecordChange};
use shamir_types::mpack;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, apply_table_retention, db_error_to_batch, resolve_table_mvcc};
use super::scope_pin::NameHeld;
use crate::shamir_db::execute::skip_read_quarantine_for_test;

#[cfg(test)]
#[derive(Default)]
pub(super) struct ChangesSincePause {
    pub(super) after_visibility: tokio::sync::Notify,
    pub(super) continue_journal: tokio::sync::Notify,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static CHANGES_SINCE_PAUSE: std::sync::Arc<ChangesSincePause>;
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static FAIL_PURGE_DRAIN: ();
}

impl ShamirAdminExecutor {
    /// `list_journal_holds`. One record: the repository and one row per hold,
    /// `[id, account, follower_id, node_id, floor, expires_in_secs]`, with
    /// nils for an export's hold.
    pub(super) async fn handle_list_journal_holds(
        &self,
        op: &ListJournalHoldsOp,
    ) -> Result<QueryResult, BatchError> {
        let instance = self.journal_hold_repo(&op.list_journal_holds)?;
        let holds = instance.journal_holds().await.map_err(db_error_to_batch)?;
        let now_ms = SeedHold::now_ms();
        let rows = holds
            .iter()
            .map(|hold| journal_hold_row(hold, now_ms))
            .collect();
        admin_result(mpack!({
            "repo": @(QueryValue::Str(op.list_journal_holds.clone())),
            "journal_holds": @(QueryValue::List(rows)),
        }))
    }

    /// `cancel_journal_hold`, reported to the audit observer.
    pub(super) async fn handle_cancel_journal_hold(
        &self,
        op: &CancelJournalHoldOp,
    ) -> Result<QueryResult, BatchError> {
        let instance = self.journal_hold_repo(&op.repo)?;
        let hold = instance
            .cancel_journal_hold(&op.cancel_journal_hold)
            .await
            .map_err(db_error_to_batch)?
            .ok_or_else(|| BatchError::QueryError {
                alias: String::new(),
                message: "no journal hold in force has this id".to_string(),
                code: Some("not_found".to_string()),
            })?;
        if let Some(observer) = &self.repo_admin_observer {
            observer.journal_hold_cancelled(&self.db_name, &op.repo, &hold);
        }
        admin_result(mpack!({
            "cancel_journal_hold": @(QueryValue::Str(hold.id)),
            "repo": @(QueryValue::Str(op.repo.clone())),
            "ok": true,
        }))
    }

    /// The repository of a journal-hold request; superuser only.
    fn journal_hold_repo(&self, repo: &str) -> Result<RepoInstance, BatchError> {
        if !matches!(self.actor, Actor::System | Actor::Admin(_)) {
            return Err(BatchError::QueryError {
                alias: String::new(),
                message: "journal holds require administrator authority".to_string(),
                code: Some("access_denied".to_string()),
            });
        }
        self.live_repo(repo).ok_or_else(|| BatchError::QueryError {
            alias: String::new(),
            message: format!("unknown repository '{repo}'"),
            code: Some("unknown_repo".to_string()),
        })
    }

    // T3: change a live table's history-retention policy on the fly.
    pub(super) async fn handle_set_retention(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::SetRetention(op) = batch_op else {
            unreachable!("handle_set_retention called with non-SetRetention op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.set_retention);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.set_retention.clone(),
                ),
                Action::Manage,
            )
            .await
            .map_err(err_access)?;
        op.retention.validate().map_err(err)?;
        let policy = crate::engine::repo::to_mvcc_retention(&op.retention);
        apply_table_retention(
            &self.shamir,
            &self.db_name,
            &op.repo,
            &op.set_retention,
            policy,
            &held,
        )
        .await?;
        Ok(admin_result(mpack!({
            "set_retention": @(QueryValue::Str(op.set_retention.clone())),
            "repo": @(QueryValue::Str(op.repo.clone())),
            "ok": true,
        })))?
    }

    // T4-purge: imperative one-shot history purge by a time
    // predicate. Mirrors SetRetention's table-scoped auth +
    // per_table_mvcc lookup, then resolves the cutoff against
    // the MvccStore's OWN clock (so OlderThanAge is
    // deterministic under set_test_now) and calls
    // purge_below_ts. Sacred MVCC invariants (snapshot floor,
    // anchor, unknown-ts-kept) are enforced inside the store.
    pub(super) async fn handle_purge_history(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::PurgeHistory(op) = batch_op else {
            unreachable!("handle_purge_history called with non-PurgeHistory op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.purge_history);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.purge_history.clone(),
                ),
                Action::Manage,
            )
            .await
            .map_err(err_access)?;
        let mvcc =
            resolve_table_mvcc(&self.shamir, &self.db_name, &op.repo, &op.purge_history).await?;
        held.require(self.live_repo(&op.repo), &op.purge_history)?;

        // D2 P1d-2b: drain the repo's inflight WAL tail into `history` BEFORE
        // purging. Post-cutover, freshly-committed versions live in the
        // in-memory overlay until the background drainer lands them in history;
        // a purge that scanned history first would miss (and so fail to
        // reclaim, or mis-resolve the ts cutoff against) the undrained tail.
        // `drain_all` is the authoritative warm-drain (= generalized recovery)
        // and is idempotent / cheap when already caught up.
        let repo = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| db.get_repo(&op.repo))
            .ok_or_else(|| err("repository unavailable during purge".to_string()))?;
        // #2613: capture the journal's commit high water (settled commits and
        // orphans alike) BEFORE the drain, then require the drain to have
        // carried it into history: a purge may only reclaim what is already
        // durable, otherwise a failed or lagging transfer would purge above
        // what the journal replay still owes readers. Fail closed.
        let gate = repo
            .tx_gate()
            .await
            .map_err(|_| err("purge refused: commit gate unavailable".to_string()))?;
        let target = gate.last_committed().max(gate.orphan_max());
        // A purge whose log transfer fails must not report success — the
        // undrained tail would survive the purge. Fail closed.
        let drained = repo
            .drainer()
            .drain_all_detached(repo.core().clone(), None)
            .await;
        #[cfg(test)]
        let drained = if FAIL_PURGE_DRAIN.try_with(|_| ()).is_ok() {
            Err(shamir_storage::error::DbError::Internal(
                "injected drain failure".into(),
            ))
        } else {
            drained
        };
        if drained.is_err() || gate.durable_watermark() < target {
            return Err(err(
                "purge refused: journal tail drain failed, history is incomplete".to_string(),
            ));
        }
        // #2628: record the captured high water as the table's purge-through
        // marker BEFORE any version is removed, so a subscriber without full
        // rights replaying at or below it is sent a gap instead of the purged
        // rows' journal events. No resample: the marker, the durability check
        // and the reclamation ceiling all use the same captured `target`, so
        // a commit landing later is never reclaimed above the marker. A purge
        // that then fails leaves the marker conservative (a wider gap), never
        // a leak; a marker that cannot be written fails the purge.
        let high_water = target;
        mvcc.record_purge_through(high_water)
            .await
            .map_err(|_| err("purge refused: purge marker could not be recorded".to_string()))?;

        // Resolve the cutoff from the scope. OlderThan is an
        // absolute epoch-millis; OlderThanAge is subtracted
        // from the store's clock so tests freeze the clock via
        // set_test_now and get a deterministic cutoff.
        let cutoff = match op.scope {
            crate::query::admin::PurgeScope::OlderThan { timestamp } => timestamp,
            crate::query::admin::PurgeScope::OlderThanAge { age_secs } => mvcc
                .clock_millis()
                .saturating_sub(age_secs.saturating_mul(1000)),
        };
        // The same captured high water gates both the marker and the
        // reclamation: nothing above it is removed, so a commit that
        // lands between marker write and removal is never reclaimed above
        // the marker (#2628).
        let purged = mvcc
            .purge_below_ts_through(cutoff, high_water)
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "purge_history": @(QueryValue::Str(op.purge_history.clone())),
            "repo": @(QueryValue::Str(op.repo.clone())),
            "purged": @(QueryValue::Int(purged as i64)),
        })))?
    }

    // T4-changes-since: one-shot "changes since version V" journal
    // read. A read-style admin op: authorizes Action::Read on the
    // repo (Store) resource, then range-reads the durable changelog
    // journal for events with commit_version strictly greater than
    // the client's cursor, and surfaces the CF-1 `gap_at` re-sync
    // marker. Read-only — no live push, no journal-write change.
    pub(super) async fn handle_changes_since(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::ChangesSince(op) = batch_op else {
            unreachable!("handle_changes_since called with non-ChangesSince op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.repo.clone()),
                Action::Read,
            )
            .await
            .map_err(err_access)?;
        // cursor + 1: read_from returns events with commit_version >=
        // from_version, and the contract is "strictly after the cursor".
        let from_version = op
            .changes_since
            .checked_add(1)
            .ok_or_else(|| err("changes_since cursor overflow".to_string()))?;
        let limit = op.limit.unwrap_or(1000) as usize;
        // One repo handle anchors all three observations. Resolving the
        // journal again by name could cross a drop/recreate boundary between
        // the visibility sample and identity read (especially without scopes).
        let db = self.shamir.get_db(&self.db_name);
        let repo = db.as_ref().and_then(|db| self.pinned.resolve(db, &op.repo));
        let Some(repo) = repo else {
            return Err(err(format!(
                "Repository '{}.{}' not found",
                self.db_name, op.repo
            )));
        };
        let visible_through = super::visibility_sample::changes_since_visible_through(Some(&repo));
        #[cfg(test)]
        if let Ok(pause) = CHANGES_SINCE_PAUSE.try_with(std::sync::Arc::clone) {
            pause.after_visibility.notify_one();
            pause.continue_journal.notified().await;
        }
        // Use the same replication journal path as Pull: durable mode clamps
        // to R, while `completed_reseed` retains its explicitly armed policy.
        if !skip_read_quarantine_for_test() {
            if let Some(reason) = self.shamir.quarantined_read_reason(&self.db_name, &op.repo) {
                return Err(BatchError::query_coded(
                    "",
                    "resync_required",
                    format!(
                        "repository {}/{} is quarantined: {}",
                        self.db_name, op.repo, reason
                    ),
                ));
            }
        }
        let (events, gap_at) = repo
            .read_changelog_for_replication(from_version, limit)
            .await
            .map_err(|error| match error {
                shamir_storage::error::DbError::ResyncRequired(info) => BatchError::query_coded(
                    "",
                    "resync_required",
                    format!(
                        "repository {}/{} is quarantined: {}",
                        info.db, info.repo, info.reason
                    ),
                ),
                other => err(format!(
                    "changes_since read refused for '{}.{}': {other}",
                    self.db_name, op.repo
                )),
            })?;
        let identity = repo
            .repo_identity()
            .await
            .map_err(|error| err(error.to_string()))?;
        let lineage_id = Some(hex_lineage(&identity.lineage_id));
        let history_epoch = Some(identity.history_epoch);
        // Pull rechecks after its page read because quarantine can be installed
        // while the recoverability clamp waits.
        if !skip_read_quarantine_for_test() {
            if let Some(reason) = self.shamir.quarantined_read_reason(&self.db_name, &op.repo) {
                return Err(BatchError::query_coded(
                    "",
                    "resync_required",
                    format!(
                        "repository {}/{} is quarantined: {}",
                        self.db_name, op.repo, reason
                    ),
                ));
            }
        }
        // The page, visibility sample and identity all came from the selected
        // repository handle. Retain the scoped replacement fence.
        self.pinned.require_live(db.as_ref(), &op.repo)?;
        let response = ChangesSinceResponse::new(
            op.changes_since,
            events
                .iter()
                .map(|event| changes_event_from_source(&event.event, op.incarnations))
                .collect(),
            gap_at,
            visible_through,
            lineage_id,
            history_epoch,
        );
        Ok(
            QueryResult::default().with_records(vec![QueryRecord::TypedReply(Box::new(
                shamir_query_types::read::TypedReplyDto::ChangesSinceResponse(response),
            ))]),
        )
    }
}

fn hex_lineage(lineage: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(32);
    for &byte in lineage {
        encoded.push(char::from(HEX[(byte >> 4) as usize]));
        encoded.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    encoded
}

fn changes_event_from_source(
    event: &ChangelogEvent,
    incarnations: bool,
) -> shamir_query_types::admin::ChangesSinceEvent {
    shamir_query_types::admin::ChangesSinceEvent {
        repo: event.repo.clone(),
        commit_version: event.commit_version,
        tx_id: event.tx_id,
        actor: event.actor.clone(),
        timestamp_ns: event.timestamp_ns,
        changes: event
            .changes
            .iter()
            .map(|change| {
                let written = event.incarnation_of(&change.table);
                change_from_source(change, written.filter(|_| incarnations))
            })
            .collect(),
    }
}

fn change_from_source(
    change: &RecordChange,
    incarnation: Option<[u8; 16]>,
) -> shamir_query_types::admin::ChangesSinceRecordChange {
    shamir_query_types::admin::ChangesSinceRecordChange {
        table: change.table.clone(),
        key: change.key.to_vec(),
        op: match change.op {
            ChangeOp::Put => ChangeOpKind::Put,
            ChangeOp::Delete => ChangeOpKind::Delete,
        },
        value: change.value.as_ref().map(|value| value.to_vec()),
        incarnation,
    }
}

fn journal_hold_row(hold: &SeedHold, now_ms: u64) -> QueryValue {
    let follower = |field: fn(&SeedFollower) -> &str| {
        hold.follower.as_ref().map_or(QueryValue::Null, |follower| {
            QueryValue::Str(field(follower).to_owned())
        })
    };
    QueryValue::List(vec![
        QueryValue::Str(hold.id.clone()),
        follower(|f| &f.user),
        follower(|f| &f.follower_id),
        follower(|f| &f.node_id),
        QueryValue::from(hold.floor),
        QueryValue::from(hold.expires_at_ms.saturating_sub(now_ms) / 1000),
    ])
}
