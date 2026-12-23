use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::Barrier;
use std::thread;

use zeroize::Zeroizing;

use crate::common::credential::{HolderProof, HolderSigner};
use crate::common::crypto::Ed25519Keypair;
use crate::common::handle::SessionHandle;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::family::cell::Detach;
use crate::server::family::error::FamilyError;
use crate::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript,
    verify_reconnect_challenge, ReconnectChallenge, ReconnectRequest, RECONNECT_CHALLENGE_TTL_NS,
};
use crate::server::family::snapshot::{FamilyLimits, NewFamily, ReconnectOutcome};
use crate::server::family::store::SessionFamilyStore;

const NOW: u64 = 1_000_000;
const IDENTITY_VERSION: u64 = 7;

fn profile_with_exporter(exporter_byte: u8) -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [exporter_byte; 32],
    )
}

fn ed_signer(seed: u8) -> HolderSigner {
    HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[seed; 32]))
}

fn new_family_with(holder_signer: &HolderSigner) -> NewFamily {
    NewFamily {
        user_id: [0x01; 16],
        credential_id: "kid-1".to_owned(),
        credential_epoch: 1,
        audience: "shamir-db".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile_with_exporter(0x5a),
        holder: holder_signer.verifying(),
    }
}

fn open_ed_family() -> (
    SessionFamilyStore,
    SessionHandle,
    HolderSigner,
    Ed25519Keypair,
) {
    let store = SessionFamilyStore::new();
    let holder_signer = ed_signer(0x41);
    let opened = store
        .open_family(new_family_with(&holder_signer), NOW)
        .unwrap();
    let identity = Ed25519Keypair::from_seed(&[0x61; 32]);
    (store, opened.handle, holder_signer, identity)
}

fn reconnect_request(handle: &SessionHandle) -> ReconnectRequest {
    ReconnectRequest {
        handle: *handle,
        client_nonce: [0x33; 32],
        audience: "shamir-db".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile_with_exporter(0x9b),
        server_identity_version: 7,
    }
}

fn begin_challenge(
    store: &SessionFamilyStore,
    handle: &SessionHandle,
    identity: &Ed25519Keypair,
    now_ns: u64,
) -> ReconnectChallenge {
    let request = reconnect_request(handle);
    store
        .begin_reconnect(&request, identity, IDENTITY_VERSION, now_ns)
        .unwrap()
}

fn holder_proof_for(challenge: &ReconnectChallenge, holder_signer: &HolderSigner) -> HolderProof {
    let challenge_transcript = build_reconnect_challenge_transcript(challenge);
    let proof_transcript = build_reconnect_proof_transcript(&challenge_transcript);
    holder_signer.prove(&proof_transcript)
}

