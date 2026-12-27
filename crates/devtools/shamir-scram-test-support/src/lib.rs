//! Shared test-only wire client for the v2 SCRAM exchange.
//!
//! Kept in a separate unpublished crate so neither production dependency
//! edges nor the `shamir-connect` public API need test-only additions.

mod session;

pub use session::{Activation, Binding, HeldSession};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use shamir_connect::common::activation::ActivationClient;
use shamir_connect::common::auth_message::{AuthMessage, AuthMessageInputs};
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::identity::{
    build_challenge_identity_input, build_identity_input, verify_challenge_identity,
    verify_identity, ChallengeIdentityTransport,
};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::{build_client_proof, build_server_signature, DerivedKeys};
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SESSION_AUDIENCE};

const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;

#[derive(Serialize)]
struct WireAuthInit {
    user: String,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
    version: u8,
}

#[derive(Deserialize)]
struct WireChallengeV2 {
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    memory_kb: u32,
    time: u32,
    parallelism: u32,
    argon2_version: u8,
    #[serde(with = "serde_bytes")]
    server_nonce: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    challenge_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    challenge_rotation: Vec<u8>,
}

#[derive(Serialize)]
struct WireClientProof {
    #[serde(with = "serde_bytes")]
    client_proof: Vec<u8>,
}

/// Shared test-only positional decoder for the server's `auth_ok` frame
/// (fixed 11-slot array, field order per shamir-sync `session::wire::AuthOk`:
/// sig, pubkey, id_sig, sid, expires, ticket, ticket_exp, query_version,
/// rotation, kdf, dictionaries).
#[derive(Deserialize)]
pub struct WireAuthOk {
    #[serde(with = "serde_bytes")]
    pub server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub session_id: Vec<u8>,
    pub expires_at_ns: u64,
    #[serde(default, with = "serde_bytes")]
    pub resumption_ticket: Vec<u8>,
    #[serde(default)]
    pub resumption_expires_at_ns: u64,
    #[serde(default)]
    pub server_query_version: u8,
    #[serde(default)]
    pub rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    pub kdf_upgrade_required: Option<bool>,
    #[serde(default)]
    pub dictionaries: Vec<shamir_connect::common::wire::RepoDictionarySnapshot>,
}

/// Decode the server's `auth_ok` frame with the shared [`WireAuthOk`]
/// shape (the strict positional decoder used by every scram-test-support
/// consumer).
pub fn decode_auth_ok(bytes: &[u8]) -> Result<WireAuthOk, rmp_serde::decode::Error> {
    rmp_serde::from_slice(bytes)
}

async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "frame too large"))?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<Vec<u8>> {
    let len = reader.read_u32().await? as usize;
    if len == 0 || len > MAX_FRAME_SIZE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid frame length",
        ));
    }
    let mut payload = vec![0; len];
    reader.read_exact(&mut payload).await?;
    Ok(payload)
}

/// Perform a v2 SCRAM exchange over a caller-provided async byte stream.
///
/// `exporter` is the connection's TLS exporter for TCP/native WSS. Returns the
/// activated session; requests on it start at request id 1.
pub async fn v2_scram_exchange<S>(
    stream: &mut S,
    username: &str,
    password: &[u8],
    exporter: [u8; 32],
) -> HeldSession
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let binding = Binding {
        transport: TransportKind::Tcp,
        mode: BindingMode::TlsExporter,
        exporter,
    };
    v2_scram_exchange_bound(stream, username, password, binding, None).await
}

