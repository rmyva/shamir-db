//! Drives `run_scram` over an in-memory duplex pipe against an emulated SCRAM
//! server for both channel-binding shapes (TCP + TLS exporter, Unix + none).

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use crate::client::transport::{ChannelBinding, WireAuthInit, WireChallenge, WireClientProof};
use crate::client::{run_scram, ScramOutcome, ScramRequest};
use crate::error::{ClientError, IdentityFailure};
use shamir_connect::common::credential::HolderKind;
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, SessionHandle, SessionIdentity,
};
use shamir_connect::common::identity::{
    build_challenge_identity_input, ChallengeIdentityTransport,
};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::{build_client_proof, DerivedKeys};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::common::wire::RotationInProgressWire;
use shamir_connect::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SessionGrant, SESSION_AUDIENCE};
use shamir_connect::server::activation::{ActivationBinding, ActivationServer};
use shamir_connect::server::{
    AuthInitView, IdentitySnapshot, ListenerPolicy, ProofOutcome, ServerHandshake, ServerSecrets,
    UserRecord,
};
use tokio::io::{split, AsyncWriteExt};

const TEST_EXPORTER: [u8; 32] = [0x5A; 32];
const LOW_KDF: KdfParams = KdfParams {
    memory_kb: 19_456,
    time: 2,
    parallelism: 1,
    argon2_version: 0x13,
};

#[derive(Clone, Copy)]
enum ChallengeCase {
    TamperedSignature,
    ForeignSignedKey,
    V1Layout,
    MalformedOuter,
    WrongExporter,
    SubstituteSalt,
    SubstituteMemory,
    SubstituteNonce,
    SubstitutePublicKey,
    /// A genuine server, but no pin and no `accept_new_host`.
    UnknownServer,
}

