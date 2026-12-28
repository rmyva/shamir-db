//! Reconnect acceptance tests: the full `reconnect_exchange` check ladder
//! (signature → pin → expiry/nonce/generation → binding) against a
//! hand-rolled server over duplex pipes. Negative cases must observe NO
//! proof frame at the server.

use std::time::Duration;

use zeroize::Zeroizing;

use tokio::io::{duplex, DuplexStream};

use shamir_connect::common::credential::HolderVerifier;
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, SessionHandle, SessionIdentity,
};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SessionGrant, SESSION_AUDIENCE};
use shamir_connect::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript, ReconnectChallenge,
};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::DbRequest;
use shamir_transport_tcp::framing::{read_frame, write_frame, FrameError, MAX_FRAME_SIZE_DEFAULT};

use crate::client::transport::ChannelBinding;
use crate::client::{
    LifecycleHooks, TestRequestFrame, TEST_GENERATION, TEST_GENERATION_NONCE, TEST_HANDLE,
    TEST_HOLDER_KEY, TEST_INTERNAL_IDENTITY,
};
use crate::error::ClientError;
use crate::{Client, DbResponse};

const SERVER_VERSION: u64 = 7;
const SERVER_NONCE: [u8; 32] = [0x34; 32];
const NEW_CONNECTION_NONCE: [u8; 32] = [0x35; 32];
const NEW_HANDLE: [u8; 32] = [0x99; 32];
const NEW_GENERATION_NONCE: [u8; 32] = [0x66; 32];

fn now_ns() -> u64 {
    UnixNanos::try_now().expect("clock").as_u64()
}

fn tcp_binding() -> SessionBindingProfile {
    SessionBindingProfile::new(
        listener_profile_name(TransportKind::Tcp).to_owned(),
        TransportKind::Tcp,
        BindingMode::None,
        [0u8; 32],
    )
}

fn build_challenge(
    server_key: &Ed25519Keypair,
    client_nonce: [u8; 32],
    generation: u64,
    expires_at_ns: u64,
) -> ReconnectChallenge {
    let mut challenge = ReconnectChallenge {
        handle_digest: SessionHandle::from_bytes(TEST_HANDLE).digest(),
        generation,
        generation_nonce: TEST_GENERATION_NONCE,
        client_nonce,
        server_nonce: SERVER_NONCE,
        new_connection_nonce: NEW_CONNECTION_NONCE,
        audience: SESSION_AUDIENCE.to_owned(),
        origin: None,
        binding: tcp_binding(),
        server_identity_key: server_key.public_bytes(),
        server_identity_version: SERVER_VERSION,
        expires_at_ns,
        challenge_sig: [0u8; 64],
    };
    challenge.challenge_sig = server_key.sign(&build_reconnect_challenge_transcript(&challenge));
    challenge
}

fn challenge_frame(challenge: &ReconnectChallenge) -> ReconnectChallengeFrame {
    ReconnectChallengeFrame {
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
    }
}

/// The timed read may only observe the deadline elapse or the client's EOF.
async fn expect_no_proof(server_r: &mut DuplexStream) {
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
        "no reconnect proof may reach the server for a refused challenge"
    );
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

/// Read + decode the client's reconnect request on the server side.
fn read_request(bytes: &[u8]) -> ReconnectRequestFrame {
    let request = ReconnectRequestFrame::decode(bytes).expect("reconnect request decode");
    assert_eq!(request.handle.as_bytes(), &TEST_HANDLE);
    assert_eq!(request.audience, SESSION_AUDIENCE);
    assert!(request.origin.is_none());
    assert_eq!(
        request.listener_profile,
        listener_profile_name(TransportKind::Tcp)
    );
    assert_eq!(request.transport_kind, TransportKind::Tcp);
    assert_eq!(request.binding_mode, BindingMode::None);
    assert_eq!(request.tls_exporter_or_zeros, [0u8; 32]);
    assert_eq!(request.server_identity_version, SERVER_VERSION);
    assert_ne!(request.client_nonce, [0u8; 32]);
    request
}

fn new_session_grant(now: u64) -> SessionGrant {
    SessionGrant {
        internal_identity: SessionIdentity::from_bytes(TEST_INTERNAL_IDENTITY),
        handle: SessionHandle::from_bytes(NEW_HANDLE),
        generation: Generation::from_u64(TEST_GENERATION + 1),
        generation_nonce: GenerationNonce::from_bytes(NEW_GENERATION_NONCE),
        connection_nonce: ConnectionNonce::from_bytes(NEW_CONNECTION_NONCE),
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
        ..new_session_grant(now)
    }
}

/// Old (dead) pipes the reconnecting client was built over.
fn old_pipes() -> (DuplexStream, DuplexStream, DuplexStream, DuplexStream) {
    let (old_c2s_client, old_c2s_server) = duplex(64);
    let (old_s2c_client, old_s2c_server) = duplex(64);
    (
        old_c2s_client,
        old_c2s_server,
        old_s2c_client,
        old_s2c_server,
    )
}

