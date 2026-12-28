//! Session-family reconnect tests: concurrent single-winner rotation
//! with predecessor exclusion, the full reconnect wire flow, wrong
//! binding rejection and bad holder proof rejection.

use std::sync::{Arc, Barrier};

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::listener_profile_name;
use shamir_connect::frames::session::SessionFrame;
use shamir_connect::server::family::error::FamilyError;
use shamir_connect::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript,
    verify_reconnect_challenge, ReconnectChallenge, ReconnectRequest,
};
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rotation::ServerIdentityState;
use zeroize::Zeroizing;

use super::support;
use super::support::{
    duplex, enroll_key, expect_close, expect_response, fixture_binding_profile, now_ns, recv_frame,
    request_frame, EchoHandler, FixtureCores, PeerHandle, CREDENTIAL_SEED, SESSION_SEED,
};

const RECONNECT_NONCE: [u8; 32] = [0x33; 32];

/// Direct store-level test: two threads complete the same challenge;
/// exactly one wins the rotation and the predecessor handle is retired.
#[test]
fn concurrent_reconnect_single_winner_and_predecessor_exclusion() {
    let store = Arc::new(SessionFamilyStore::new());
    let identity = Arc::new(ServerIdentityState::from_material(&[13; 32], None, None, 0));
    let holder = HolderSigner::Mac(Zeroizing::new([0x41; 32]));
    let opened = store
        .open_family(
            NewFamily {
                user_id: [0x42; 16],
                credential_id: String::new(),
                credential_epoch: 0,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: fixture_binding_profile(),
                holder: holder.verifying(),
            },
            now_ns(),
        )
        .expect("open family");
    let request = ReconnectRequest {
        handle: opened.handle,
        client_nonce: RECONNECT_NONCE,
        audience: "shamir-db".to_owned(),
        origin: None,
        binding: fixture_binding_profile(),
        server_identity_version: identity.current_version(),
    };
    let challenge_a = store
        .begin_reconnect(
            &request,
            &identity.snapshot_at(now_ns()).current_signer,
            identity.current_version(),
            now_ns(),
        )
        .expect("begin reconnect a");
    let challenge_b = store
        .begin_reconnect(
            &request,
            &identity.snapshot_at(now_ns()).current_signer,
            identity.current_version(),
            now_ns(),
        )
        .expect("begin reconnect b");
    let proof_a = holder.prove(&build_reconnect_proof_transcript(
        &build_reconnect_challenge_transcript(&challenge_a),
    ));
    let proof_b = holder.prove(&build_reconnect_proof_transcript(
        &build_reconnect_challenge_transcript(&challenge_b),
    ));

    let barrier = Arc::new(Barrier::new(2));
    let store_a = Arc::clone(&store);
    let store_b = Arc::clone(&store);
    let (outcome_a, outcome_b) = support::join_two_threads(
        barrier,
        move || store_a.complete_reconnect(&challenge_a, &proof_a, now_ns() + 1),
        move || store_b.complete_reconnect(&challenge_b, &proof_b, now_ns() + 1),
    );
    let winners = [outcome_a.is_ok(), outcome_b.is_ok()]
        .into_iter()
        .filter(|won| *won)
        .count();
    assert_eq!(winners, 1, "exactly one reconnect attempt must win");
    let winner = outcome_a
        .ok()
        .or_else(|| outcome_b.ok())
        .expect("one winner");
    assert_eq!(winner.generation.as_u64(), 2, "the generation must rotate");
    assert!(
        matches!(
            store.admit(&opened.handle, now_ns() + 1),
            Err(FamilyError::UnknownHandle)
        ),
        "the predecessor handle must be excluded"
    );
    assert!(
        store.admit(&winner.handle, now_ns() + 1).is_ok(),
        "the rotated handle must admit"
    );
}

/// Spawn a connection and return its peer.
async fn spawn_conn(cores: &FixtureCores, seen: Arc<std::sync::Mutex<Vec<Vec<u8>>>>) -> PeerHandle {
    let ctx = cores.connection(Arc::new(EchoHandler::new(seen)));
    let (framer, peer) = duplex();
    let _join = FixtureCores::spawn(ctx, framer);
    peer
}