async fn run_negative_case(case: ChallengeCase) {
    let (client_end, server_end) = tokio::io::duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_end);
    let (mut server_r, mut server_w) = split(server_end);
    let phase = AtomicU8::new(0);
    let server = async move {
        let init: WireAuthInit = rmp_serde::from_slice(&read_frame(&mut server_r).await).unwrap();
        assert_eq!(init.version, 2);
        let client_nonce: [u8; 32] = init.client_nonce.as_slice().try_into().unwrap();
        let key = if matches!(case, ChallengeCase::ForeignSignedKey) {
            Ed25519Keypair::from_seed(&[8; 32])
        } else {
            Ed25519Keypair::from_seed(&[9; 32])
        };
        let server_nonce = [0x33; 32];
        let salt = [0x44; 16];
        let exporter = if matches!(case, ChallengeCase::WrongExporter) {
            [0x5B; 32]
        } else {
            TEST_EXPORTER
        };
        let input = build_challenge_identity_input(
            &key.public_bytes(),
            &client_nonce,
            &server_nonce,
            &salt,
            LOW_KDF,
            ChallengeIdentityTransport {
                transport_kind: TransportKind::Tcp,
                binding_mode: BindingMode::TlsExporter,
                tls_exporter_or_zeros: &exporter,
            },
        );
        let mut signature = key.sign(&input);
        if matches!(case, ChallengeCase::TamperedSignature) {
            signature[0] ^= 1;
        }
        let frame = if matches!(case, ChallengeCase::V1Layout) {
            #[derive(serde::Serialize)]
            struct V1Challenge {
                #[serde(with = "serde_bytes")]
                salt: Vec<u8>,
                memory_kb: u32,
                time: u32,
                parallelism: u32,
                argon2_version: u8,
                #[serde(with = "serde_bytes")]
                server_nonce: Vec<u8>,
            }
            rmp_serde::to_vec(&V1Challenge {
                salt: salt.to_vec(),
                memory_kb: LOW_KDF.memory_kb,
                time: LOW_KDF.time,
                parallelism: LOW_KDF.parallelism,
                argon2_version: LOW_KDF.argon2_version,
                server_nonce: server_nonce.to_vec(),
            })
            .unwrap()
        } else if matches!(case, ChallengeCase::MalformedOuter) {
            vec![0x81, 0xa1, b'x']
        } else {
            let mut wire = WireChallenge {
                salt: salt.to_vec(),
                memory_kb: LOW_KDF.memory_kb,
                time: LOW_KDF.time,
                parallelism: LOW_KDF.parallelism,
                argon2_version: LOW_KDF.argon2_version,
                server_nonce: server_nonce.to_vec(),
                server_pub_key: key.public_bytes().to_vec(),
                challenge_sig: signature.to_vec(),
                challenge_rotation: Vec::new(),
            };
            match case {
                ChallengeCase::SubstituteSalt => wire.salt[0] ^= 1,
                ChallengeCase::SubstituteMemory => wire.memory_kb += 1,
                ChallengeCase::SubstituteNonce => wire.server_nonce[0] ^= 1,
                ChallengeCase::SubstitutePublicKey => wire.server_pub_key[0] ^= 1,
                _ => {}
            }
            rmp_serde::to_vec(&wire).unwrap()
        };
        write_frame(&mut server_w, &frame).await;
        match shamir_transport_tcp::framing::read_frame(&mut server_r, 64 * 1024).await {
            Ok(payload) => payload.len(),
            Err(
                shamir_transport_tcp::framing::FrameError::PeerEof
                | shamir_transport_tcp::framing::FrameError::PeerClose,
            ) => 0,
            Err(error) => panic!("unexpected peer read error: {error}"),
        }
    };
    let binding = ChannelBinding::tcp_tls_exporter(TEST_EXPORTER);
    let client = async {
        let result = run_scram(
            &mut client_r,
            &mut client_w,
            ScramRequest {
                username: NormalizedUsername::from_raw("scram-pin-negative").unwrap(),
                binding,
                trusted_pin: (!matches!(case, ChallengeCase::UnknownServer))
                    .then(|| sha256(&Ed25519Keypair::from_seed(&[9; 32]).public_bytes())),
                protocol_version: ProtocolVersion(2),
                accept_new_host: false,
                password: PASSWORD,
                origin: None,
                phase: Some(&phase),
            },
        )
        .await;
        client_w
            .shutdown()
            .await
            .expect("close client write half after challenge result");
        result
    };
    let (payload_bytes, result) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap();
    assert_eq!(
        payload_bytes, 0,
        "no application payload may follow the rejected challenge"
    );
    match result {
        Err(ClientError::UnknownServer { presented_pin })
            if matches!(case, ChallengeCase::UnknownServer) =>
        {
            assert_eq!(
                presented_pin,
                sha256(&Ed25519Keypair::from_seed(&[9; 32]).public_bytes())
            );
        }
        Err(ClientError::Handshake {
            source: Some(source),
            ..
        }) => {
            assert!(
                matches!(
                    case,
                    ChallengeCase::V1Layout | ChallengeCase::MalformedOuter
                ),
                "an identity case must report a changed identity, got {source}"
            );
            let typed = source
                .downcast_ref::<shamir_connect::Error>()
                .expect("typed shamir_connect handshake error");
            assert!(
                matches!(typed, shamir_connect::Error::ChallengeLayout),
                "expected ChallengeLayout, got {typed:?}"
            );
        }
        Err(ClientError::ServerIdentityChanged(change)) => {
            assert!(
                !matches!(
                    case,
                    ChallengeCase::V1Layout | ChallengeCase::MalformedOuter
                ),
                "a layout case is not an identity refusal"
            );
            assert!(
                matches!(change.cause, shamir_connect::Error::ServerIdentityChanged),
                "expected ServerIdentityChanged, got {change:?}"
            );
            // Only a genuine signature of another key is a pin mismatch.
            let reason = if matches!(case, ChallengeCase::ForeignSignedKey) {
                IdentityFailure::PinMismatch
            } else {
                IdentityFailure::IdentitySigInvalid
            };
            assert_eq!(change.reason, reason);
        }
        Ok(_) => panic!("expected typed handshake error, got a completed handshake"),
        Err(other) => panic!("expected typed handshake error, got {other:?}"),
    }
    // PHASE_SCRAM is currently 3; keep this assertion local because the
    // production constant is intentionally scoped to `crate::client`.
    assert_eq!(
        phase.load(Ordering::Relaxed),
        3,
        "challenge rejection must remain in PHASE_SCRAM before PHASE_KDF"
    );
}

