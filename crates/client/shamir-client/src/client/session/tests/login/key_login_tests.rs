//! Key-login acceptance tests: good path, wrong pin, rotation chains,
//! expired challenges — driven through the real `run_key_login` client
//! against a hand-rolled server over duplex pipes. Negative cases must
//! observe NO proof frame at the server. The legacy-grant refusal is driven
//! through the PUBLIC `connect_key_plain` entry point over a loopback TCP
//! listener, because that is where the grant is negotiated.

use std::sync::atomic::AtomicU8;
use std::time::Duration;

use tokio::io::{duplex, split, DuplexStream, ReadHalf};
use tokio::net::TcpListener;

use shamir_connect::common::credential::{CredentialAlgorithm, HolderKind, HolderVerifier};
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, SessionHandle, SessionIdentity,
};
use shamir_connect::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_hello_transcript, KeyLoginChallenge,
    KeyLoginContext, KeyLoginHello,
};
use shamir_connect::common::rotation::build_rotation_proof_input;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::wire::ChallengeRotationPayload;
use shamir_connect::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use shamir_connect::frames::session::{SessionGrant, SESSION_AUDIENCE};
use shamir_connect::server::key_login::{sign_key_login_receipt, KeyLoginServer};
use shamir_transport_tcp::framing::{read_frame, write_frame, FrameError};

use crate::client::session::entry::bound_handshake;
use crate::client::transport::ChannelBinding;
use crate::client::{run_key_login, Client, CredentialKey, KeyConnectOptions, KeyLoginRequest};
use crate::error::{ClientError, IdentityFailure, PendingRotation};
use crate::DEFAULT_HANDSHAKE_TIMEOUT;

const CONNECTION_NONCE: [u8; 32] = [0x51; 32];
const CANONICAL_AUTHORITY: &str = "db.example:7331";
const SERVER_VERSION: u64 = 7;

fn tcp_binding() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::None,
        [0u8; 32],
    )
}

fn now_ns() -> u64 {
    UnixNanos::try_now().expect("clock").as_u64()
}

fn session_grant(now: u64) -> SessionGrant {
    SessionGrant {
        internal_identity: SessionIdentity::from_bytes([0x63; 32]),
        handle: SessionHandle::from_bytes([0x62; 32]),
        generation: Generation::from_u64(9),
        generation_nonce: GenerationNonce::from_bytes([0x64; 32]),
        connection_nonce: ConnectionNonce::from_bytes([0x51; 32]),
        expires_at_ns: now.saturating_add(3600 * 1_000_000_000),
        server_query_version: 5,
        server_min_query_version: Some(5),
        dictionaries: Vec::new(),
    }
}

/// Pre-#2618 peer: the old scalar slot with no announced range.
fn legacy_session_grant(now: u64) -> SessionGrant {
    SessionGrant {
        server_query_version: 2,
        server_min_query_version: None,
        ..session_grant(now)
    }
}

fn handshake_cause(error: &ClientError) -> Option<&shamir_connect::Error> {
    match error {
        ClientError::ServerIdentityChanged(change) => Some(&change.cause),
        ClientError::Handshake {
            source: Some(source),
            ..
        } => source.downcast_ref::<shamir_connect::Error>(),
        _ => None,
    }
}

fn context(identity: &Ed25519Keypair, version: u64) -> KeyLoginContext {
    KeyLoginContext {
        server_identity_key: identity.public_bytes(),
        server_identity_version: version,
        connection_nonce: CONNECTION_NONCE,
        canonical_authority: CANONICAL_AUTHORITY.to_owned(),
        origin: None,
        binding: tcp_binding(),
    }
}

/// The client must send NO proof frame to a refused challenge: the timed
/// read may only observe the deadline elapse or the client's EOF.
async fn expect_no_proof(server_r: &mut ReadHalf<DuplexStream>) {
    let raced = tokio::time::timeout(
        Duration::from_millis(500),
        read_frame(server_r, MAX_PRE_AUTH_FRAME),
    )
    .await;
    assert!(
        matches!(
            raced,
            Err(_) | Ok(Err(FrameError::PeerEof)) | Ok(Err(FrameError::PeerClose))
        ),
        "no proof frame may reach the server for a refused challenge"
    );
}