/// Full reconnect wire flow: rotate, serve requests under the new
/// grant and exclude the predecessor handle.
#[tokio::test]
async fn reconnect_flow_rotates_and_serves_requests() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());

    let seen_first = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut first = spawn_conn(&cores, Arc::clone(&seen_first)).await;
    let grant1 = support::key_login(&mut first, &kid, CREDENTIAL_SEED, SESSION_SEED).await;
    let sid = *grant1.grant.internal_identity.as_bytes();
    let primary_login_at = cores
        .session_store
        .lookup(&sid)
        .expect("session row after login")
        .created_at_ns;

    let seen_second = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut second = spawn_conn(&cores, Arc::clone(&seen_second)).await;
    let request_frame_bytes = ReconnectRequestFrame {
        handle: grant1.grant.handle,
        client_nonce: RECONNECT_NONCE,
        audience: "shamir-db".to_owned(),
        origin: None,
        listener_profile: listener_profile_name(TransportKind::Tcp).to_owned(),
        transport_kind: TransportKind::Tcp,
        binding_mode: super::support::FIXTURE_BINDING,
        tls_exporter_or_zeros: super::support::FIXTURE_EXPORTER,
        server_identity_version: cores.identity.current_version(),
    }
    .encode()
    .expect("encode reconnect request");
    second.send_frame(request_frame_bytes).await;
    let challenge = ReconnectChallengeFrame::decode(&recv_frame(&mut second).await)
        .expect("reconnect challenge");
    let lane2 = ReconnectChallenge {
        handle_digest: challenge.handle_digest,
        generation: challenge.generation,
        generation_nonce: challenge.generation_nonce,
        client_nonce: challenge.client_nonce,
        server_nonce: challenge.server_nonce,
        new_connection_nonce: challenge.new_connection_nonce,
        audience: challenge.audience.clone(),
        origin: challenge.origin.clone(),
        binding: SessionBindingProfile::new(
            challenge.listener_profile.clone(),
            challenge.transport_kind,
            challenge.binding_mode,
            challenge.tls_exporter_or_zeros,
        ),
        server_identity_key: challenge.server_identity_key,
        server_identity_version: challenge.server_identity_version,
        expires_at_ns: challenge.expires_at_ns,
        challenge_sig: challenge.challenge_sig,
    };
    assert!(
        verify_reconnect_challenge(&lane2),
        "the reconnect challenge signature must verify"
    );
    let new_holder = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&SESSION_SEED));
    let proof = new_holder.prove(&build_reconnect_proof_transcript(
        &build_reconnect_challenge_transcript(&lane2),
    ));
    second
        .send_frame(
            ReconnectProofFrame { proof }
                .encode()
                .expect("encode reconnect proof"),
        )
        .await;
    let grant_frame =
        ReconnectGrantFrame::decode(&recv_frame(&mut second).await).expect("reconnect grant");
    support::assert_grant_announces_query_range(&grant_frame.session);
    assert_eq!(
        grant_frame.session.internal_identity, grant1.grant.internal_identity,
        "the family identity must survive the rotation"
    );
    assert_ne!(
        grant_frame.session.handle, grant1.grant.handle,
        "the reconnect must mint a fresh handle"
    );
    assert_eq!(
        grant_frame.session.generation.as_u64(),
        grant1.grant.generation.as_u64() + 1,
        "the generation must advance by exactly one"
    );
    assert_ne!(
        grant_frame.session.connection_nonce, grant1.grant.connection_nonce,
        "the connection nonce must rotate"
    );
    assert_eq!(
        cores
            .session_store
            .lookup(&sid)
            .expect("session row after reconnect")
            .created_at_ns,
        primary_login_at,
        "a reconnect must not count as a fresh primary login"
    );

    let body = vec![0x0c, 0x0d];
    second
        .send_frame(request_frame(
            &grant_frame.session,
            &new_holder,
            0,
            21,
            &body,
        ))
        .await;
    match expect_response(&mut second).await {
        SessionFrame::Response(response) => {
            assert_eq!(response.request_id, Some(21));
            assert_eq!(response.res, body);
        }
        other => panic!("expected a response frame, got {other:?}"),
    }
    assert!(
        cores
            .family_store
            .snapshot_for_handle(&grant1.grant.handle)
            .is_none(),
        "the predecessor handle must be gone after rotation"
    );

    // The reconnect detaches the old connection: it closes by itself,
    // without a request from its client.
    let frames = expect_close(&mut first).await;
    assert!(frames.is_empty(), "the old connection must close silently");
    assert!(
        seen_first.lock().expect("seen lock").is_empty(),
        "the retired connection must not dispatch"
    );
    assert_eq!(seen_second.lock().expect("seen lock").len(), 1);
    assert_eq!(
        cores.appender.event_names(),
        ["auth_success", "auth_success"],
        "login and reconnect are both audited"
    );
}