#[tokio::test]
async fn scram_unknown_server_is_reported_with_its_pin_and_sends_no_proof() {
    run_negative_case(ChallengeCase::UnknownServer).await;
}

#[tokio::test]
async fn scram_pin_tampered_challenge_signature_sends_no_proof() {
    run_negative_case(ChallengeCase::TamperedSignature).await;
}

#[tokio::test]
async fn scram_pin_foreign_signed_key_sends_no_proof() {
    run_negative_case(ChallengeCase::ForeignSignedKey).await;
}

#[tokio::test]
async fn scram_pin_v1_challenge_to_v2_hello_is_rejected_without_proof() {
    run_negative_case(ChallengeCase::V1Layout).await;
}

#[tokio::test]
async fn scram_pin_malformed_outer_layout_is_rejected_without_proof() {
    run_negative_case(ChallengeCase::MalformedOuter).await;
}

#[tokio::test]
async fn scram_pin_wrong_exporter_signature_sends_no_proof() {
    run_negative_case(ChallengeCase::WrongExporter).await;
}

#[tokio::test]
async fn scram_pin_substituted_signed_salt_sends_no_proof() {
    run_negative_case(ChallengeCase::SubstituteSalt).await;
}

#[tokio::test]
async fn scram_pin_substituted_signed_memory_sends_no_proof() {
    run_negative_case(ChallengeCase::SubstituteMemory).await;
}

#[tokio::test]
async fn scram_pin_substituted_signed_nonce_sends_no_proof() {
    run_negative_case(ChallengeCase::SubstituteNonce).await;
}

#[tokio::test]
async fn scram_pin_substituted_signed_public_key_sends_no_proof() {
    run_negative_case(ChallengeCase::SubstitutePublicKey).await;
}

const PASSWORD: &[u8] = b"correct horse battery staple";
const SALT: [u8; 16] = [5; 16];
const KDF: KdfParams = KdfParams {
    memory_kb: 19_456,
    time: 2,
    parallelism: 1,
    argon2_version: 0x13,
};
const SESSION_MAX_AGE_NS: u64 = 60_000_000_000;
const SERVER_QUERY_VERSION: u8 = 5;

async fn read_frame<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Vec<u8> {
    shamir_transport_tcp::framing::read_frame(reader, 64 * 1024)
        .await
        .expect("read frame")
}

async fn write_frame<W: tokio::io::AsyncWrite + Unpin>(writer: &mut W, bytes: &[u8]) {
    shamir_transport_tcp::framing::write_frame(writer, bytes)
        .await
        .expect("write frame");
}

/// Emulated SCRAM server; returns the session id it issued together with the
/// activation grant it minted.
/// Client-side mirror of the auth_ok positional wire shape (the production
/// `WireAuthOk` cannot be constructed from tests).
#[derive(serde::Serialize)]
struct AuthOkWire {
    #[serde(with = "serde_bytes")]
    server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
    #[serde(with = "serde_bytes")]
    resumption_ticket: Vec<u8>,
    resumption_expires_at_ns: u64,
    server_query_version: u8,
    rotation_in_progress: Option<RotationInProgressWire>,
    kdf_upgrade_required: Option<bool>,
    dictionaries: Vec<shamir_connect::common::wire::RepoDictionarySnapshot>,
}

/// The query-version range the emulated server puts in its grant.
#[derive(Clone, Copy)]
enum GrantSlot {
    /// Legacy scalar: the old single version, no announced range.
    Scalar(u8),
    /// The announced `[min, max]` range.
    Range(u8, u8),
}

