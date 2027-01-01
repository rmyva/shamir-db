//! One follower loop's Hello: the identity fence and the table listing.
//!
//! Only a proven difference (identity, history epoch, seed schema, a regressed
//! leader epoch, a listing without identity) ends the loop. A presented key
//! proves nothing. Every other failure
//! is asked again:
//!
//! | Hello outcome                    | class                             |
//! |----------------------------------|-----------------------------------|
//! | `ReplError::Transport`            | retried                           |
//! | `ReplError::UpstreamKeyMismatch`   | retried; shown in status at once  |
//! | `ReplResponse::Error(ResultTooLarge)` | retried; session stays open    |
//! | `ReplError::ReplyTooLarge`         | retried; session stays open       |
//! | other error reply code             | retried; no pull before a Hello  |
//! | reply that omits the repository     | retried; no pull before a Hello  |
//! | error reply with an older epoch     | terminal (`StaleLeaderEpoch`)    |
//!
//! The codes a leader sends are `AccessDenied` (the `replicator` capability is
//! not granted), `Internal`, `Validation` and `UnsupportedOperation` (the
//! follower speaks a newer protocol than the leader); any of them can end
//! without this follower being reseeded.

use std::sync::Arc;
use std::time::Duration;

use shamir_db::engine::db_instance::logical_export::MaintenanceGate;
use shamir_db::engine::repo::SeedReceipt;
use shamir_db::storage::types::Store;
use shamir_db::ShamirDb;
use shamir_query_types::wire::repl::ReplResponse;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::checks;
use super::followed_tables::FollowedTables;
use super::trusted_tables::TrustedTables;
use crate::replication::error::ReplError;
use crate::replication::source;
use crate::replication::source::seed::terminal::{note_swallowed_failure, report_note, KEY_NOTE};
use crate::replication::source::{leader_epoch_of, ReplSource};

const RETRY_BASE: Duration = Duration::from_millis(200);
const RETRY_CAP: Duration = Duration::from_secs(30);

pub(crate) struct Greeting<'a> {
    pub(crate) db: &'a ShamirDb,
    pub(crate) db_name: &'a str,
    pub(crate) repo_name: &'a str,
    pub(crate) node_id: &'a str,
    pub(crate) source: &'a dyn ReplSource,
    pub(crate) receipt: Option<&'a SeedReceipt>,
    /// Test seam: the store the identity fence uses instead of the repository's.
    pub(crate) info_override: Option<&'a Arc<dyn Store>>,
    pub(crate) identity_fence: bool,
    /// A Hello has been accepted.
    pub(crate) accepted: bool,
    /// The journal floor the last accepted Hello gave for this repository.
    pub(crate) journal_floor: u64,
    /// Nothing is pulled until a Hello is accepted.
    pub(crate) required: bool,
    /// [`ReplSource::sessions_lost`] when the last Hello was sent.
    pub(crate) session: u64,
    /// Hellos failed since the last accepted one, and why the last one did.
    pub(crate) failures: usize,
    pub(crate) failure: String,
    /// The status has been told about the failing Hello.
    pub(crate) reported: bool,
    /// The note about the key the last Hello was refused for.
    pub(crate) key_mismatch: Option<String>,
    /// The note of that kind the status has.
    pub(crate) key_reported: Option<String>,
    /// Earliest next Hello while pulls go on without one.
    pub(crate) retry_at: Option<Instant>,
    /// The accepted Hello's listing, until it is recorded.
    pub(crate) followed: Option<FollowedTables>,
    pub(crate) trust: TrustedTables,
}