#[tokio::test]
async fn reconnect_rejects_wrong_binding() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());

    let seen_first = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut first = spawn_conn(&cores, seen_first).await;
    let grant1 = support::key_login(&mut first, &kid, CREDENTIAL_SEED, SESSION_SEED).await;

    let seen_second = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut second = spawn_conn(&cores, seen_second).await;
    second
        .send_frame(
            ReconnectRequestFrame {
                handle: grant1.grant.handle,
                client_nonce: RECONNECT_NONCE,
                audience: "shamir-db".to_owned(),
                origin: None,
                listener_profile: listener_profile_name(TransportKind::Tcp).to_owned(),
                transport_kind: TransportKind::Tcp,
                binding_mode: BindingMode::None,
                tls_exporter_or_zeros: [0u8; 32],
                server_identity_version: cores.identity.current_version(),
            }
            .encode()
            .expect("encode reconnect request"),
        )
        .await;
    let frames = expect_close(&mut second).await;
    assert!(
        frames.is_empty(),
        "a binding mismatch must close without any frame"
    );
    assert!(
        cores
            .family_store
            .snapshot_for_handle(&grant1.grant.handle)
            .is_some(),
        "the family must survive a rejected reconnect"
    );
}

#[tokio::test]
async fn reconnect_rejects_bad_holder_proof() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());

    let seen_first = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut first = spawn_conn(&cores, seen_first).await;
    let grant1 = support::key_login(&mut first, &kid, CREDENTIAL_SEED, SESSION_SEED).await;

    let seen_second = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut second = spawn_conn(&cores, seen_second).await;
    second
        .send_frame(
            ReconnectRequestFrame {
                handle: grant1.grant.handle,
                client_nonce: RECONNECT_NONCE,
                audience: "shamir-db".to_owned(),
                origin: None,
                listener_profile: listener_profile_name(TransportKind::Tcp).to_owned(),
                transport_kind: TransportKind::Tcp,
                binding_mode: super::support::FIXTURE_BINDING,
                tls_exporter_or_zeros: super::support::FIXTURE_EXPORTER,
                server_identity_version: cores.identity.current_version(),
            }
            .encode()
            .expect("encode reconnect request"),
        )
        .await;
    let challenge = ReconnectChallengeFrame::decode(&recv_frame(&mut second).await)
        .expect("reconnect challenge");
    let lane2 = ReconnectChallenge {
        handle_digest: challenge.handle_digest,
        generation: challenge.generation,
        generation_nonce: challenge.generation_nonce,
        client_nonce: challenge.client_nonce,
        server_nonce: challenge.server_nonce,
        new_connection_nonce: challenge.new_connection_nonce,
        audience: challenge.audience.clone(),
        origin: challenge.origin.clone(),
        binding: SessionBindingProfile::new(
            challenge.listener_profile.clone(),
            challenge.transport_kind,
            challenge.binding_mode,
            challenge.tls_exporter_or_zeros,
        ),
        server_identity_key: challenge.server_identity_key,
        server_identity_version: challenge.server_identity_version,
        expires_at_ns: challenge.expires_at_ns,
        challenge_sig: challenge.challenge_sig,
    };
    let impostor = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x99; 32]));
    let proof = impostor.prove(&build_reconnect_proof_transcript(
        &build_reconnect_challenge_transcript(&lane2),
    ));
    second
        .send_frame(
            ReconnectProofFrame { proof }
                .encode()
                .expect("encode reconnect proof"),
        )
        .await;
    let frames = expect_close(&mut second).await;
    assert!(
        frames.is_empty(),
        "a bad holder proof must close without a grant"
    );
    assert_eq!(
        cores.appender.event_names(),
        ["auth_success", "auth_failed"]
    );
    assert!(
        cores
            .family_store
            .snapshot_for_handle(&grant1.grant.handle)
            .is_some(),
        "the family must survive a rejected reconnect"
    );
}