async fn run_server<R, W>(
    reader: &mut R,
    writer: &mut W,
    transport_kind: TransportKind,
    binding_mode: BindingMode,
    exporter: [u8; 32],
    grant_slot: GrantSlot,
) -> ([u8; 32], SessionGrant)
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let init: WireAuthInit =
        rmp_serde::from_slice(&read_frame(reader).await).expect("typed auth_init");
    assert_eq!(init.binding_mode, binding_mode as u8);
    assert_eq!(init.version, ProtocolVersion(2).as_u8());
    let username = NormalizedUsername::from_raw(&init.user).expect("normalize username");
    let client_nonce: [u8; 32] = init
        .client_nonce
        .as_slice()
        .try_into()
        .expect("client nonce width");
    let salt = SALT;
    let keys = DerivedKeys::derive(PASSWORD, &salt, &KDF).expect("derive SCRAM keys");
    let record = UserRecord {
        salt,
        stored_key: keys.stored_key,
        server_key: keys.server_key,
        kdf_params: KDF,
        tickets_invalid_before_ns: 0,
    };
    let secrets = ServerSecrets {
        server_secret: [1; 32],
        lockout_secret: [2; 32],
    };
    let handshake = ServerHandshake::new(
        ListenerPolicy::new(binding_mode),
        transport_kind,
        &secrets,
        AuthInitView {
            user: username.clone(),
            client_nonce,
            binding_mode,
            version: init.version,
        },
        exporter,
        KDF,
        |_| Some(record),
    )
    .expect("construct ServerHandshake");
    let identity_snapshot = IdentitySnapshot::single(Ed25519Keypair::from_seed(&[9; 32]));
    let challenge = handshake
        .challenge_signed(&identity_snapshot)
        .expect("signed challenge");
    let challenge_rotation = challenge.challenge_rotation.map(|rotation| {
        shamir_connect::common::wire::ChallengeRotationWire {
            previous_pub: rotation.previous_pub.to_vec(),
            transition_until_ns: rotation.transition_until_ns,
            rotation_proof: rotation.rotation_proof.to_vec(),
        }
    });
    let challenge_sig = challenge.challenge_sig.unwrap();
    let challenge_wire = WireChallenge {
        salt: challenge.salt.to_vec(),
        memory_kb: challenge.kdf_params.memory_kb,
        time: challenge.kdf_params.time,
        parallelism: challenge.kdf_params.parallelism,
        argon2_version: challenge.kdf_params.argon2_version,
        server_nonce: challenge.server_nonce.to_vec(),
        server_pub_key: challenge.server_pub_key.unwrap().to_vec(),
        challenge_sig: challenge_sig.to_vec(),
        challenge_rotation: challenge_rotation
            .map(|rotation| rotation.encode().expect("encode rotation"))
            .unwrap_or_default(),
    };
    write_frame(
        writer,
        &rmp_serde::to_vec(&challenge_wire).expect("serialize challenge"),
    )
    .await;

    let auth_message = shamir_connect::common::AuthMessage::build(
        shamir_connect::common::auth_message::AuthMessageInputs {
            username: &username,
            client_nonce: &client_nonce,
            server_nonce: &challenge.server_nonce,
            salt: &challenge.salt,
            kdf_params: challenge.kdf_params,
            transport_kind,
            binding_mode,
            tls_exporter_or_zeros: &exporter,
            // v2 transcript is derived from the explicit hello version.
            supported_version: ProtocolVersion(2),
        },
    )
    .expect("build auth message");
    let client_keys = DerivedKeys::derive(PASSWORD, &challenge.salt, &challenge.kdf_params)
        .expect("derive client keys");
    let expected_proof = build_client_proof(
        &client_keys.client_key,
        &client_keys.stored_key,
        &auth_message,
    );
    let wire_proof: WireClientProof =
        rmp_serde::from_slice(&read_frame(reader).await).expect("typed client proof");
    let proof: [u8; 32] = wire_proof
        .client_proof
        .as_slice()
        .try_into()
        .expect("proof width");
    assert_eq!(proof, expected_proof);
    let ProofOutcome::Accepted(auth_ok) = handshake
        .verify_proof(&proof, &identity_snapshot, SESSION_MAX_AGE_NS)
        .expect("verify SCRAM")
    else {
        panic!("valid proof rejected");
    };
    let typed = AuthOkWire {
        server_signature: auth_ok.server_signature.to_vec(),
        server_pub_key: auth_ok.server_pub_key.to_vec(),
        identity_sig: auth_ok.identity_sig.to_vec(),
        session_id: auth_ok.session_id.to_vec(),
        expires_at_ns: auth_ok.expires_at_ns,
        resumption_ticket: Vec::new(),
        resumption_expires_at_ns: 0,
        server_query_version: SERVER_QUERY_VERSION,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
        dictionaries: Vec::new(),
    };
    write_frame(
        writer,
        &rmp_serde::to_vec(&typed).expect("serialize auth_ok"),
    )
    .await;

    // Lane-2 activation exchange: challenge → confirm → grant.
    let activation_identity = SessionIdentity::from_bytes(auth_ok.session_id);
    let profile = SessionBindingProfile::new(
        listener_profile_name(transport_kind).to_owned(),
        transport_kind,
        binding_mode,
        exporter,
    );
    let now_ns = UnixNanos::try_now().expect("system clock").as_u64();
    let mut activation = ActivationServer::new();
    let challenge = activation
        .begin(
            &client_keys.client_key,
            auth_message.as_bytes(),
            &ActivationBinding {
                session_identity: &activation_identity,
                audience: SESSION_AUDIENCE,
                origin: None,
                profile: &profile,
            },
            now_ns,
        )
        .expect("activation begin");
    write_frame(
        writer,
        &ActivationChallengeFrame {
            challenge,
            session_identity: activation_identity,
        }
        .encode()
        .expect("encode activation challenge"),
    )
    .await;
    let confirm = ActivationConfirmFrame::decode(&read_frame(reader).await)
        .expect("decode activation confirm");
    activation
        .confirm(&confirm.challenge, &confirm.mac, now_ns)
        .expect("activation confirm");
    let (grant_max, grant_min) = match grant_slot {
        GrantSlot::Range(min, max) => (max, Some(min)),
        GrantSlot::Scalar(scalar) => (scalar, None),
    };
    let grant = SessionGrant {
        internal_identity: SessionIdentity::try_generate().expect("internal identity"),
        handle: SessionHandle::try_generate().expect("session handle"),
        generation: Generation::INITIAL,
        generation_nonce: GenerationNonce::try_generate().expect("generation nonce"),
        connection_nonce: ConnectionNonce::try_generate().expect("connection nonce"),
        expires_at_ns: now_ns.saturating_add(3_600_000_000_000),
        server_query_version: grant_max,
        server_min_query_version: grant_min,
        dictionaries: Vec::new(),
    };
    write_frame(
        writer,
        &ActivationGrantFrame {
            session: grant.clone(),
        }
        .encode()
        .expect("encode activation grant"),
    )
    .await;
    (auth_ok.session_id, grant)
}