/// Read + decode the client's hello frame on the server side.
async fn read_hello<R: tokio::io::AsyncRead + Unpin>(server_r: &mut R) -> KeyLoginHello {
    let bytes = read_frame(server_r, MAX_PRE_AUTH_FRAME)
        .await
        .expect("hello read");
    let frame = KeyLoginHelloFrame::decode(&bytes).expect("hello decode");
    assert_eq!(frame.username, "alice");
    assert_eq!(frame.kid, "kid-1");
    assert_eq!(frame.audience, SESSION_AUDIENCE);
    assert_eq!(
        frame.authority, CANONICAL_AUTHORITY,
        "the signed authority is declared"
    );
    assert_ne!(frame.client_nonce, [0u8; 32], "client nonce must be fresh");
    let hello = frame.to_hello();
    assert_eq!(hello.algorithm, CredentialAlgorithm::Ed25519);
    hello
}

/// Happy path: full key login against a real `KeyLoginServer`, pin verified,
/// and the returned holder proves with the ephemeral session key.
#[tokio::test]
async fn key_login_succeeds_and_verifies_the_pinned_server_identity() {
    let identity = Ed25519Keypair::from_seed(&[0x31; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let trusted_pin = sha256(&identity.public_bytes());

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin,
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let hello = read_hello(&mut server_r).await;
        let ctx = context(&identity, SERVER_VERSION);
        let mut state = KeyLoginServer::new();
        let now = now_ns();
        let challenge = state
            .begin(hello.clone(), &ctx, &identity, now)
            .expect("begin");
        let bytes = KeyLoginChallengeFrame::new(CONNECTION_NONCE, challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");

        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("proofs read");
        let proofs = KeyLoginProofsFrame::decode(&bytes).expect("proofs decode");
        let grant = state
            .verify(
                &proofs.challenge_id,
                &CONNECTION_NONCE,
                &credential.public_key(),
                &proofs.proofs.credential_proof,
                &proofs.proofs.session_key_proof,
                now,
            )
            .expect("verify proofs");
        let session = session_grant(now);
        let receipt = sign_key_login_receipt(
            &identity,
            &grant,
            &session.handle,
            &session.internal_identity,
            session.generation.as_u64(),
            session.generation_nonce.as_bytes(),
        );
        let bytes = KeyLoginGrantFrame::from_grant(&grant, receipt, session.clone())
            .encode()
            .expect("grant encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write grant");
        (session, hello.session_signing_key)
    };

    let (result, (session, session_signing_key)) = tokio::join!(client, server);
    let outcome = result.expect("key login");
    assert_eq!(outcome.grant, session);
    assert_eq!(outcome.pinned_hash, sha256(&identity.public_bytes()));
    assert_eq!(outcome.server_identity_version, SERVER_VERSION);
    assert_eq!(outcome.holder.kind(), HolderKind::Ed25519);
    let proof = outcome.holder.prove(b"probe");
    assert_eq!(proof.kind(), HolderKind::Ed25519);
    let verifier = HolderVerifier::Ed25519(session_signing_key);
    assert!(
        verifier.verify(b"probe", &proof),
        "the holder must be the ephemeral session signing key"
    );
}

/// A pre-#2618 peer answers with the legacy SCALAR grant (no announced
/// range): the key login fails with the typed error instead of storing the
/// scalar. This is driven through the PUBLIC `connect_key_plain` entry point
/// over a real loopback TCP listener, because the grant is negotiated in
/// `Client::key_and_assemble`, AFTER `run_key_login` has returned the grant —
/// the wire exchange itself succeeds here and the refusal happens at the
/// negotiating layer.
#[tokio::test]
async fn legacy_scalar_grant_fails_the_key_login_with_the_typed_error() {
    let identity = Ed25519Keypair::from_seed(&[0x31; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let trusted_pin = sha256(&identity.public_bytes());

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");

    // The spawned server owns its own copy of the credential: it verifies the
    // proofs against the credential's public key while the client signs with
    // its own.
    let server_credential = credential.clone();
    let server_task = tokio::spawn(async move {
        let (tcp, _peer) = listener.accept().await.expect("accept client");
        let (mut server_r, mut server_w) = split(tcp);
        let hello = read_hello(&mut server_r).await;
        let ctx = context(&identity, SERVER_VERSION);
        let mut state = KeyLoginServer::new();
        let now = now_ns();
        let challenge = state
            .begin(hello.clone(), &ctx, &identity, now)
            .expect("begin");
        let bytes = KeyLoginChallengeFrame::new(CONNECTION_NONCE, challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");

        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("proofs read");
        let proofs = KeyLoginProofsFrame::decode(&bytes).expect("proofs decode");
        let grant = state
            .verify(
                &proofs.challenge_id,
                &CONNECTION_NONCE,
                &server_credential.public_key(),
                &proofs.proofs.credential_proof,
                &proofs.proofs.session_key_proof,
                now,
            )
            .expect("verify proofs");
        let session = legacy_session_grant(now);
        let receipt = sign_key_login_receipt(
            &identity,
            &grant,
            &session.handle,
            &session.internal_identity,
            session.generation.as_u64(),
            session.generation_nonce.as_bytes(),
        );
        let bytes = KeyLoginGrantFrame::from_grant(&grant, receipt, session.clone())
            .encode()
            .expect("grant encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write grant");
    });

    let opts = KeyConnectOptions::new(
        addr,
        "localhost".to_owned(),
        "alice".to_owned(),
        "kid-1".to_owned(),
        credential,
        trusted_pin,
        CANONICAL_AUTHORITY.to_owned(),
    );
    let result = Client::connect_key_plain(opts).await;
    let Err(error) = result else {
        panic!("legacy scalar grant must fail the key login at connect");
    };
    match error {
        ClientError::QueryVersionIncompatible {
            client_min: 5,
            client_max: 5,
            server_min: None,
            server_max: Some(2),
        } => {}
        other => panic!("expected QueryVersionIncompatible, got {other:?}"),
    }
    server_task.await.expect("server task");
}

/// A wrong pinned identity must be refused BEFORE any proof is disclosed.
#[tokio::test]
async fn key_login_wrong_pin_refuses_before_any_proof() {
    let identity = Ed25519Keypair::from_seed(&[0x31; 32]);
    let other = Ed25519Keypair::from_seed(&[0x32; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let client_pin = sha256(&other.public_bytes());

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: client_pin,
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let hello = read_hello(&mut server_r).await;
        let ctx = context(&identity, SERVER_VERSION);
        let mut state = KeyLoginServer::new();
        let challenge = state
            .begin(hello, &ctx, &identity, now_ns())
            .expect("begin");
        let bytes = KeyLoginChallengeFrame::new(CONNECTION_NONCE, challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client, server);
    let Err(error) = result else {
        panic!("wrong pin must fail the key login");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::ServerIdentityChanged)
        ),
        "expected ServerIdentityChanged, got {error:?}"
    );
    assert!(
        matches!(&error, ClientError::ServerIdentityChanged(change)
            if change.reason == IdentityFailure::PinMismatch),
        "{error:?}"
    );
    assert!(
        !format!("{error}").contains(&"41".repeat(32)),
        "error must not leak the credential seed hex"
    );
}

/// Server side of a manual (non-`KeyLoginServer`) key login: read hello,
/// build and sign a challenge (with an optional rotation chain), send it,
/// and return the hello plus challenge transcript for proof verification.
macro_rules! manual_server_challenge {
    ($server_r:expr, $server_w:expr, $identity:expr, $version:expr, $rotation:expr,
     $server_nonce:expr, $challenge_id:expr, $expires:expr) => {{
        let hello = read_hello($server_r).await;
        let ctx = context($identity, $version);
        let hello_transcript = build_key_login_hello_transcript(&hello, &ctx);
        let challenge_transcript = build_key_login_challenge_transcript(
            &hello_transcript,
            $server_nonce,
            $challenge_id,
            $expires,
        );
        let mut challenge = KeyLoginChallenge {
            server_nonce: *$server_nonce,
            challenge_id: *$challenge_id,
            expires_at_ns: $expires,
            server_identity_key: $identity.public_bytes(),
            server_identity_version: $version,
            challenge_rotation: $rotation,
            challenge_sig: [0u8; 64],
        };
        challenge.challenge_sig = $identity.sign(&challenge_transcript);
        let bytes = KeyLoginChallengeFrame::new(CONNECTION_NONCE, challenge)
            .encode()
            .expect("challenge encode");
        write_frame($server_w, &bytes)
            .await
            .expect("write challenge");
        (hello, challenge_transcript)
    }};
}

/// A VALID rotation chain is not taken silently: the key login stops before
/// any proof and hands both pins to the caller, as password login does.
#[tokio::test]
async fn valid_rotation_chain_is_reported_to_the_caller_before_any_proof() {
    let new_identity = Ed25519Keypair::from_seed(&[0x61; 32]);
    let prev_identity = Ed25519Keypair::from_seed(&[0x62; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let client_pin = sha256(&prev_identity.public_bytes());
    let now = now_ns();
    let transition_until_ns = now + 3600 * 1_000_000_000;
    let expires_at_ns = now + 60 * 1_000_000_000;
    let server_nonce = [0x21u8; 32];
    let challenge_id = [0x22u8; 16];

    let rotation_proof = prev_identity.sign(&build_rotation_proof_input(
        &prev_identity.public_bytes(),
        &new_identity.public_bytes(),
        transition_until_ns,
    ));
    let rotation = ChallengeRotationPayload {
        previous_pub: prev_identity.public_bytes(),
        transition_until_ns,
        rotation_proof,
    };

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: client_pin,
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let (_hello, _transcript) = manual_server_challenge!(
            &mut server_r,
            &mut server_w,
            &new_identity,
            8,
            Some(rotation),
            &server_nonce,
            &challenge_id,
            expires_at_ns
        );
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client, server);
    let Err(error) = result else {
        panic!("a rotated server identity must not be accepted silently");
    };
    match error {
        ClientError::ServerIdentityChanged(change) => {
            let new_pin = sha256(&new_identity.public_bytes());
            assert_eq!(change.presented_pin, Some(new_pin));
            assert_eq!(
                change.rotation,
                Some(PendingRotation {
                    previous_pin: client_pin,
                    new_pin,
                    transition_until_ns,
                })
            );
        }
        other => panic!("expected a pending rotation, got {other:?}"),
    }
}

/// A corrupted rotation-proof signature must be refused BEFORE any proof.
#[tokio::test]
async fn corrupted_rotation_proof_is_refused() {
    let new_identity = Ed25519Keypair::from_seed(&[0x61; 32]);
    let prev_identity = Ed25519Keypair::from_seed(&[0x62; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let client_pin = sha256(&prev_identity.public_bytes());
    let now = now_ns();
    let transition_until_ns = now + 3600 * 1_000_000_000;
    let expires_at_ns = now + 60 * 1_000_000_000;
    let server_nonce = [0x21u8; 32];
    let challenge_id = [0x22u8; 16];

    let mut rotation_proof = prev_identity.sign(&build_rotation_proof_input(
        &prev_identity.public_bytes(),
        &new_identity.public_bytes(),
        transition_until_ns,
    ));
    rotation_proof[0] ^= 0xff;
    let rotation = ChallengeRotationPayload {
        previous_pub: prev_identity.public_bytes(),
        transition_until_ns,
        rotation_proof,
    };

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: client_pin,
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let (_hello, _transcript) = manual_server_challenge!(
            &mut server_r,
            &mut server_w,
            &new_identity,
            8,
            Some(rotation),
            &server_nonce,
            &challenge_id,
            expires_at_ns
        );
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client, server);
    let Err(error) = result else {
        panic!("corrupted rotation proof must fail");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::ServerIdentityChanged)
        ),
        "expected ServerIdentityChanged, got {error:?}"
    );
}

/// A rotation chain signed by an UNKNOWN previous key is refused before any
/// proof is disclosed.
#[tokio::test]
async fn rotation_chain_from_an_unknown_previous_key_is_refused() {
    let new_identity = Ed25519Keypair::from_seed(&[0x61; 32]);
    let prev_identity = Ed25519Keypair::from_seed(&[0x62; 32]);
    let other_identity = Ed25519Keypair::from_seed(&[0x63; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let client_pin = sha256(&prev_identity.public_bytes());
    let now = now_ns();
    let transition_until_ns = now + 3600 * 1_000_000_000;
    let expires_at_ns = now + 60 * 1_000_000_000;
    let server_nonce = [0x21u8; 32];
    let challenge_id = [0x22u8; 16];

    let rotation_proof = other_identity.sign(&build_rotation_proof_input(
        &other_identity.public_bytes(),
        &new_identity.public_bytes(),
        transition_until_ns,
    ));
    let rotation = ChallengeRotationPayload {
        previous_pub: other_identity.public_bytes(),
        transition_until_ns,
        rotation_proof,
    };

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: client_pin,
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let (_hello, _transcript) = manual_server_challenge!(
            &mut server_r,
            &mut server_w,
            &new_identity,
            8,
            Some(rotation),
            &server_nonce,
            &challenge_id,
            expires_at_ns
        );
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client, server);
    let Err(error) = result else {
        panic!("unknown previous key must fail");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::ServerIdentityChanged)
        ),
        "expected ServerIdentityChanged, got {error:?}"
    );
}

/// An expired challenge is refused (AuthFailed) before any proof is sent.
#[tokio::test]
async fn expired_key_login_challenge_is_refused_before_any_proof() {
    let identity = Ed25519Keypair::from_seed(&[0x31; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);
    let client_pin = sha256(&identity.public_bytes());
    let now = now_ns();
    let expires_at_ns = now.saturating_sub(1);
    let server_nonce = [0x21u8; 32];
    let challenge_id = [0x22u8; 16];

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: client_pin,
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let (_hello, _transcript) = manual_server_challenge!(
            &mut server_r,
            &mut server_w,
            &identity,
            SERVER_VERSION,
            None,
            &server_nonce,
            &challenge_id,
            expires_at_ns
        );
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client, server);
    let Err(error) = result else {
        panic!("expired challenge must fail");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::AuthFailed)
        ),
        "expected AuthFailed, got {error:?}"
    );
}

/// `CredentialKey::from_hex` errors are typed, and valid hex round-trips.
#[test]
fn credential_hex_errors_are_typed() {
    match CredentialKey::from_hex("zz") {
        Err(ClientError::InvalidCredential(reason)) => {
            assert!(!reason.is_empty(), "typed refusal reason must be present");
        }
        other => panic!("expected InvalidCredential, got {other:?}"),
    }
    let key = CredentialKey::from_hex(&"11".repeat(32)).expect("valid hex");
    assert_eq!(key.fingerprint_hex().len(), 64);
}

#[test]
fn an_unset_authority_signs_the_dialled_endpoint() {
    let mut options = KeyConnectOptions {
        addr: "192.0.2.10:7331".parse().expect("addr"),
        server_name: "DB.Example.com".to_owned(),
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        credential: CredentialKey::from_seed([0x22; 32]),
        trusted_pin: [0x47; 32],
        canonical_authority: String::new(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    };
    assert_eq!(options.authority_to_sign(), "db.example.com:7331");

    // Loopback listeners default to their address, whatever the TLS name.
    options.addr = "127.0.0.1:7331".parse().expect("addr");
    assert_eq!(options.authority_to_sign(), "127.0.0.1:7331");

    options.canonical_authority = CANONICAL_AUTHORITY.to_owned();
    assert_eq!(options.authority_to_sign(), CANONICAL_AUTHORITY);
}

/// The pinned key with a signature it did not make is not a pin mismatch.
#[tokio::test]
async fn key_login_bad_challenge_signature_is_named() {
    let identity = Ed25519Keypair::from_seed(&[0x31; 32]);
    let credential = CredentialKey::from_seed([0x41; 32]);

    let (client_io, server_io) = duplex(64 * 1024);
    let (mut client_r, mut client_w) = split(client_io);
    let (mut server_r, mut server_w) = split(server_io);

    let client = async {
        let request = KeyLoginRequest {
            username: "alice".to_owned(),
            kid: "kid-1".to_owned(),
            credential: &credential,
            binding: ChannelBinding::tcp_plain(),
            trusted_pin: sha256(&identity.public_bytes()),
            canonical_authority: CANONICAL_AUTHORITY.to_owned(),
            origin: None,
            phase: None,
        };
        run_key_login(&mut client_r, &mut client_w, request).await
    };

    let server = async {
        let hello = read_hello(&mut server_r).await;
        let ctx = context(&identity, SERVER_VERSION);
        let mut state = KeyLoginServer::new();
        let mut challenge = state
            .begin(hello, &ctx, &identity, now_ns())
            .expect("begin");
        challenge.challenge_sig[0] ^= 1;
        let bytes = KeyLoginChallengeFrame::new(CONNECTION_NONCE, challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client, server);
    let Err(ClientError::ServerIdentityChanged(change)) = result else {
        panic!("a signature the key did not make must fail as an identity change");
    };
    assert_eq!(change.reason, IdentityFailure::IdentitySigInvalid);
}

/// Every login has a deadline unless its option is zero.
#[tokio::test(start_paused = true)]
async fn a_login_has_a_default_deadline() {
    let phase = AtomicU8::new(0);
    let never = std::future::pending::<Result<(), ClientError>>();
    match bound_handshake(None, &phase, never).await {
        Err(ClientError::HandshakeTimeout(budget, _)) => {
            assert_eq!(budget, DEFAULT_HANDSHAKE_TIMEOUT);
        }
        other => panic!("expected HandshakeTimeout, got {other:?}"),
    }
    let never = std::future::pending::<Result<(), ClientError>>();
    let unbounded = bound_handshake(Some(Duration::ZERO), &phase, never);
    assert!(tokio::time::timeout(Duration::from_secs(3600), unbounded)
        .await
        .is_err());
}
