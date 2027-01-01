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
use shamir_db::DbError;
use shamir_query_types::wire::codec::{wire_encode, wire_encoded_len};
use shamir_query_types::wire::repl::{
    ReplRequest, ReplResponse, CURRENT_REPL_PROTO_VER, REPL_CAP_IDENTITY_FENCE,
};
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT;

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

/// Longest `events` payload of one Pull reply: a frame less room for the envelope.
pub const PULL_EVENTS_BYTES: usize = MAX_FRAME_SIZE_DEFAULT - 64 * 1024;

/// Bound a Hello by the complete typed response length, including its envelope.
pub(crate) fn bound_hello_reply(reply: ReplResponse, room: usize) -> ReplResponse {
    let (leader_epoch, repos) = match reply {
        ReplResponse::Hello {
            leader_epoch,
            repos,
        } => (leader_epoch, repos),
        other => return other,
    };
    let Ok(encoded_len) = wire_encoded_len(&DbResponse::Repl(ReplResponse::Hello {
        leader_epoch,
        repos: repos.clone(),
    })) else {
        return ReplResponse::Error {
            leader_epoch,
            fault_code: WireFaultCode::Internal,
        };
    };
    if encoded_len > room {
        ReplResponse::Error {
            leader_epoch,
            fault_code: WireFaultCode::ResultTooLarge,
        }
    } else {
        ReplResponse::Hello {
            leader_epoch,
            repos,
        }
    }
}

/// Length of the MessagePack array header rmp writes for `count` elements:
/// fixarray (1 byte) up to 15, array 16 (3 bytes) up to 65535, array 32
/// (5 bytes) beyond.
fn array_header_len(count: usize) -> usize {
    if count < 16 {
        1
    } else if count < 65536 {
        3
    } else {
        5
    }
}

/// Encodes the longest prefix of `events` that fits `budget` as sent;
/// `Ok(None)` when not even the first one does.
///
/// The truncation estimate uses the exact array header the codec will write
/// for the candidate prefix length (1/3/5 bytes) on top of the accumulated
/// encoded event bytes, so the budget accounting is exact — a single event
/// that fits under a fixarray header is not refused for the cost of an
/// array 32 header.
pub fn encode_pull_page(
    events: &[WireReplicatedEvent],
    budget: usize,
) -> Result<Option<Vec<u8>>, rmp_serde::encode::Error> {
    let all = wire_encode(events)?;
    if all.len() <= budget {
        return Ok(Some(all));
    }
    let mut encoded_bytes = 0usize;
    let mut fit = 0;
    for event in events {
        let encoded_len = wire_encode(event)?.len();
        if array_header_len(fit + 1) + encoded_bytes + encoded_len > budget {
            break;
        }
        encoded_bytes += encoded_len;
        fit += 1;
    }
    if fit == 0 {
        return Ok(None);
    }
    wire_encode(&events[..fit]).map(Some)
}

/// Fault a leader answers when the journal read of a Pull fails. None of them
/// is a journal gap: the follower asks again.
pub fn pull_read_fault(error: &DbError) -> WireFaultCode {
    match error {
        DbError::ResyncRequired { .. } => WireFaultCode::ResyncRequired,
        // The next event alone exceeds the journal page.
        DbError::Validation(_) => WireFaultCode::ResultTooLarge,
        _ => WireFaultCode::Internal,
    }
}

/// The `(gap_first, gap_through)` of a Pull reply: the certified marker, or
/// the retention cut when the reported gap comes from it.
pub fn pull_gap_range(
    certified: Option<(u64, u64)>,
    gap_at: Option<u64>,
    cut: u64,
    from_version: u64,
) -> (Option<u64>, Option<u64>) {
    let range = match gap_at {
        Some(_) if cut > 0 && from_version <= cut => Some((from_version.max(1), cut)),
        _ => certified,
    };
    (range.map(|(first, _)| first), range.map(|(_, last)| last))
}

/// Whether a reported gap is backed by a certified range or by the journal
/// floor of the last Hello. Without either it may be a failed read.
pub(crate) fn gap_confirmed(
    gap_at: u64,
    from_version: u64,
    range: (Option<u64>, Option<u64>),
    journal_floor: u64,
) -> bool {
    journal_floor > from_version
        || matches!(range, (Some(first), Some(last)) if first <= gap_at && gap_at <= last)
}

/// What the status says about a leader fault on a Pull.
pub(crate) fn pull_fault_note(code: WireFaultCode, from_version: u64) -> String {
    match code {
        WireFaultCode::ResultTooLarge => format!(
            "the leader's journal event at or after version {from_version} is too large to \
             send in one reply; the data here is intact, but this repository cannot follow \
             past it (see KNOWN_LIMITATIONS)"
        ),
        _ => format!("leader fault code {code:?}"),
    }
}