async fn run_binding(
    transport_kind: TransportKind,
    binding_mode: BindingMode,
    exporter: [u8; 32],
    binding: ChannelBinding,
) {
    let outcome = run_binding_slot(
        transport_kind,
        binding_mode,
        exporter,
        binding,
        GrantSlot::Range(SERVER_QUERY_VERSION, SERVER_QUERY_VERSION),
    )
    .await
    .expect("run_scram succeeds");
    assert_eq!(outcome.holder.kind(), HolderKind::Mac);
    // The stored value is the NEGOTIATED major, not the announced scalar.
    assert_eq!(outcome.server_query_version, SERVER_QUERY_VERSION);
    assert_eq!(outcome.grant.server_query_version, SERVER_QUERY_VERSION);
}

async fn run_binding_slot(
    transport_kind: TransportKind,
    binding_mode: BindingMode,
    exporter: [u8; 32],
    binding: ChannelBinding,
    grant_slot: GrantSlot,
) -> Result<ScramOutcome, ClientError> {
    let (client_end, server_end) = tokio::io::duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_end);
    let (mut server_r, mut server_w) = split(server_end);

    let server = run_server(
        &mut server_r,
        &mut server_w,
        transport_kind,
        binding_mode,
        exporter,
        grant_slot,
    );
    // Exercises production run_scram v2 identity verification on each binding.
    let client = async {
        run_scram(
            &mut client_r,
            &mut client_w,
            ScramRequest {
                username: NormalizedUsername::from_raw("scram-binding").unwrap(),
                binding,
                trusted_pin: None,
                protocol_version: ProtocolVersion(2),
                accept_new_host: true,
                password: PASSWORD,
                origin: None,
                phase: None,
            },
        )
        .await
    };

    let (_session, outcome) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(server, client)
    })
    .await
    .expect("SCRAM exchange timed out");
    outcome
}

