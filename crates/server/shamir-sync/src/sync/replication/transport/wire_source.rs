//! R1-c — wire [`ReplSource`] backed by a connected
//! [`shamir_client::Client`].
//!
//! This is the production path: the follower opens a TLS+SCRAM session to the
//! leader under a `replicator`-role account (REPLICATION §5.4) and the loop
//! calls into this source, which forwards each [`ReplRequest`] through the
//! real wire stack (`shamir_client::Client::repl`).
//!
//! Errors from the client are mapped to [`ReplError::Transport`]; the loop's
//! backoff machinery handles retries. A regressed epoch is detected by the
//! loop (not here) via the `leader_epoch` carried on every reply variant.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_client::{Client, ClientError};
use shamir_query_types::wire::repl::{
    ReplRequest, ReplResponse, REPL_CAP_FOLLOWER_PREFIX, REPL_CAP_IDENTITY_FENCE,
    REPL_CAP_SEED_HOLD_PREFIX,
};
use shamir_query_types::wire::WireFaultCode;

use super::source::{hello_request, PullClaim, ReplSource};
use crate::replication::error::ReplError;

fn is_result_too_large(code: &str) -> bool {
    code == WireFaultCode::ResultTooLarge.label()
}

/// The generic handler may emit a `DbResponse::Error` before constructing a
/// replication reply, so translate this final frame refusal to a transient
/// replication result and retain the client's live session.
pub(crate) fn map_hello_result(
    response: Result<ReplResponse, ClientError>,
) -> Result<ReplResponse, ReplError> {
    match response {
        Err(ClientError::Db { code, .. }) if is_result_too_large(&code) => {
            Err(ReplError::ReplyTooLarge)
        }
        Err(error) => Err(ReplError::Transport(error.to_string())),
        Ok(reply) => Ok(reply),
    }
}

/// [`ReplSource`] backed by one authenticated `Client`. The client internally
/// serializes individual writes; no source-level lock is held during a long
/// poll, so the pull targets of one subscription share this source and their
/// long polls overlap.
pub struct WireReplSource {
    client: Arc<Client>,
}

impl WireReplSource {
    /// Wrap an already-connected client (must be authenticated as a
    /// `replicator`-role user or superuser).
    pub fn new(client: Client) -> Self {
        Self {
            client: Arc::new(client),
        }
    }
}

#[async_trait]
impl ReplSource for WireReplSource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        let response = self.client.repl(hello_request(node_id)).await;
        map_hello_result(response)
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let claim = PullClaim::default();
        self.pull_as(db, repo, from_version, limit, wait_ms, claim)
            .await
    }

    async fn pull_as(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        claim: PullClaim<'_>,
    ) -> Result<ReplResponse, ReplError> {
        // Mirror `hello_request`: the production follower runs the identity
        // fence, so every request carries the capability (a `completed_reseed`
        // leader re-checks it on every pull).
        let mut capabilities = vec![REPL_CAP_IDENTITY_FENCE.to_string()];
        capabilities.extend(
            claim
                .seed_hold
                .map(|hold| format!("{REPL_CAP_SEED_HOLD_PREFIX}{hold}")),
        );
        if !claim.follower_id.is_empty() {
            capabilities.push(format!(
                "{REPL_CAP_FOLLOWER_PREFIX}{}@{}",
                claim.follower_id, claim.node_id
            ));
        }
        let req = ReplRequest::Pull {
            db: db.to_string(),
            repo: repo.to_string(),
            from_version,
            limit,
            wait_ms,
            capabilities: Some(capabilities),
        };
        self.client
            .repl(req)
            .await
            .map_err(|e| ReplError::Transport(e.to_string()))
    }
}
