use zeroize::Zeroizing;

use crate::common::credential::{HolderProof, HolderSigner};
use crate::common::crypto::Ed25519Keypair;
use crate::common::handle::SessionHandle;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript, ReconnectRequest,
};
use crate::server::family::snapshot::NewFamily;
use crate::server::family::store::SessionFamilyStore;

const NOW: u64 = 1_000_000;

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0xab; 32],
    )
}

fn new_family(holder_signer: &HolderSigner) -> NewFamily {
    NewFamily {
        user_id: [0x01; 16],
        credential_id: "kid-1".to_owned(),
        credential_epoch: 1,
        audience: "shamir-db".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile(),
        holder: holder_signer.verifying(),
    }
}

fn assert_redacted(debug: &str, handle: &SessionHandle, proof: Option<&HolderProof>) {
    assert!(debug.contains("REDACTED"));
    for pattern in ["abab", "cdcd", "efef", "171, 171", "205, 205", "239, 239"] {
        assert!(!debug.contains(pattern));
    }
    assert!(!debug.contains(&handle.to_wire_string()));
    let handle_hex = hex::encode(handle.as_bytes());
    assert!(!debug.contains(&handle_hex));
    if let Some(proof) = proof {
        let proof_hex = hex::encode(proof.encode());
        assert!(!debug.contains(&proof_hex));
    }
}

#[test]
fn store_and_family_types_redact_secrets() {
    let holder_signer = HolderSigner::Mac(Zeroizing::new([0xef; 32]));
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(&holder_signer), NOW).unwrap();
    let permit = store.admit(&opened.handle, NOW + 1).unwrap();
    let snapshot = store.snapshot_for_handle(&opened.handle).unwrap();

    let store_debug = format!("{:?}", store);
    assert_redacted(&store_debug, &opened.handle, None);
    let snapshot_debug = format!("{:?}", snapshot);
    assert_redacted(&snapshot_debug, &opened.handle, None);
    let opened_debug = format!("{:?}", opened);
    assert_redacted(&opened_debug, &opened.handle, None);
    let permit_debug = format!("{:?}", permit);
    assert_redacted(&permit_debug, &opened.handle, None);
    drop(permit);

    let rotation = store.rotate(&opened.handle, NOW + 1).unwrap();
    let rotation_debug = format!("{:?}", rotation);
    assert_redacted(&rotation_debug, &rotation.handle, None);
    let rotated_snapshot = store.snapshot_for_handle(&rotation.handle).unwrap();
    let rotated_snapshot_debug = format!("{:?}", rotated_snapshot);
    assert_redacted(&rotated_snapshot_debug, &rotation.handle, None);
}

#[test]
fn reconnect_types_redact_secrets() {
    let holder_signer = HolderSigner::Mac(Zeroizing::new([0xef; 32]));
    let identity = Ed25519Keypair::from_seed(&[0x61; 32]);
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(&holder_signer), NOW).unwrap();

    let request = ReconnectRequest {
        handle: opened.handle,
        client_nonce: [0x33; 32],
        audience: "shamir-db".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile(),
        server_identity_version: 7,
    };
    let request_debug = format!("{:?}", request);
    assert_redacted(&request_debug, &opened.handle, None);

    let challenge = store.begin_reconnect(&request, &identity, 7, NOW).unwrap();
    let proof = {
        let challenge_transcript = build_reconnect_challenge_transcript(&challenge);
        let proof_transcript = build_reconnect_proof_transcript(&challenge_transcript);
        holder_signer.prove(&proof_transcript)
    };
    let challenge_debug = format!("{:?}", challenge);
    assert_redacted(&challenge_debug, &opened.handle, Some(&proof));

    let outcome = store
        .complete_reconnect(&challenge, &proof, NOW + 1)
        .unwrap();
    let outcome_debug = format!("{:?}", outcome);
    assert_redacted(&outcome_debug, &outcome.handle, Some(&proof));
    drop(store.admit(&outcome.handle, NOW + 1).unwrap());
}

#[test]
fn new_production_files_never_log_secrets() {
    let sources: [&str; 14] = [
        include_str!("../../../common/model/session/credential.rs"),
        include_str!("../../../common/model/session/handle.rs"),
        include_str!("../../../common/model/session/transcript.rs"),
        include_str!("../../../common/model/session/activation.rs"),
        include_str!("../../../common/model/session/key_login.rs"),
        include_str!("../../../common/model/session/proof_envelope.rs"),
        include_str!("../../../server/auth/key_login.rs"),
        include_str!("../../../server/auth/activation.rs"),
        include_str!("../../../client/key_login.rs"),
        include_str!("../../../server/state/family/error.rs"),
        include_str!("../../../server/state/family/snapshot.rs"),
        include_str!("../../../server/state/family/cell.rs"),
        include_str!("../../../server/state/family/store.rs"),
        include_str!("../../../server/state/family/reconnect.rs"),
    ];
    for source in sources {
        for banned in ["log::", "println!", "eprintln!", "dbg!", "tracing::"] {
            assert!(
                !source.contains(banned),
                "banned logging pattern {banned} found in production source"
            );
        }
    }
}