#[tokio::test]
async fn scram_completes_with_tcp_tls_exporter_binding() {
    run_binding(
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5A; 32],
        ChannelBinding::tcp_tls_exporter([0x5A; 32]),
    )
    .await;
}

#[tokio::test]
async fn scram_completes_with_unix_none_binding() {
    run_binding(
        TransportKind::Unix,
        BindingMode::None,
        [0u8; 32],
        ChannelBinding::ipc(),
    )
    .await;
}

#[tokio::test]
async fn scram_completes_with_ws_browser_binding() {
    run_binding(
        TransportKind::WebSocket,
        BindingMode::TlsNoExport,
        [0u8; 32],
        ChannelBinding::ws_browser(),
    )
    .await;
}

// ── #2618 regressions: the grant slot is a negotiated range ────────────────

/// `ChannelBinding::ipc()` is not a `const fn`, so the plain shape is built
/// by this helper instead of a `const`.
fn plain_binding() -> (TransportKind, BindingMode, [u8; 32], ChannelBinding) {
    (
        TransportKind::Unix,
        BindingMode::None,
        [0u8; 32],
        ChannelBinding::ipc(),
    )
}

/// A server with a HIGHER ceiling still logs in: the negotiated major is the
/// highest common version, here the client's own max.
#[tokio::test]
async fn scram_with_a_higher_server_ceiling_negotiates_the_client_max() {
    let (kind, mode, exporter, binding) = plain_binding();
    let outcome = run_binding_slot(kind, mode, exporter, binding, GrantSlot::Range(5, 9))
        .await
        .expect("overlapping range must log in");
    assert_eq!(outcome.server_query_version, 5);
}

/// Overlapping ranges pick the highest common version: client [5,5] vs
/// server [2,7] negotiates 5.
#[tokio::test]
async fn scram_with_overlapping_ranges_negotiates_the_highest_common() {
    let (kind, mode, exporter, binding) = plain_binding();
    let outcome = run_binding_slot(kind, mode, exporter, binding, GrantSlot::Range(2, 7))
        .await
        .expect("overlapping range must log in");
    assert_eq!(outcome.server_query_version, 5);
}

/// Disjoint ranges fail the login with the typed error that names both
/// ranges — before any request could be sent.
#[tokio::test]
async fn scram_with_disjoint_ranges_fails_with_the_typed_error() {
    let (kind, mode, exporter, binding) = plain_binding();
    let outcome = run_binding_slot(kind, mode, exporter, binding, GrantSlot::Range(2, 4)).await;
    let Err(error) = outcome else {
        panic!("disjoint range must refuse the login");
    };
    assert!(matches!(
        error,
        ClientError::QueryVersionIncompatible {
            client_min: 5,
            client_max: 5,
            server_min: Some(2),
            server_max: Some(4),
        }
    ));
}

/// A legacy SCALAR grant announces no range: the login fails with the typed
/// error (the emulated server cannot send a literal nil slot, but the scalar
/// decodes to the same `min = None` shape the nil slot produces).
#[tokio::test]
async fn scram_with_a_legacy_scalar_grant_fails_with_the_typed_error() {
    let (kind, mode, exporter, binding) = plain_binding();
    let outcome = run_binding_slot(kind, mode, exporter, binding, GrantSlot::Scalar(2)).await;
    let Err(error) = outcome else {
        panic!("legacy scalar grant must refuse the login");
    };
    assert!(matches!(
        error,
        ClientError::QueryVersionIncompatible {
            client_min: 5,
            client_max: 5,
            server_min: None,
            server_max: Some(2),
        }
    ));
}