#[test]
fn reconnect_happy_path_ed25519_and_mac_holders() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let challenge = begin_challenge(&store, &handle, &identity, NOW);
    assert!(verify_reconnect_challenge(&challenge));
    assert!(NOW < challenge.expires_at_ns);

    let proof = holder_proof_for(&challenge, &holder_signer);
    let outcome = store
        .complete_reconnect(&challenge, &proof, NOW + 1)
        .unwrap();
    assert_ne!(outcome.handle, handle);
    assert_eq!(outcome.generation.as_u64(), 2);
    assert_ne!(
        outcome.generation_nonce.as_bytes(),
        &challenge.generation_nonce
    );
    assert_eq!(
        outcome.connection_nonce.as_bytes(),
        &challenge.new_connection_nonce
    );

    let snapshot = store.snapshot_for_handle(&outcome.handle).unwrap();
    assert_eq!(snapshot.binding.tls_exporter_or_zeros, [0x9b; 32]);
    assert_eq!(snapshot.origin.as_deref(), Some("https://shamir.example"));
    assert_eq!(snapshot.created_at_ns, NOW);
    assert_eq!(snapshot.audience, "shamir-db");
    assert!(matches!(
        store.admit(&handle, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
    let permit = store.admit(&outcome.handle, NOW + 1).unwrap();
    drop(permit);

    let mac_holder_signer = HolderSigner::Mac(Zeroizing::new([0x41; 32]));
    let store = SessionFamilyStore::new();
    let opened = store
        .open_family(new_family_with(&mac_holder_signer), NOW)
        .unwrap();
    let challenge = begin_challenge(&store, &opened.handle, &identity, NOW);
    let proof = holder_proof_for(&challenge, &mac_holder_signer);
    let outcome = store
        .complete_reconnect(&challenge, &proof, NOW + 1)
        .unwrap();
    assert_eq!(outcome.generation.as_u64(), 2);
}

#[test]
fn challenge_signature_binds_every_field() {
    let (store, handle, _holder_signer, identity) = open_ed_family();
    let challenge = begin_challenge(&store, &handle, &identity, NOW);

    let mut mutated = challenge.clone();
    mutated.server_nonce[0] ^= 0x01;
    assert!(!verify_reconnect_challenge(&mutated));

    let mut mutated = challenge.clone();
    mutated.generation += 1;
    assert!(!verify_reconnect_challenge(&mutated));

    let mut mutated = challenge.clone();
    mutated.expires_at_ns += 1;
    assert!(!verify_reconnect_challenge(&mutated));

    let mut mutated = challenge.clone();
    mutated.audience = "other-audience".to_owned();
    assert!(!verify_reconnect_challenge(&mutated));

    let mut mutated = challenge.clone();
    mutated.binding.binding_mode = BindingMode::None;
    assert!(!verify_reconnect_challenge(&mutated));

    let mut mutated = challenge;
    mutated.origin = Some("https://other.example".to_owned());
    assert!(!verify_reconnect_challenge(&mutated));
}

#[test]
fn holder_substitution_and_stolen_digest_rejected() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let challenge = begin_challenge(&store, &handle, &identity, NOW);

    let wrong_holder_proof = holder_proof_for(&challenge, &ed_signer(0x42));
    assert!(matches!(
        store.complete_reconnect(&challenge, &wrong_holder_proof, NOW + 1),
        Err(FamilyError::ProofRejected)
    ));
    let snapshot = store.snapshot_for_handle(&handle).unwrap();
    assert_eq!(snapshot.generation.as_u64(), 1);
    assert!(store.admit(&handle, NOW + 1).is_ok());

    let mut stolen = challenge.clone();
    stolen.handle_digest = SessionHandle::from_bytes([0x99; 32]).digest();
    let proof = holder_proof_for(&challenge, &holder_signer);
    assert!(matches!(
        store.complete_reconnect(&stolen, &proof, NOW + 1),
        Err(FamilyError::UnknownHandle) | Err(FamilyError::StaleGeneration)
    ));

    let mac_holder_signer = HolderSigner::Mac(Zeroizing::new([0x41; 32]));
    let wrong_kind_proof = holder_proof_for(&challenge, &mac_holder_signer);
    assert!(matches!(
        store.complete_reconnect(&challenge, &wrong_kind_proof, NOW + 1),
        Err(FamilyError::ProofRejected)
    ));
}

#[test]
fn replay_is_rejected_once_winner_publishes() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let challenge = begin_challenge(&store, &handle, &identity, NOW);
    let proof = holder_proof_for(&challenge, &holder_signer);
    let first = store
        .complete_reconnect(&challenge, &proof, NOW + 1)
        .unwrap();
    assert!(matches!(
        store.complete_reconnect(&challenge, &proof, NOW + 1),
        Err(FamilyError::StaleGeneration) | Err(FamilyError::UnknownHandle)
    ));
    assert!(matches!(
        store.admit(&handle, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
    assert_eq!(first.generation.as_u64(), 2);
}

#[test]
fn expired_challenge_is_rejected_without_touching_family() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let challenge = begin_challenge(&store, &handle, &identity, NOW);
    let proof = holder_proof_for(&challenge, &holder_signer);
    assert!(matches!(
        store.complete_reconnect(&challenge, &proof, NOW + RECONNECT_CHALLENGE_TTL_NS + 1),
        Err(FamilyError::Expired)
    ));
    assert!(store.admit(&handle, NOW + 1).is_ok());
}

#[test]
fn reconnect_binds_audience_origin_and_binding_mode() {
    let (store, handle, _holder_signer, identity) = open_ed_family();

    let mut wrong_audience = reconnect_request(&handle);
    wrong_audience.audience = "other-audience".to_owned();
    assert!(matches!(
        store.begin_reconnect(&wrong_audience, &identity, IDENTITY_VERSION, NOW),
        Err(FamilyError::ProofRejected)
    ));

    let mut downgraded = reconnect_request(&handle);
    downgraded.binding.binding_mode = BindingMode::None;
    assert!(matches!(
        store.begin_reconnect(&downgraded, &identity, IDENTITY_VERSION, NOW),
        Err(FamilyError::ProofRejected)
    ));

    let challenge = begin_challenge(&store, &handle, &identity, NOW);
    let holder_signer = ed_signer(0x41);
    let proof = holder_proof_for(&challenge, &holder_signer);
    let mut mutated = challenge.clone();
    mutated.binding.binding_mode = BindingMode::None;
    assert!(matches!(
        store.complete_reconnect(&mutated, &proof, NOW + 1),
        Err(FamilyError::ProofRejected)
    ));

    let mut mutated = challenge.clone();
    mutated.origin = Some("https://other.example".to_owned());
    assert!(matches!(
        store.complete_reconnect(&mutated, &proof, NOW + 1),
        Err(FamilyError::ProofRejected)
    ));

    for origin in [Some("https://other.example".to_owned()), None] {
        let mut other_origin = reconnect_request(&handle);
        other_origin.origin = origin;
        assert!(matches!(
            store.begin_reconnect(&other_origin, &identity, IDENTITY_VERSION, NOW),
            Err(FamilyError::ProofRejected)
        ));
    }

    // A fresh TLS connection has another exporter; that alone is accepted.
    let mut fresh_exporter = reconnect_request(&handle);
    fresh_exporter.binding = profile_with_exporter(0x9b);
    assert!(store
        .begin_reconnect(&fresh_exporter, &identity, IDENTITY_VERSION, NOW)
        .is_ok());
}

#[test]
fn reconnect_race_admits_exactly_one_winner() {
    let store = Arc::new(SessionFamilyStore::new());
    let holder_signer = ed_signer(0x41);
    let identity = Ed25519Keypair::from_seed(&[0x61; 32]);
    let opened = store
        .open_family(new_family_with(&holder_signer), NOW)
        .unwrap();
    let challenge = begin_challenge(&store, &opened.handle, &identity, NOW);
    let proof = holder_proof_for(&challenge, &holder_signer);

    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        let challenge = challenge.clone();
        let proof = proof.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            store.complete_reconnect(&challenge, &proof, NOW + 1)
        }));
    }
    let mut winners = Vec::new();
    let mut losers = 0;
    for handle in handles {
        match handle.join().unwrap() {
            Ok(outcome) => winners.push(outcome),
            Err(_) => losers += 1,
        }
    }
    assert_eq!(winners.len(), 1);
    assert_eq!(losers, 7);
    assert_eq!(store.family_count(), 1);

    let winner: ReconnectOutcome = winners.remove(0);
    assert_eq!(winner.generation.as_u64(), 2);
    assert!(store.admit(&winner.handle, NOW + 1).is_ok());
    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
}