/// [`v2_scram_exchange`] for another channel binding; `origin` is the browser
/// profile's `Origin`.
pub async fn v2_scram_exchange_bound<S>(
    stream: &mut S,
    username: &str,
    password: &[u8],
    binding: Binding,
    origin: Option<&str>,
) -> HeldSession
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let client_nonce = [0x53; 32];
    let username = NormalizedUsername::from_raw(username).expect("username");
    let init = WireAuthInit {
        user: username.as_str().to_owned(),
        client_nonce: client_nonce.to_vec(),
        binding_mode: binding.mode.as_u8(),
        version: 2,
    };
    let mut application_frames = 0usize;
    write_frame(stream, &rmp_serde::to_vec(&init).expect("encode v2 hello"))
        .await
        .expect("write auth_init");
    application_frames += 1;

    let challenge_bytes = read_frame(stream).await.expect("read v2 challenge");
    application_frames += 1;
    assert_eq!(
        challenge_bytes.first(),
        Some(&0x99),
        "challenge is a fixarray of exactly nine elements"
    );
    let challenge: WireChallengeV2 =
        rmp_serde::from_slice(&challenge_bytes).expect("decode exactly-nine-field challenge");
    let salt: [u8; 16] = challenge.salt.as_slice().try_into().expect("16-byte salt");
    let server_nonce: [u8; 32] = challenge
        .server_nonce
        .as_slice()
        .try_into()
        .expect("32-byte server nonce");
    let server_pub_key: [u8; 32] = challenge
        .server_pub_key
        .as_slice()
        .try_into()
        .expect("32-byte server public key");
    let challenge_sig: [u8; 64] = challenge
        .challenge_sig
        .as_slice()
        .try_into()
        .expect("64-byte challenge signature");
    assert!(
        challenge.challenge_rotation.is_empty(),
        "no rotation is active"
    );
    let kdf_params = KdfParams {
        memory_kb: challenge.memory_kb,
        time: challenge.time,
        parallelism: challenge.parallelism,
        argon2_version: challenge.argon2_version,
    };
    let transport = ChallengeIdentityTransport {
        transport_kind: binding.transport,
        binding_mode: binding.mode,
        tls_exporter_or_zeros: &binding.exporter,
    };
    let challenge_input = build_challenge_identity_input(
        &server_pub_key,
        &client_nonce,
        &server_nonce,
        &salt,
        kdf_params,
        transport,
    );
    assert!(verify_challenge_identity(
        &server_pub_key,
        &challenge_input,
        &challenge_sig
    ));

    let auth_message = AuthMessage::build(AuthMessageInputs {
        username: &username,
        client_nonce: &client_nonce,
        server_nonce: &server_nonce,
        salt: &salt,
        kdf_params,
        transport_kind: binding.transport,
        binding_mode: binding.mode,
        tls_exporter_or_zeros: &binding.exporter,
        supported_version: ProtocolVersion(2),
    })
    .expect("build v2 auth_message");
    let derived = DerivedKeys::derive(password, &salt, &kdf_params).expect("derive SCRAM keys");
    let proof = build_client_proof(&derived.client_key, &derived.stored_key, &auth_message);
    let proof_bytes = rmp_serde::to_vec(&WireClientProof {
        client_proof: proof.to_vec(),
    })
    .expect("encode client proof");
    write_frame(stream, &proof_bytes)
        .await
        .expect("write client proof");
    application_frames += 1;

    let auth_ok_bytes = read_frame(stream)
        .await
        .expect("read auth_ok after valid v2 proof");
    application_frames += 1;
    let auth_ok: WireAuthOk = rmp_serde::from_slice(&auth_ok_bytes).expect("decode auth_ok");
    let _ = (
        &auth_ok.resumption_ticket,
        auth_ok.resumption_expires_at_ns,
        auth_ok.server_query_version,
        &auth_ok.rotation_in_progress,
        auth_ok.kdf_upgrade_required,
        &auth_ok.dictionaries,
    );
    let server_signature: [u8; 32] = auth_ok
        .server_signature
        .as_slice()
        .try_into()
        .expect("32-byte server signature");
    let auth_ok_pub_key: [u8; 32] = auth_ok
        .server_pub_key
        .as_slice()
        .try_into()
        .expect("32-byte auth_ok public key");
    let identity_sig: [u8; 64] = auth_ok
        .identity_sig
        .as_slice()
        .try_into()
        .expect("64-byte identity signature");
    let session_id: [u8; 32] = auth_ok
        .session_id
        .as_slice()
        .try_into()
        .expect("32-byte session id");
    assert_eq!(
        auth_ok_pub_key, server_pub_key,
        "challenge/auth_ok identity continuity"
    );
    assert_eq!(
        server_signature,
        build_server_signature(&derived.server_key, &auth_message),
        "auth_ok proves server accepted SCRAM proof"
    );
    let identity_input = build_identity_input(
        &auth_ok_pub_key,
        binding.transport,
        binding.mode,
        &binding.exporter,
        &auth_message,
        &session_id,
        auth_ok.expires_at_ns,
    );
    assert!(verify_identity(
        &auth_ok_pub_key,
        &identity_input,
        &identity_sig
    ));
    let session_identity = SessionIdentity::from_bytes(session_id);
    let activation =
        ActivationClient::from_auth_message(&derived.client_key, auth_message.as_bytes())
            .expect("derive activation holder key");
    let profile = SessionBindingProfile::new(
        listener_profile_name(binding.transport).to_owned(),
        binding.transport,
        binding.mode,
        binding.exporter,
    );

    let challenge_bytes = read_frame(stream).await.expect("read activation challenge");
    application_frames += 1;
    let challenge =
        ActivationChallengeFrame::decode(&challenge_bytes).expect("decode activation challenge");
    assert_eq!(
        challenge.session_identity, session_identity,
        "activation challenge binds the auth_ok session id"
    );
    let mac = activation.confirm(
        &challenge.challenge.challenge,
        &session_identity,
        SESSION_AUDIENCE,
        origin,
        &profile,
    );
    let confirm = ActivationConfirmFrame {
        challenge: challenge.challenge.challenge,
        mac,
    };
    let confirm_bytes = confirm.encode().expect("encode activation confirm");
    write_frame(stream, &confirm_bytes)
        .await
        .expect("write activation confirm");
    application_frames += 1;

    let grant_bytes = read_frame(stream).await.expect("read activation grant");
    application_frames += 1;
    let grant = ActivationGrantFrame::decode(&grant_bytes).expect("decode activation grant");
    assert_ne!(
        grant.session.handle.as_bytes(),
        &[0u8; 32],
        "activation grant carries a non-zero session handle"
    );
    assert_ne!(
        grant.session.internal_identity.as_bytes(),
        &[0u8; 32],
        "activation grant carries a non-zero family identity"
    );
    assert_eq!(
        application_frames, 7,
        "hello, challenge, proof, auth_ok, activation challenge, activation confirm, activation grant"
    );
    Activation::new(&derived.client_key, &auth_message, session_id, binding).grant(&grant_bytes)
}
