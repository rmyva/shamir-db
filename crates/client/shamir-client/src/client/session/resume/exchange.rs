//! One reconnect exchange over an already-dialed transport.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};

use shamir_connect::common::crypto::sha256;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SESSION_AUDIENCE};
use shamir_connect::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript,
    verify_reconnect_challenge, ReconnectChallenge,
};
use shamir_transport_tcp::framing::{read_frame, write_frame, FrameError, MAX_FRAME_SIZE_DEFAULT};

use super::state::ReconnectState;
use crate::client::handshake::fresh_client_nonce;
use crate::client::session::client::SessionMeta;
use crate::client::session::entry::PHASE_RECONNECT;
use crate::client::transport::ChannelBinding;
use crate::error::ClientError;

impl ReconnectState {
    /// One reconnect exchange over an already-dialed transport: request,
    /// challenge verification (signature, pin, expiry, nonce/echo and
    /// binding checks — ALL before any proof is disclosed), proof, grant.
    /// On ANY mismatch the error is [`ClientError::PrimaryLoginRequired`] or
    /// a handshake error; no proof is ever sent to an unverified challenge.
    pub(in crate::client::session) async fn exchange<R, W>(
        &self,
        r: &mut R,
        w: &mut W,
        binding: ChannelBinding,
        phase: Option<&AtomicU8>,
    ) -> Result<SessionMeta, ClientError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        if self.ended.load(Ordering::Acquire) {
            return Err(ClientError::PrimaryLoginRequired);
        }
        if let Some(phase) = phase {
            phase.store(PHASE_RECONNECT, Ordering::Relaxed);
        }

        let client_nonce = fresh_client_nonce()?;

        let request = ReconnectRequestFrame {
            handle: SessionHandle::from_bytes(*self.handle),
            client_nonce,
            audience: SESSION_AUDIENCE.to_owned(),
            origin: self.origin.clone(),
            listener_profile: listener_profile_name(binding.transport).to_owned(),
            transport_kind: binding.transport,
            binding_mode: binding.mode,
            tls_exporter_or_zeros: binding.exporter,
            server_identity_version: self.server_identity_version,
        };
        let bytes = request
            .encode()
            .map_err(|error| ClientError::Protocol(format!("reconnect request encode: {error}")))?;
        write_frame(&mut *w, &bytes)
            .await
            .map_err(|e| ClientError::transport("send reconnect request", e))?;

        let bytes = read_frame(&mut *r, MAX_PRE_AUTH_FRAME)
            .await
            .map_err(|e| match e {
                FrameError::PeerEof | FrameError::PeerClose => ClientError::PrimaryLoginRequired,
                other => ClientError::transport("read reconnect challenge", other),
            })?;
        let frame = match ReconnectChallengeFrame::decode(&bytes) {
            Ok(frame) => frame,
            Err(error) => return Err(ClientError::handshake_with(error.to_string(), error)),
        };

        let challenge = ReconnectChallenge {
            handle_digest: frame.handle_digest,
            generation: frame.generation,
            generation_nonce: frame.generation_nonce,
            client_nonce: frame.client_nonce,
            server_nonce: frame.server_nonce,
            new_connection_nonce: frame.new_connection_nonce,
            audience: frame.audience,
            origin: frame.origin,
            binding: SessionBindingProfile::new(
                frame.listener_profile,
                frame.transport_kind,
                frame.binding_mode,
                frame.tls_exporter_or_zeros,
            ),
            server_identity_key: frame.server_identity_key,
            server_identity_version: frame.server_identity_version,
            expires_at_ns: frame.expires_at_ns,
            challenge_sig: frame.challenge_sig,
        };