#[test]
fn begin_reconnect_rejects_revoked_and_expired_families() {
    let (store, handle, _holder_signer, identity) = open_ed_family();
    assert!(store.revoke_by_handle(&handle));
    let request = reconnect_request(&handle);
    assert!(matches!(
        store.begin_reconnect(&request, &identity, IDENTITY_VERSION, NOW),
        Err(FamilyError::Revoked) | Err(FamilyError::UnknownHandle)
    ));

    let limits = FamilyLimits {
        idle_ttl_ns: 100,
        ..FamilyLimits::default()
    };
    let store = SessionFamilyStore::with_limits(limits);
    let holder_signer = ed_signer(0x41);
    let opened = store
        .open_family(new_family_with(&holder_signer), NOW)
        .unwrap();
    let request = reconnect_request(&opened.handle);
    assert!(matches!(
        store.begin_reconnect(&request, &identity, IDENTITY_VERSION, NOW + 101),
        Err(FamilyError::Expired)
    ));
}

#[test]
fn reconnect_challenge_signs_the_server_identity_and_version() {
    let (store, handle, _holder_signer, identity) = open_ed_family();
    let mut request = reconnect_request(&handle);
    request.server_identity_version = 99;
    let challenge = store
        .begin_reconnect(&request, &identity, IDENTITY_VERSION, NOW)
        .unwrap();
    assert_eq!(
        challenge.server_identity_version, IDENTITY_VERSION,
        "the server states its own version, not the client's claim"
    );

    let mut other_version = challenge.clone();
    other_version.server_identity_version = IDENTITY_VERSION + 1;
    assert!(!verify_reconnect_challenge(&other_version));

    let mut other_key = challenge.clone();
    other_key.server_identity_key = Ed25519Keypair::from_seed(&[0x62; 32]).public_bytes();
    assert_ne!(
        build_reconnect_challenge_transcript(&other_key),
        build_reconnect_challenge_transcript(&challenge)
    );
}

