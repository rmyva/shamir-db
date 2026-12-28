//! Key-based login flow: hello → signed challenge → credential + session-key
//! proofs → session-family admission → grant with signed receipt.
//!
//! The first frame (`KEY_LOGIN_HELLO`) arrives pre-read by the dispatcher in
//! `super::super::handshake`; this module drives the remaining challenge /
//! proof / grant round-trips inside a fixed wall-clock budget, rechecks the
//! user directory around the challenge window, opens a fresh session family,
//! admits the legacy session row and emits the grant frame.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::credential::{HolderVerifier, UserPublicKey};
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::handle::ConnectionNonce;
use shamir_connect::common::key_login::KeyLoginContext;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use shamir_connect::frames::session::SessionGrant;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::family::snapshot::{NewFamily, SESSION_ABSOLUTE_TTL_NS};
use shamir_connect::server::key_login::{sign_key_login_receipt, KeyLoginServer};
use shamir_connect::server::session::MAX_SESSIONS_PER_USER;
use shamir_connect::server::{Admission, Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};

use crate::version::query_version_range;
use shamir_connect::server::lockout::Subnet;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_server_security::background::JobKind;

use crate::connection::dict::auth_ok_dictionaries;
use crate::connection::handshake::HandshakeError;
use crate::connection::ConnectionContext;
use crate::framer::Framer;
use crate::user_directory::UserDirectoryState;

use super::request::{
    audit_evicted, audit_login, binding_profile, drop_evicted, row_is_still_admitted,
    ConnectionSession,
};

/// Absolute wall-clock budget for the post-hello challenge → proof → grant
/// exchange (spec §8: the key-login challenge TTL is 15 s, so the whole flow
/// fits inside one 15 s window).
const KEY_LOGIN_FLOW_BUDGET: Duration = Duration::from_secs(15);

/// Run the key-login handshake for an already-classified hello frame.
///
/// `first_frame` holds the buffered first-frame bytes decoded as
/// [`KeyLoginHelloFrame`]; the dispatcher guarantees classification, this
/// module still decodes strictly.
pub(crate) async fn run<F: Framer>(
    ctx: &ConnectionContext,
    framer: &mut F,
    first_frame: &[u8],
    write_scratch: &mut Vec<u8>,
    subnet: Subnet,
    exporter: [u8; 32],
) -> Result<ConnectionSession, HandshakeError> {
    let hello_frame =
        KeyLoginHelloFrame::decode(first_frame).map_err(|_| HandshakeError::Decode)?;
    let normalized =
        NormalizedUsername::from_raw(&hello_frame.username).map_err(|_| HandshakeError::Decode)?;
    let outcome = exchange(
        ctx,
        framer,
        &hello_frame,
        &normalized,
        write_scratch,
        subnet,
        exporter,
    )
    .await;
    audit_login(ctx, subnet, "key_login", normalized.as_str(), &outcome);
    outcome
}

