//! Activation exchange and proof-carrying requests for hand-written clients.

use core::ops::Deref;

use tokio::io::{AsyncRead, AsyncWrite};

use shamir_connect::common::activation::{
    activation_transcript_hash, derive_activation_holder_key, ActivationClient,
};
use shamir_connect::common::auth_message::AuthMessage;
use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::{HandleDigest, SessionHandle, SessionIdentity};
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_connect::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SessionGrant, SESSION_AUDIENCE};
use zeroize::Zeroizing;

use crate::{read_frame, write_frame};

/// Channel binding of the connection being activated.
#[derive(Clone, Copy)]
pub struct Binding {
    pub transport: TransportKind,
    pub mode: BindingMode,
    /// TLS exporter, or zeros when the transport has none.
    pub exporter: [u8; 32],
}

/// Client side of the activation exchange that follows `auth_ok`.
pub struct Activation {
    client: ActivationClient,
    holder_key: Zeroizing<[u8; 32]>,
    session_identity: SessionIdentity,
    profile: SessionBindingProfile,
}

impl Activation {
    /// `session_id` is the id carried by the verified `auth_ok`.
    pub fn new(
        client_key: &[u8; 32],
        auth_message: &AuthMessage,
        session_id: [u8; 32],
        binding: Binding,
    ) -> Self {
        let transcript_hash = activation_transcript_hash(auth_message.as_bytes());
        Self {
            client: ActivationClient::new(client_key, &transcript_hash)
                .expect("derive activation client"),
            holder_key: derive_activation_holder_key(client_key, &transcript_hash)
                .expect("derive holder key"),
            session_identity: SessionIdentity::from_bytes(session_id),
            profile: SessionBindingProfile::new(
                listener_profile_name(binding.transport).to_owned(),
                binding.transport,
                binding.mode,
                binding.exporter,
            ),
        }
    }

    /// Answer the server's activation challenge frame.
    pub fn confirm(&self, challenge: &[u8]) -> Vec<u8> {
        let frame =
            ActivationChallengeFrame::decode(challenge).expect("decode activation challenge");
        assert_eq!(
            frame.session_identity, self.session_identity,
            "activation challenge binds the auth_ok session id"
        );
        let mac = self.client.confirm(
            &frame.challenge.challenge,
            &self.session_identity,
            SESSION_AUDIENCE,
            None,
            &self.profile,
        );
        ActivationConfirmFrame {
            challenge: frame.challenge.challenge,
            mac,
        }
        .encode()
        .expect("encode activation confirm")
    }

    /// Open the held session from the server's grant frame.
    pub fn grant(self, grant: &[u8]) -> HeldSession {
        self.grant_with_dictionaries(grant).0
    }

    fn grant_with_dictionaries(self, grant: &[u8]) -> (HeldSession, Vec<RepoDictionarySnapshot>) {
        let grant = ActivationGrantFrame::decode(grant)
            .expect("decode activation grant")
            .session;
        let session = HeldSession::new(&grant, *self.holder_key);
        (session, grant.dictionaries)
    }

    /// Run the exchange over a length-prefixed stream.
    pub async fn run<R, W>(self, reader: &mut R, writer: &mut W) -> HeldSession
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        self.run_with_dictionaries(reader, writer).await.0
    }

    /// Like [`Self::run`], keeping the dictionaries the grant delivered.
    pub async fn run_with_dictionaries<R, W>(
        self,
        reader: &mut R,
        writer: &mut W,
    ) -> (HeldSession, Vec<RepoDictionarySnapshot>)
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let challenge = read_frame(reader).await.expect("read activation challenge");
        write_frame(writer, &self.confirm(&challenge))
            .await
            .expect("write activation confirm");
        let grant = read_frame(reader).await.expect("read activation grant");
        self.grant_with_dictionaries(&grant)
    }
}

/// Activated session of a hand-written client.
///
/// Dereferences to the internal session identity, which keys the admin HMAC.
#[derive(Clone, Copy)]
pub struct HeldSession {
    identity: [u8; 32],
    handle: [u8; 32],
    handle_digest: [u8; 32],
    generation: u64,
    connection_nonce: [u8; 32],
    generation_nonce: [u8; 32],
    holder_key: [u8; 32],
}

impl HeldSession {
    fn new(grant: &SessionGrant, holder_key: [u8; 32]) -> Self {
        Self {
            identity: *grant.internal_identity.as_bytes(),
            handle: *grant.handle.as_bytes(),
            handle_digest: *grant.handle.digest().as_bytes(),
            generation: grant.generation.as_u64(),
            connection_nonce: *grant.connection_nonce.as_bytes(),
            generation_nonce: *grant.generation_nonce.as_bytes(),
            holder_key,
        }
    }

    /// The stream session handle.
    pub fn handle(&self) -> SessionHandle {
        SessionHandle::from_bytes(self.handle)
    }

    /// Signer of the family's holder key, which its REST session shares.
    pub fn signer(&self) -> HolderSigner {
        HolderSigner::Mac(Zeroizing::new(self.holder_key))
    }

    /// Signed request frame at an explicit connection sequence (from 0).
    pub fn request_at(&self, sequence: u64, request_id: u32, body: Vec<u8>) -> Vec<u8> {
        let envelope = AuthenticatedRequestEnvelope {
            handle_digest: HandleDigest::from_bytes(self.handle_digest),
            generation: self.generation,
            connection_nonce: self.connection_nonce,
            generation_nonce: self.generation_nonce,
            sequence,
            request_id: Some(request_id),
            body,
        };
        ProofRequestFrame::sign(envelope, &self.signer())
            .and_then(|frame| frame.to_msgpack())
            .expect("encode signed request")
    }

    /// Signed request frame for callers numbering requests 1, 2, 3, …
    /// without gaps on one connection.
    pub fn request(&self, request_id: u32, body: Vec<u8>) -> Vec<u8> {
        let sequence = request_id.checked_sub(1).expect("request ids start at 1");
        self.request_at(u64::from(sequence), request_id, body)
    }
}

impl Deref for HeldSession {
    type Target = [u8; 32];

    fn deref(&self) -> &[u8; 32] {
        &self.identity
    }
}