fn counting_binding(store: &SessionFamilyStore, handle: &SessionHandle) -> Arc<AtomicUsize> {
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    assert!(store.bind_connection(handle, move |detach| {
        assert_eq!(detach, Detach::Superseded);
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    fired
}

#[test]
fn reconnect_supersedes_the_previous_connection_exactly_once() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let first = counting_binding(&store, &handle);

    // A rotation keeps the connection: nothing is superseded.
    let rotated = store.rotate(&handle, NOW + 1).unwrap();
    assert_eq!(first.load(Ordering::SeqCst), 0);

    let challenge = begin_challenge(&store, &rotated.handle, &identity, NOW + 2);
    let proof = holder_proof_for(&challenge, &holder_signer);
    let outcome = store
        .complete_reconnect(&challenge, &proof, NOW + 3)
        .unwrap();
    assert_eq!(first.load(Ordering::SeqCst), 1);
    assert!(
        !store.bind_connection(&rotated.handle, |_| {}),
        "a retired handle binds nothing"
    );

    let second = counting_binding(&store, &outcome.handle);
    let challenge = begin_challenge(&store, &outcome.handle, &identity, NOW + 4);
    let proof = holder_proof_for(&challenge, &holder_signer);
    store
        .complete_reconnect(&challenge, &proof, NOW + 5)
        .unwrap();
    assert_eq!(second.load(Ordering::SeqCst), 1);
    assert_eq!(first.load(Ordering::SeqCst), 1);
}

#[test]
fn an_ended_family_refuses_the_reconnect_already_running() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    assert!(store.bind_connection(&handle, move |detach| {
        assert_eq!(detach, Detach::Ended);
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let challenge = begin_challenge(&store, &handle, &identity, NOW + 1);
    let proof = holder_proof_for(&challenge, &holder_signer);
    let family = store.family_ids_of_user(&[0x01; 16]);
    assert_eq!(family.len(), 1);

    assert!(store.end_family(&family[0]));
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert!(store
        .complete_reconnect(&challenge, &proof, NOW + 2)
        .is_err());
    assert!(store
        .begin_reconnect(
            &reconnect_request(&handle),
            &identity,
            IDENTITY_VERSION,
            NOW + 3
        )
        .is_err());
    assert!(!store.bind_connection(&handle, |_| {}));

    assert!(!store.end_family(&family[0]), "ending twice is a no-op");
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert_eq!(store.family_count(), 0);
}

#[test]
fn a_reconnected_family_ends_the_new_connection_only() {
    let (store, handle, holder_signer, identity) = open_ed_family();
    let old = counting_binding(&store, &handle);
    let challenge = begin_challenge(&store, &handle, &identity, NOW + 1);
    let proof = holder_proof_for(&challenge, &holder_signer);
    let outcome = store
        .complete_reconnect(&challenge, &proof, NOW + 2)
        .unwrap();
    assert_eq!(old.load(Ordering::SeqCst), 1);
    let ended = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&ended);
    assert!(store.bind_connection(&outcome.handle, move |detach| {
        assert_eq!(detach, Detach::Ended);
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    assert!(store.end_family(&outcome.internal_identity));
    assert_eq!(ended.load(Ordering::SeqCst), 1);
    assert_eq!(old.load(Ordering::SeqCst), 1);
}