/// Challenge → proofs → grant for a decoded hello.
async fn exchange<F: Framer>(
    ctx: &ConnectionContext,
    framer: &mut F,
    hello_frame: &KeyLoginHelloFrame,
    normalized: &NormalizedUsername,
    write_scratch: &mut Vec<u8>,
    subnet: Subnet,
    exporter: [u8; 32],
) -> Result<ConnectionSession, HandshakeError> {
    let hello = hello_frame.to_hello();
    if hello.audience != ctx.session.audience {
        return Err(HandshakeError::Policy);
    }
    // The server signs only an authority this listener answers to, and it is
    // the one the client dialled: a relayed hello cannot borrow another name.
    let canonical_authority = hello_frame.authority.clone();
    if !ctx
        .session
        .canonical_authorities
        .contains(&canonical_authority)
    {
        tracing::debug!(
            accepted = ?ctx.session.canonical_authorities,
            "key login refused: not an authority of this listener; \
             set its `authority` to the host:port clients dial"
        );
        return Err(HandshakeError::Policy);
    }

    let now_ns = ctx.meta.now_unix_nanos().map_err(|_| HandshakeError::Io)?;
    let snapshot = ctx.identity.snapshot_at(now_ns);
    let connection_nonce = *ConnectionNonce::try_generate()
        .map_err(|_| HandshakeError::Io)?
        .as_bytes();
    let profile = binding_profile(ctx, exporter);

    let context = KeyLoginContext {
        server_identity_key: snapshot.current_signer.public_bytes(),
        server_identity_version: snapshot.key_version,
        connection_nonce,
        canonical_authority,
        origin: ctx.session.origin.clone(),
        binding: profile.clone(),
    };

    let mut login = KeyLoginServer::new();
    let challenge = login
        .begin(hello.clone(), &context, &snapshot.current_signer, now_ns)
        .map_err(|_| HandshakeError::Policy)?;

    // Everything after the hello, the grant write included, is bounded: a
    // client that stalls holds a connection task for nothing.
    tokio::time::timeout(KEY_LOGIN_FLOW_BUDGET, async {
        // Step: send the signed challenge.
        let frame = KeyLoginChallengeFrame::new(connection_nonce, challenge);
        let bytes = frame.encode().map_err(|_| HandshakeError::Io)?;
        framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .map_err(|_| HandshakeError::Io)?;

        // Step: read the client proofs.
        let mut proof_buf = Vec::new();
        framer
            .read_frame_into(MAX_PRE_AUTH_FRAME, &mut proof_buf)
            .await
            .map_err(HandshakeError::Framer)?;
        let proofs = KeyLoginProofsFrame::decode(&proof_buf).map_err(|_| HandshakeError::Decode)?;
        // Expiry is judged by the clock at the answer.
        let answered_ns = ctx.meta.now_unix_nanos().map_err(|_| HandshakeError::Io)?;

        // The client must echo the server identity key it received.
        if proofs.proofs.server_identity_key != snapshot.current_signer.public_bytes() {
            return Err(HandshakeError::Policy);
        }

        // Resolve the credential WITHOUT distinguishing unknown-user /
        // revoked-key / epoch-mismatch by timing: every failure path runs the
        // same `verify` against the same dummy-or-real key.
        let mut credential_key =
            UserPublicKey::from_bytes(Ed25519Keypair::from_seed(&[0x5a; 32]).public_bytes());
        let mut approved: Option<([u8; 16], UserDirectoryState)> = None;
        if let Some(user_id) = ctx.user_dir.user_id(normalized.as_str()) {
            if let Some(state) = ctx.user_dir.state_by_user_id(&user_id) {
                if !state.disabled && !state.credentials_quarantined {
                    if let Ok(Some(record)) = ctx.user_dir.lookup_auth_key(&user_id, &hello.kid) {
                        if record.is_active() && record.algorithm == AuthKeyAlgorithm::Ed25519 {
                            if let Ok(key_bytes) =
                                <[u8; 32]>::try_from(record.public_key.as_slice())
                            {
                                credential_key = UserPublicKey::from_bytes(key_bytes);
                                if record.credential_version == state.credential_epoch {
                                    approved = Some((user_id, state));
                                }
                            }
                        }
                    }
                }
            }
        }

        let grant = login
            .verify(
                &proofs.challenge_id,
                &connection_nonce,
                &credential_key,
                &proofs.proofs.credential_proof,
                &proofs.proofs.session_key_proof,
                answered_ns,
            )
            .map_err(|_| HandshakeError::BadProof { backoff_ms: 0 })?;

        // Bind the grant to what the client actually sent.
        if proofs.proofs.challenge_transcript_hash != grant.challenge_transcript_hash
            || grant.username != hello.username
            || grant.kid != hello.kid
            || grant.audience != hello.audience
        {
            return Err(HandshakeError::BadProof { backoff_ms: 0 });
        }

        let (user_id, initial_state) =
            approved.ok_or(HandshakeError::BadProof { backoff_ms: 0 })?;

        // Admission recheck: the directory may have changed while the
        // challenge was in flight — the credential must still be active on
        // the same epoch.
        let Some(state) = ctx.user_dir.state_by_user_id(&user_id) else {
            return Err(HandshakeError::BadProof { backoff_ms: 0 });
        };
        if state.disabled
            || state.credentials_quarantined
            || state.credential_epoch != initial_state.credential_epoch
        {
            return Err(HandshakeError::BadProof { backoff_ms: 0 });
        }
        match ctx.user_dir.lookup_auth_key(&user_id, &hello.kid) {
            Ok(Some(record))
                if record.is_active()
                    && record.algorithm == AuthKeyAlgorithm::Ed25519
                    && record.credential_version == state.credential_epoch => {}
            _ => return Err(HandshakeError::BadProof { backoff_ms: 0 }),
        }

        // The usage stamp is flushed to disk: keep it off the async workers.
        let user_dir = Arc::clone(&ctx.user_dir);
        let kid = hello.kid.clone();
        // Shutdown waits for it; once shutdown began the stamp is skipped.
        if let Some(job) = user_dir
            .background_jobs()
            .try_start(JobKind::DirectoryWrite)
        {
            let _ =
                tokio::task::spawn_blocking(job.cover_blocking(move || {
                    user_dir.record_auth_key_use(&user_id, &kid, answered_ns)
                }))
                .await;
        }

        // Open a fresh session family bound to the verified holder key.
        let new_family = NewFamily {
            user_id,
            credential_id: hello.kid.clone(),
            credential_epoch: state.credential_epoch,
            audience: hello.audience.clone(),
            origin: ctx.session.origin.clone(),
            binding: profile.clone(),
            holder: HolderVerifier::Ed25519(hello.session_signing_key),
        };
        let opened = ctx
            .session
            .family_store
            .open_family(new_family, now_ns)
            .map_err(|_| HandshakeError::Admission)?;
        let family_snapshot = ctx
            .session
            .family_store
            .snapshot_for_handle(&opened.handle)
            .ok_or(HandshakeError::Admission)?;

        // Admit the legacy session row with freshly-read permissions.
        let permissions = SessionPermissions::new(state.superuser, state.replicator, state.roles);
        let session = Session::new(
            user_id,
            normalized.as_str().to_string(),
            permissions,
            ctx.transport_kind,
            ctx.binding_mode,
            exporter,
            now_ns,
        );
        match ctx.session_store.admit(
            *opened.internal_identity.as_bytes(),
            session,
            now_ns,
            MAX_SESSIONS_PER_USER,
        ) {
            Admission::Admitted { evicted, .. } => {
                let evicted = drop_evicted(ctx, &opened.evicted, &evicted);
                audit_evicted(ctx, subnet, normalized.as_str(), &evicted);
            }
            Admission::Rejected(_) => {
                drop_evicted(ctx, &opened.evicted, &[]);
                ctx.session
                    .family_store
                    .revoke_family(&opened.internal_identity);
                return Err(HandshakeError::Admission);
            }
        }
        if !row_is_still_admitted(ctx, &opened.handle, &opened.internal_identity) {
            return Err(HandshakeError::Admission);
        }

        let actor = if state.superuser {
            Actor::Admin(principal64(user_id))
        } else {
            Actor::User(principal64(user_id))
        };
        let dictionaries = auth_ok_dictionaries(ctx, &actor).await;

        // Sign the login receipt over the family identity.
        let receipt_sig = sign_key_login_receipt(
            &snapshot.current_signer,
            &grant,
            &opened.handle,
            &opened.internal_identity,
            opened.generation.as_u64(),
            opened.generation_nonce.as_bytes(),
        );

        let (query_version_min, query_version_max) = query_version_range();
        let grant_session = SessionGrant {
            internal_identity: opened.internal_identity,
            handle: opened.handle,
            generation: opened.generation,
            generation_nonce: opened.generation_nonce,
            connection_nonce: family_snapshot.connection_nonce,
            expires_at_ns: family_snapshot
                .created_at_ns
                .saturating_add(SESSION_ABSOLUTE_TTL_NS),
            server_query_version: query_version_max,
            server_min_query_version: Some(query_version_min),
            dictionaries,
        };
        let frame = KeyLoginGrantFrame::from_grant(&grant, receipt_sig, grant_session);
        let bytes = frame.encode().map_err(|_| HandshakeError::Io)?;
        framer
            .write_frame_into(&bytes, write_scratch)
            .await
            .map_err(|_| HandshakeError::Io)?;

        Ok(ConnectionSession {
            handle: opened.handle,
            connection_nonce: *family_snapshot.connection_nonce.as_bytes(),
        })
    })
    .await
    .unwrap_or_else(|_elapsed| {
        tracing::info!("key login flow budget exceeded");
        Err(HandshakeError::Io)
    })
}