#[tokio::test]
async fn reconnect_replaces_the_generation_after_a_verified_proof() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let mut client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    client.set_account_for_test("alice");
    let (mut c2s_client, c2s_server) = duplex(64 * 1024);
    let (mut s2c_client, s2c_server) = duplex(64 * 1024);

    let server_task = tokio::spawn(async move {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let request_bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&request_bytes);
        let challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION,
            now + 60 * 1_000_000_000,
        );
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");

        let proof_bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("proof");
        let proof = ReconnectProofFrame::decode(&proof_bytes).expect("proof decode");
        let verifier = HolderVerifier::Mac(Zeroizing::new(TEST_HOLDER_KEY));
        let transcript =
            build_reconnect_proof_transcript(&build_reconnect_challenge_transcript(&challenge));
        assert!(
            verifier.verify(&transcript, &proof.proof),
            "the holder proof must verify over the reconnect transcripts"
        );

        let grant = new_session_grant(now);
        let bytes = ReconnectGrantFrame { session: grant }
            .encode()
            .expect("grant encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write grant");

        let frame_bytes = read_frame(&mut server_r, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resumed request");
        let frame = TestRequestFrame::from_msgpack(&frame_bytes).expect("proof frame");
        assert!(frame.proof_valid());
        assert_eq!(
            frame.handle_digest,
            *SessionHandle::from_bytes(NEW_HANDLE).digest().as_bytes()
        );
        assert_eq!(frame.generation, TEST_GENERATION + 1);
        assert_eq!(frame.connection_nonce, NEW_CONNECTION_NONCE);
        assert_eq!(frame.generation_nonce, NEW_GENERATION_NONCE);
        assert_eq!(frame.sequence, 0);
        assert_eq!(
            frame.req,
            wire_encode(&DbRequest::Ping).expect("ping encode")
        );

        let payload = wire_encode(&DbResponse::Pong).expect("pong encode");
        let bytes = ResponseEnvelope::ok(frame.request_id, payload)
            .to_msgpack()
            .expect("response encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write response");
    });

    let meta = client
        .reconnect_exchange(
            &mut s2c_client,
            &mut c2s_client,
            ChannelBinding::tcp_plain(),
            None,
        )
        .await
        .expect("reconnect");
    assert_eq!(meta.internal_identity, TEST_INTERNAL_IDENTITY);
    assert_eq!(meta.handle, NEW_HANDLE);
    assert_eq!(meta.generation, TEST_GENERATION + 1);
    assert_eq!(meta.generation_nonce, NEW_GENERATION_NONCE);
    assert_eq!(meta.connection_nonce, NEW_CONNECTION_NONCE);
    assert_eq!(meta.server_query_version, 5);
    assert_eq!(meta.pinned_hash, client_pin);
    assert_eq!(meta.server_identity_version, SERVER_VERSION);
    assert!(meta.origin.is_none());
    // A reconnected client still knows whose session it holds.
    assert_eq!(meta.account.as_deref(), Some("alice"));

    let next = Client::assemble_for_test(s2c_client, c2s_client, meta);
    next.ping().await.expect("ping on the resumed session");
    server_task.await.expect("server task");
}

/// A pre-#2618 peer answers the reconnect with the legacy SCALAR grant (no
/// announced range): the reconnect fails with the typed error instead of
/// storing the scalar. The harness cannot observe the wire after the
/// refusal, so only the error is asserted.
#[tokio::test]
async fn legacy_scalar_grant_fails_the_reconnect_with_the_typed_error() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (mut c2s_client, c2s_server) = duplex(64 * 1024);
    let (mut s2c_client, s2c_server) = duplex(64 * 1024);

    let server_task = tokio::spawn(async move {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let request_bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&request_bytes);
        let challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION,
            now + 60 * 1_000_000_000,
        );
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");

        let proof_bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("proof");
        let proof = ReconnectProofFrame::decode(&proof_bytes).expect("proof decode");
        let verifier = HolderVerifier::Mac(Zeroizing::new(TEST_HOLDER_KEY));
        let transcript =
            build_reconnect_proof_transcript(&build_reconnect_challenge_transcript(&challenge));
        assert!(
            verifier.verify(&transcript, &proof.proof),
            "the holder proof must verify over the reconnect transcripts"
        );

        let grant = legacy_session_grant(now);
        let bytes = ReconnectGrantFrame { session: grant }
            .encode()
            .expect("grant encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write grant");
    });

    let result = client
        .reconnect_exchange(
            &mut s2c_client,
            &mut c2s_client,
            ChannelBinding::tcp_plain(),
            None,
        )
        .await;
    let Err(error) = result else {
        panic!("legacy scalar grant must fail the reconnect");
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

#[tokio::test]
async fn reconnect_with_a_stale_generation_requires_primary_login() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&bytes);
        let challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION + 1,
            now + 60 * 1_000_000_000,
        );
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("stale generation must require primary login");
    };
    assert!(
        matches!(error, ClientError::PrimaryLoginRequired),
        "stale generation must require primary login: {error:?}"
    );
}

