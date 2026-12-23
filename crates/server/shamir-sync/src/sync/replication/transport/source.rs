//! R1-c — `ReplSource`: transport-agnostic abstraction over the leader side
//! of the replication protocol (REPLICATION §5.1/§5.2/§5.3).
//!
//! The trait decouples the follower pull-loop
//! (`run_follower_loop`) from the
//! concrete transport. Two implementations ship:
//!   * an **in-process** `ReplSource` used by the engine tests and the
//!     `@server` integration tests — it wraps the leader's
//!     `Arc<ShamirDb>` + `ShamirDbHandler` and calls `handle_repl` directly,
//!     short-circuiting the network;
//!   * a **wire** `ReplSource` (`WireReplSource`)
//!     that wraps a connected `shamir_client::Client` and drives the real
//!     TLS+SCRAM path.
//!
//! Both speak the same `ReplRequest`/`ReplResponse` wire types, so the loop
//! logic is identical. The trait surface mirrors exactly the two ops the
//! follower needs: `hello` (learn the leader epoch + advertised repos) and
//! `pull` (fetch a batch of events).

use async_trait::async_trait;
use shamir_query_types::wire::repl::{
    ReplRequest, ReplResponse, CURRENT_REPL_PROTO_VER, REPL_CAP_IDENTITY_FENCE,
};

#[path = "seed/mod.rs"]
pub(crate) mod seed;

pub use seed::advertisement::{advertised_tables, authorized_publications};
pub use seed::fence::live_schema;

use crate::replication::error::ReplError;

/// What a follower says about itself on a pull, for its journal hold.
#[derive(Debug, Clone, Copy, Default)]
pub struct PullClaim<'a> {
    /// Stable id (hex) of the repository the events are applied to.
    pub follower_id: &'a str,
    pub node_id: &'a str,
    /// Manifest digest of the seed the repository was installed from.
    pub seed_hold: Option<&'a str>,
}

/// Transport-agnostic source of replication data from a leader.
///
/// Every reply carries `leader_epoch` (REPLICATION §5.2); the loop fences on
/// epoch regression using [`ReplResponse::leader_epoch`](#method.leader_epoch)
/// extracted from each variant. Implementations need NOT perform fencing
/// themselves — that is the loop's job — they only need to surface the
/// epoch the leader returned.
#[async_trait]
pub trait ReplSource: Send + Sync {
    /// Send a [`ReplRequest::Hello`] advertising the follower `node_id` and
    /// return the leader's [`ReplResponse::Hello`] (epoch + advertised
    /// repos). Errors are transient unless they carry
    /// [`ReplError::StaleLeaderEpoch`].
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError>;

    /// Send a [`ReplRequest::Pull`] for one `(db, repo)` starting at
    /// `from_version` (inclusive), capped at `limit` events, with an
    /// optional long-poll `wait_ms` budget (REPLICATION §5.1). Returns the
    /// leader's [`ReplResponse::Pull`] (epoch + msgpack events + optional
    /// `gap_at`). Errors are transient unless they carry
    /// [`ReplError::StaleLeaderEpoch`].
    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError>;

    /// [`Self::pull`] by a follower that names itself. Transports that reach
    /// a leader pass `claim` on, so that the leader keeps the follower's own
    /// journal hold.
    async fn pull_as(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        claim: PullClaim<'_>,
    ) -> Result<ReplResponse, ReplError> {
        let _ = claim;
        self.pull(db, repo, from_version, limit, wait_ms).await
    }

    /// How many sessions with the leader this source has given up. The loop
    /// asks for a new Hello before it pulls over the next one.
    fn sessions_lost(&self) -> u64 {
        0
    }
}

/// Helper: extract `leader_epoch` from any [`ReplResponse`] variant.
///
/// Every reply variant carries the epoch (§5.2); this is used by the loop's
/// fencing check before it looks at the payload.
pub(crate) fn leader_epoch_of(resp: &ReplResponse) -> u64 {
    match resp {
        ReplResponse::Hello { leader_epoch, .. }
        | ReplResponse::Pull { leader_epoch, .. }
        | ReplResponse::Error { leader_epoch, .. } => *leader_epoch,
    }
}

/// Helper: build the [`ReplRequest::Hello`] for a follower.
///
/// Kept here so both the in-process and wire implementations agree on the
/// protocol version they advertise.
pub(crate) fn hello_request(node_id: &str) -> ReplRequest {
    ReplRequest::Hello {
        proto_ver: CURRENT_REPL_PROTO_VER,
        node_id: node_id.to_string(),
        // The production follower runs the universal identity fence
        // (`FollowerLoopConfig` hardcodes it on outside tests), so it
        // advertises the capability: a `completed_reseed` leader will serve
        // it; a legacy follower (no capability) is refused fail-closed.
        capabilities: Some(vec![REPL_CAP_IDENTITY_FENCE.to_string()]),
    }
}
