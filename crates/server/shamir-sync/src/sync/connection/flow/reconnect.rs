//! Session-family reconnect (resume) flow: server-authoritative binding
//! gates → signed challenge over the live generation → holder proof →
//! generation rotation → directory recheck → refreshed session grant.
//!
//! The first frame (`RECONNECT_REQUEST`) arrives pre-read by the dispatcher
//! in `super::super::handshake`; this module drives the remaining
//! challenge / proof / grant round-trips inside a fixed wall-clock budget.
//! Exactly one reconnect attempt per generation wins the rotation CAS in
//! the family store; every loser fails with a stale/unknown-handle error.

use std::time::Duration;

use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::SessionGrant;
use shamir_connect::server::family::error::FamilyError;
use shamir_connect::server::family::reconnect::ReconnectRequest;
use shamir_connect::server::family::snapshot::SESSION_ABSOLUTE_TTL_NS;
use shamir_connect::server::lockout::Subnet;
use shamir_connect::server::session::MAX_SESSIONS_PER_USER;
use shamir_connect::server::{Admission, Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};

use crate::connection::dict::auth_ok_dictionaries;
use crate::connection::handshake::HandshakeError;
use crate::connection::ConnectionContext;
use crate::framer::Framer;
use crate::version::query_version_range;

use super::request::{audit_login, drop_session, row_is_still_admitted, ConnectionSession};

/// Absolute wall-clock budget for the challenge → proof → grant exchange
/// (the reconnect challenge TTL is 15 s, so the whole flow fits inside one
/// 15 s window).
const RECONNECT_FLOW_BUDGET: Duration = Duration::from_secs(15);

/// Run the reconnect handshake for an already-classified request frame.
///
/// `first_frame` holds the buffered first-frame bytes decoded as
/// [`ReconnectRequestFrame`]; the dispatcher guarantees classification,
/// this module still decodes strictly.
pub(crate) async fn run<F: Framer>(
    ctx: &ConnectionContext,
    framer: &mut F,
    first_frame: &[u8],
    write_scratch: &mut Vec<u8>,
    subnet: Subnet,
    exporter: [u8; 32],
) -> Result<ConnectionSession, HandshakeError> {
    let outcome = exchange(ctx, framer, first_frame, write_scratch, exporter).await;
    audit_login(ctx, subnet, "reconnect", "<unknown>", &outcome);
    outcome
}