#[tokio::test]
async fn reconnect_with_an_expired_challenge_requires_primary_login() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&bytes);
        let challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION,
            now.saturating_sub(1),
        );
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("expired challenge must require primary login");
    };
    assert!(
        matches!(error, ClientError::PrimaryLoginRequired),
        "expired challenge must require primary login: {error:?}"
    );
}

#[tokio::test]
async fn reconnect_after_the_server_closed_asks_for_primary_login() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        read_request(&bytes);
        drop(server_w);
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("server EOF must require primary login");
    };
    assert!(
        matches!(error, ClientError::PrimaryLoginRequired),
        "server EOF must require primary login: {error:?}"
    );
}

#[tokio::test]
async fn reconnect_with_a_wrong_pin_refuses_before_any_proof() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&Ed25519Keypair::from_seed(&[0x52; 32]).public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&bytes);
        let challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION,
            now + 60 * 1_000_000_000,
        );
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("wrong pin must fail the reconnect");
    };
    assert!(
        matches!(&error, ClientError::ServerIdentityChanged(change) if change.rotation.is_none()),
        "expected a changed identity, got {error:?}"
    );
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::ServerIdentityChanged)
        ),
        "expected ServerIdentityChanged, got {error:?}"
    );
}

#[tokio::test]
async fn reconnect_with_a_changed_identity_version_refuses_before_any_proof() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&bytes);
        let mut challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION,
            now + 60 * 1_000_000_000,
        );
        // Correctly signed by the pinned key, but for another version.
        challenge.server_identity_version = SERVER_VERSION + 1;
        challenge.challenge_sig =
            server_key.sign(&build_reconnect_challenge_transcript(&challenge));
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("a changed identity version must fail the reconnect");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::ServerIdentityChanged)
        ),
        "expected ServerIdentityChanged, got {error:?}"
    );
}

#[tokio::test]
async fn reconnect_with_a_bad_challenge_signature_refuses_before_any_proof() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let signer = Ed25519Keypair::from_seed(&[0x53; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&bytes);
        let mut challenge = build_challenge(
            &signer,
            request.client_nonce,
            TEST_GENERATION,
            now + 60 * 1_000_000_000,
        );
        // Claim the pinned identity key AFTER signing: the transcript does
        // not cover `server_identity_key`, so the signature stays over the
        // same bytes but fails under the claimed key.
        challenge.server_identity_key = server_key.public_bytes();
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("bad challenge signature must fail");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::ServerSignatureInvalid)
        ),
        "expected ServerSignatureInvalid, got {error:?}"
    );
}

#[tokio::test]
async fn reconnect_binding_mismatch_is_refused() {
    let server_key = Ed25519Keypair::from_seed(&[0x51; 32]);
    let client_pin = sha256(&server_key.public_bytes());
    let now = now_ns();

    let (old_c2s_client, _old_c2s_server, old_s2c_client, _old_s2c_server) = old_pipes();
    let client = Client::for_test_with_pin(
        old_s2c_client,
        old_c2s_client,
        LifecycleHooks::default(),
        client_pin,
        SERVER_VERSION,
        None,
    );
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);

    let client_fut = async {
        let mut reader = s2c_client;
        let mut writer = c2s_client;
        client
            .reconnect_exchange(&mut reader, &mut writer, ChannelBinding::tcp_plain(), None)
            .await
    };

    let server = async {
        let mut server_r = c2s_server;
        let mut server_w = s2c_server;
        let bytes = read_frame(&mut server_r, MAX_PRE_AUTH_FRAME)
            .await
            .expect("request");
        let request = read_request(&bytes);
        let mut challenge = build_challenge(
            &server_key,
            request.client_nonce,
            TEST_GENERATION,
            now + 60 * 1_000_000_000,
        );
        // Diverge the listener profile and RE-SIGN so only the binding check
        // (not the signature check) refuses the challenge.
        challenge.binding.listener_profile = "other".to_owned();
        challenge.challenge_sig =
            server_key.sign(&build_reconnect_challenge_transcript(&challenge));
        let bytes = challenge_frame(&challenge)
            .encode()
            .expect("challenge encode");
        write_frame(&mut server_w, &bytes)
            .await
            .expect("write challenge");
        expect_no_proof(&mut server_r).await;
    };

    let (result, ()) = tokio::join!(client_fut, server);
    let Err(error) = result else {
        panic!("binding mismatch must fail the reconnect");
    };
    assert!(
        matches!(
            handshake_cause(&error),
            Some(shamir_connect::Error::AuthFailed)
        ),
        "expected AuthFailed, got {error:?}"
    );
}
