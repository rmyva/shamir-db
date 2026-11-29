//! Shared test-only wire client for the v2 SCRAM exchange.
//!
//! Kept in a separate unpublished crate so neither production dependency
//! edges nor the `shamir-connect` public API need test-only additions.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use shamir_connect::common::auth_message::{AuthMessage, AuthMessageInputs};
use shamir_connect::common::identity::{
    build_challenge_identity_input, build_identity_input, verify_challenge_identity,
    verify_identity, ChallengeIdentityTransport,
};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::{build_client_proof, build_server_signature, DerivedKeys};
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;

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

#[derive(Deserialize)]
struct WireAuthOk {
    #[serde(with = "serde_bytes")]
    server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
    #[serde(default, with = "serde_bytes")]
    resumption_ticket: Vec<u8>,
    #[serde(default)]
    resumption_expires_at_ns: u64,
    #[serde(default)]
    server_query_version: u8,
    #[serde(default)]
    rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    kdf_upgrade_required: Option<bool>,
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
/// `exporter` is the connection's TLS exporter for TCP/native WSS.
pub async fn v2_scram_exchange<S>(
    stream: &mut S,
    username: &str,
    password: &[u8],
    exporter: [u8; 32],
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let client_nonce = [0x53; 32];
    let username = NormalizedUsername::from_raw(username).expect("username");
    let init = WireAuthInit {
        user: username.as_str().to_owned(),
        client_nonce: client_nonce.to_vec(),
        binding_mode: BindingMode::TlsExporter.as_u8(),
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
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        tls_exporter_or_zeros: &exporter,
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
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        tls_exporter_or_zeros: &exporter,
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
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        &exporter,
        &auth_message,
        &session_id,
        auth_ok.expires_at_ns,
    );
    assert!(verify_identity(
        &auth_ok_pub_key,
        &identity_input,
        &identity_sig
    ));
    assert_eq!(application_frames, 4, "hello, challenge, proof, auth_ok");
}