impl Greeting<'_> {
    /// A lost session needs a new Hello before the next pull.
    pub(crate) fn observe_session(&mut self) {
        if self.source.sessions_lost() != self.session {
            self.accepted = false;
            self.required = true;
        }
    }

    /// Nothing is pulled until the leader has been greeted again.
    pub(crate) fn ask_again(&mut self) {
        self.accepted = false;
        self.required = true;
    }

    /// Whether a Hello is to be sent now. An optional one waits out its
    /// back-off and for a pull to show that the upstream answers.
    pub(crate) fn due(&self, upstream_answers: bool) -> bool {
        !self.accepted
            && (self.required
                || (upstream_answers && self.retry_at.is_none_or(|at| Instant::now() >= at)))
    }

    /// Sends one Hello and takes what it says into `max_seen_epoch` and this
    /// greeting. A passing failure leaves `accepted` false; a proven difference
    /// is returned and ends the loop.
    pub(crate) async fn ask(
        &mut self,
        max_seen_epoch: &mut u64,
        cancel: &CancellationToken,
    ) -> Result<(), ReplError> {
        self.session = self.source.sessions_lost();
        // Cancellation-aware: a stop must not wait for a slow or silent upstream
        // (the production request timeout is 35 s).
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            reply = self.source.hello(self.node_id) => reply,
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(e @ ReplError::StaleLeaderEpoch { .. })
            | Err(e @ ReplError::Seed(_))
            | Err(e @ ReplError::IdentityMismatch { .. }) => return Err(e),
            // The wire adapter has preserved the final refusal without losing the session.
            Err(e @ ReplError::ReplyTooLarge) => {
                self.required = true;
                self.failed(e.to_string());
                return Ok(());
            }
            Err(e) => {
                self.key_mismatch = matches!(e, ReplError::UpstreamKeyMismatch { .. })
                    .then(|| format!("{KEY_NOTE}{e}"));
                // No session, so there is nothing to pull from.
                self.required |= self.key_mismatch.is_some();
                self.failed(e.to_string());
                return Ok(());
            }
        };
        let epoch = leader_epoch_of(&reply);
        if let Some(refusal) = self.refusal(&reply) {
            Self::check_epoch(epoch, *max_seen_epoch)?;
            self.required = true;
            self.failed(refusal);
            return Ok(());
        }
        self.fence(&reply).await?;
        Self::check_epoch(epoch, *max_seen_epoch)?;
        *max_seen_epoch = epoch;
        self.accepted = true;
        self.required = false;
        self.failures = 0;
        self.retry_at = None;
        self.key_mismatch = None;
        self.key_reported = None;
        if let ReplResponse::Hello { repos, .. } = &reply {
            self.journal_floor = repos
                .iter()
                .find(|r| r.db == self.db_name && r.repo == self.repo_name)
                .map_or(0, |r| r.journal_floor);
        }
        self.followed = FollowedTables::from_hello(&reply, self.db_name, self.repo_name);
        self.trust.listed(self.followed.as_ref());
        Ok(())
    }

    /// Shows why nothing is pulled: a leader key that does not match at once,
    /// anything else as a stall. Either is cleared like a stall.
    pub(crate) async fn report_blocked(
        &mut self,
        status: (&ShamirDb, Option<&MaintenanceGate>, &CancellationToken),
        subscription: Option<&str>,
        generation: u64,
        failures: usize,
        stall_reported: &mut bool,
    ) {
        if let Some(note) = self.key_mismatch.as_deref() {
            if self.key_reported.as_deref() != Some(note)
                && report_note(status, self.node_id, subscription, generation, note).await
            {
                self.key_reported = Some(note.to_owned());
                *stall_reported = true;
            }
            return;
        }
        // The key is no longer the cause: the status must not go on saying so.
        if self.key_reported.is_some() {
            let note = format!("follower stalled: {}", self.failure);
            if report_note(status, self.node_id, subscription, generation, &note).await {
                self.key_reported = None;
            }
            return;
        }
        note_swallowed_failure(
            status,
            self.node_id,
            subscription,
            generation,
            failures,
            &self.failure,
            stall_reported,
        )
        .await;
    }

    fn check_epoch(observed: u64, max_seen: u64) -> Result<(), ReplError> {
        if observed < max_seen {
            return Err(ReplError::StaleLeaderEpoch { observed, max_seen });
        }
        Ok(())
    }

    /// Why this reply says nothing about the repository's identity.
    fn refusal(&self, reply: &ReplResponse) -> Option<String> {
        match reply {
            ReplResponse::Error {
                fault_code: WireFaultCode::ResultTooLarge,
                ..
            } => Some("hello: leader refused the listing because it is too large to send".into()),
            ReplResponse::Error { fault_code, .. } => {
                Some(format!("hello: leader fault code {fault_code:?}"))
            }
            ReplResponse::Hello { repos, .. } => ((self.identity_fence || self.receipt.is_some())
                && !repos
                    .iter()
                    .any(|r| r.db == self.db_name && r.repo == self.repo_name))
            .then(|| {
                format!(
                    "hello: the leader does not list {}/{} (not created, not readable by the \
                     replicator account, or withheld)",
                    self.db_name, self.repo_name
                )
            }),
            ReplResponse::Pull { .. } => Some("hello: the leader sent a Pull reply".to_owned()),
        }
    }

    /// The first retry is immediate, later ones back off.
    fn failed(&mut self, failure: String) {
        warn!(
            node_id = %self.node_id,
            error = %failure,
            "follower_loop: hello failed; will ask again"
        );
        self.failures += 1;
        let doublings = u32::try_from(self.failures.saturating_sub(2)).unwrap_or(u32::MAX);
        self.retry_at = (self.failures > 1).then(|| {
            let delay = RETRY_BASE.saturating_mul(2u32.saturating_pow(doublings.min(16)));
            Instant::now() + delay.min(RETRY_CAP)
        });
        self.failure = failure;
    }

    /// S5c-X PR7: universal identity fence — verify the recorded
    /// (lineage, history_epoch) on EVERY Hello, before anything it says is used.
    async fn fence(&self, reply: &ReplResponse) -> Result<(), ReplError> {
        if !self.identity_fence {
            source::seed::fence::fence_hello(self.receipt, reply)?;
            return Ok(());
        }
        match self.info_override {
            Some(info) => {
                checks::fence_hello_identity(
                    info,
                    self.db_name,
                    self.repo_name,
                    reply,
                    self.receipt,
                )
                .await
            }
            None => {
                checks::fence_hello_recorded(
                    self.db,
                    self.db_name,
                    self.repo_name,
                    reply,
                    self.receipt,
                )
                .await
            }
        }
    }
}