/// Request → challenge → proof → grant.
async fn exchange<F: Framer>(
    ctx: &ConnectionContext,
    framer: &mut F,
    first_frame: &[u8],
    write_scratch: &mut Vec<u8>,
    exporter: [u8; 32],
) -> Result<ConnectionSession, HandshakeError> {
    let request_frame =
        ReconnectRequestFrame::decode(first_frame).map_err(|_| HandshakeError::Decode)?;

    // Server-authoritative binding: the client's claimed transport, binding
    // mode, exporter and audience must all match this connection exactly.
    if request_frame.transport_kind != ctx.transport_kind
        || request_frame.binding_mode != ctx.binding_mode
        || request_frame.tls_exporter_or_zeros != exporter
        || request_frame.audience != ctx.session.audience
    {
        return Err(HandshakeError::Policy);
    }

    let now_ns = ctx.meta.now_unix_nanos().map_err(|_| HandshakeError::Io)?;
    let snapshot = ctx.identity.snapshot_at(now_ns);

    let request = ReconnectRequest {
        handle: request_frame.handle,
        client_nonce: request_frame.client_nonce,
        audience: request_frame.audience,
        origin: ctx.session.origin.clone(),
        binding: SessionBindingProfile::new(
            ctx.session.listener_profile.clone(),
            ctx.transport_kind,
            ctx.binding_mode,
            exporter,
        ),
        server_identity_version: request_frame.server_identity_version,
    };

    let challenge = ctx
        .session
        .family_store
        .begin_reconnect(
            &request,
            &snapshot.current_signer,
            snapshot.key_version,
            now_ns,
        )
        .map_err(|e| match e {
            FamilyError::Entropy => HandshakeError::Io,
            _ => HandshakeError::BadProof { backoff_ms: 0 },
        })?;

    // The remaining exchange is bounded: a client that stalls past the
    // challenge TTL holds a connection task for nothing. Exactly one caller
    // wins `complete_reconnect`; losers fail with stale/unknown handles.
    tokio::time::timeout(RECONNECT_FLOW_BUDGET, async {
        // Step: send the signed challenge over the live generation.
        let frame = ReconnectChallengeFrame {
            handle_digest: challenge.handle_digest,
            generation: challenge.generation,
            generation_nonce: challenge.generation_nonce,
            client_nonce: challenge.client_nonce,
            server_nonce: challenge.server_nonce,
            new_connection_nonce: challenge.new_connection_nonce,
            audience: challenge.audience.clone(),
            origin: challenge.origin.clone(),
            listener_profile: challenge.binding.listener_profile.clone(),
            transport_kind: challenge.binding.transport_kind,
            binding_mode: challenge.binding.binding_mode,
            tls_exporter_or_zeros: challenge.binding.tls_exporter_or_zeros,
            server_identity_key: challenge.server_identity_key,
            server_identity_version: challenge.server_identity_version,
            expires_at_ns: challenge.expires_at_ns,
            challenge_sig: challenge.challenge_sig,
        };
        let bytes = frame.encode().map_err(|_| HandshakeError::Io)?;
        framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .map_err(|_| HandshakeError::Io)?;

        // Step: read the holder proof.
        let mut proof_buf = Vec::new();
        framer
            .read_frame_into(MAX_PRE_AUTH_FRAME, &mut proof_buf)
            .await
            .map_err(HandshakeError::Framer)?;
        let proof_frame =
            ReconnectProofFrame::decode(&proof_buf).map_err(|_| HandshakeError::Decode)?;

        // Step: verify the proof and rotate to the next generation. Expiry is
        // judged by the clock at the answer, not before the challenge left.
        let answered_ns = ctx.meta.now_unix_nanos().map_err(|_| HandshakeError::Io)?;
        let outcome = ctx
            .session
            .family_store
            .complete_reconnect(&challenge, &proof_frame.proof, answered_ns)
            .map_err(|_| HandshakeError::BadProof { backoff_ms: 0 })?;
        let family_snapshot = ctx
            .session
            .family_store
            .snapshot_for_handle(&outcome.handle)
            .ok_or(HandshakeError::BadProof { backoff_ms: 0 })?;

        // Recheck the directory against the live snapshot; end the session on
        // any admission failure (disabled, quarantined, epoch bumped, key
        // revoked).
        let state = match ctx.user_dir.session_admission(&family_snapshot) {
            Some(state) => state,
            None => {
                drop_session(ctx, &outcome.internal_identity);
                return Err(HandshakeError::BadProof { backoff_ms: 0 });
            }
        };

        // Refresh the legacy session row for the same internal identity.
        let permissions = SessionPermissions::new(state.superuser, state.replicator, state.roles);
        let mut session = Session::new(
            family_snapshot.user_id,
            state.username.clone(),
            permissions,
            ctx.transport_kind,
            ctx.binding_mode,
            exporter,
            now_ns,
        );
        // A reconnect proves the holder key, not the primary credential: the
        // session keeps the time of the primary login, which gates key
        // administration and the absolute session age.
        session.created_at_ns = family_snapshot.created_at_ns;
        match ctx.session_store.admit(
            *outcome.internal_identity.as_bytes(),
            session,
            now_ns,
            MAX_SESSIONS_PER_USER,
        ) {
            Admission::Admitted { .. } => {}
            Admission::Rejected(_) => {
                drop_session(ctx, &outcome.internal_identity);
                return Err(HandshakeError::Admission);
            }
        }
        if !row_is_still_admitted(ctx, &outcome.handle, &outcome.internal_identity) {
            return Err(HandshakeError::BadProof { backoff_ms: 0 });
        }

        let actor = if state.superuser {
            Actor::Admin(principal64(family_snapshot.user_id))
        } else {
            Actor::User(principal64(family_snapshot.user_id))
        };
        let dictionaries = auth_ok_dictionaries(ctx, &actor).await;

        let (query_version_min, query_version_max) = query_version_range();
        let grant = SessionGrant {
            internal_identity: outcome.internal_identity,
            handle: outcome.handle,
            generation: outcome.generation,
            generation_nonce: outcome.generation_nonce,
            connection_nonce: outcome.connection_nonce,
            expires_at_ns: family_snapshot
                .created_at_ns
                .saturating_add(SESSION_ABSOLUTE_TTL_NS),
            server_query_version: query_version_max,
            server_min_query_version: Some(query_version_min),
            dictionaries,
        };
        let frame = ReconnectGrantFrame { session: grant };
        let bytes = frame.encode().map_err(|_| HandshakeError::Io)?;
        framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .map_err(|_| HandshakeError::Io)?;

        Ok(ConnectionSession {
            handle: outcome.handle,
            connection_nonce: *outcome.connection_nonce.as_bytes(),
        })
    })
    .await
    .unwrap_or_else(|_elapsed| {
        tracing::info!("reconnect flow budget exceeded");
        Err(HandshakeError::Io)
    })
}