        // 1. Server identity proof over the challenge transcript.
        if !verify_reconnect_challenge(&challenge) {
            return Err(ClientError::handshake_with(
                "reconnect challenge signature invalid",
                shamir_connect::Error::ServerSignatureInvalid,
            ));
        }
        // 2. The signing key must be the pinned one — a changed server
        //    identity is refused outright.
        if sha256(&challenge.server_identity_key) != self.pinned_hash {
            return Err(ClientError::handshake_with(
                "reconnect server identity changed",
                shamir_connect::Error::ServerIdentityChanged,
            ));
        }
        // A login that reported the identity version pins it too (0: unknown).
        if self.server_identity_version != 0
            && challenge.server_identity_version != self.server_identity_version
        {
            return Err(ClientError::handshake_with(
                "reconnect server identity version changed",
                shamir_connect::Error::ServerIdentityChanged,
            ));
        }
        // 3. Live clock for the expiry check.
        let now_ns = UnixNanos::try_now()
            .map_err(|e| {
                ClientError::handshake_with(
                    "clock unavailable",
                    shamir_connect::Error::Environment(e),
                )
            })?
            .as_u64();
        // 4. Expired challenge, echoed-nonce mismatch, or handle/generation/
        //    generation_nonce divergence (lost successor or server restart)
        //    all mean this session can no longer be resumed here: primary
        //    login. NO proof is sent.
        if now_ns > challenge.expires_at_ns
            || challenge.client_nonce != client_nonce
            || challenge.handle_digest != self.handle_digest
            || challenge.generation != self.generation
            || challenge.generation_nonce != *self.generation_nonce
            || challenge.new_connection_nonce.iter().all(|&b| b == 0)
        {
            return Err(ClientError::PrimaryLoginRequired);
        }
        // 5. Audience, origin and channel binding must match the live
        //    transport (anti-downgrade).
        if challenge.audience != SESSION_AUDIENCE
            || challenge.origin != self.origin
            || challenge.binding.transport_kind != binding.transport
            || challenge.binding.binding_mode != binding.mode
            || challenge.binding.tls_exporter_or_zeros != binding.exporter
            || challenge.binding.listener_profile != listener_profile_name(binding.transport)
        {
            return Err(ClientError::handshake_with(
                "reconnect binding mismatch",
                shamir_connect::Error::AuthFailed,
            ));
        }

        let challenge_transcript = build_reconnect_challenge_transcript(&challenge);
        let proof_transcript = build_reconnect_proof_transcript(&challenge_transcript);
        let proof = self.holder.prove(&proof_transcript);
        let bytes = ReconnectProofFrame { proof }
            .encode()
            .map_err(|error| ClientError::Protocol(format!("reconnect proof encode: {error}")))?;
        write_frame(&mut *w, &bytes)
            .await
            .map_err(|e| ClientError::transport("send reconnect proof", e))?;

        let bytes = read_frame(&mut *r, MAX_FRAME_SIZE_DEFAULT)
            .await
            .map_err(|e| match e {
                FrameError::PeerEof | FrameError::PeerClose => ClientError::PrimaryLoginRequired,
                other => ClientError::transport("read reconnect grant", other),
            })?;
        let frame = match ReconnectGrantFrame::decode(&bytes) {
            Ok(frame) => frame,
            Err(error) => return Err(ClientError::handshake_with(error.to_string(), error)),
        };
        let grant = frame.session;

        let expected_generation = self
            .generation
            .checked_add(1)
            .ok_or(ClientError::PrimaryLoginRequired)?;
        if grant.internal_identity.as_bytes() != &*self.internal_identity
            || grant.generation.as_u64() != expected_generation
        {
            return Err(ClientError::PrimaryLoginRequired);
        }
        if grant.connection_nonce.as_bytes() != &challenge.new_connection_nonce {
            return Err(ClientError::Protocol(
                "reconnect grant connection nonce mismatch".into(),
            ));
        }

        Ok(SessionMeta {
            internal_identity: *grant.internal_identity.as_bytes(),
            handle: *grant.handle.as_bytes(),
            generation: grant.generation.as_u64(),
            generation_nonce: *grant.generation_nonce.as_bytes(),
            connection_nonce: *grant.connection_nonce.as_bytes(),
            holder: Arc::clone(&self.holder),
            pinned_hash: self.pinned_hash,
            expires_at_ns: grant.expires_at_ns,
            // #2618: the negotiated range overlap replaces the stored scalar;
            // a legacy or nil grant fails the reconnect here.
            server_query_version: crate::client::handshake::negotiate_query_version(
                grant.server_min_query_version,
                Some(grant.server_query_version),
            )?,
            request_timeout: self.request_timeout,
            rotation_in_progress: self.rotation_in_progress.clone(),
            kdf_upgrade_required: self.kdf_upgrade_required,
            dictionaries: grant.dictionaries,
            server_identity_version: challenge.server_identity_version,
            origin: self.origin.clone(),
            binding,
            account: self.account.clone(),
            ended: Arc::clone(&self.ended),
        })
    }
}
