use std::sync::Arc;
use std::sync::Barrier;
use std::thread;

use zeroize::Zeroizing;

use crate::common::credential::{HolderSigner, HolderVerifier};
use crate::common::time::ns;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::family::error::FamilyError;
use crate::server::family::snapshot::{
    FamilyLimits, NewFamily, SESSION_ABSOLUTE_TTL_NS, SESSION_IDLE_TTL_NS,
};
use crate::server::family::store::SessionFamilyStore;

const NOW: u64 = 1_000_000;

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

fn mac_holder() -> HolderVerifier {
    HolderSigner::Mac(Zeroizing::new([0x41; 32])).verifying()
}

fn new_family(user_id_byte: u8) -> NewFamily {
    NewFamily {
        user_id: [user_id_byte; 16],
        credential_id: format!("kid-{user_id_byte}"),
        credential_epoch: 1,
        audience: "shamir-db".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile(),
        holder: mac_holder(),
    }
}

#[test]
fn rotate_publishes_new_generation_without_extending_ttl() {
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let old_nonce = opened.generation_nonce;
    let permit = store.admit(&opened.handle, NOW).unwrap();

    let outcome = store.rotate(&opened.handle, NOW + 1).unwrap();
    assert_ne!(outcome.handle, opened.handle);
    assert_eq!(outcome.generation.as_u64(), 2);
    assert_ne!(outcome.generation_nonce, old_nonce);

    let snapshot = store.snapshot_for_handle(&outcome.handle).unwrap();
    assert_eq!(snapshot.handle, outcome.handle);
    assert_eq!(snapshot.handle_digest, outcome.handle.digest());
    assert_eq!(snapshot.generation.as_u64(), 2);
    assert_eq!(snapshot.created_at_ns, NOW);

    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
    assert_eq!(store.active_admissions(&opened.internal_identity), 1);
    drop(permit);
    assert!(store.admit(&outcome.handle, NOW + 1).is_ok());
    drop(store.admit(&outcome.handle, NOW + 1).unwrap());
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);
}

#[test]
fn rotation_never_extends_idle_or_absolute_ttl() {
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let rotated = store
        .rotate(&opened.handle, NOW + SESSION_IDLE_TTL_NS - 1)
        .unwrap();
    assert!(matches!(
        store.admit(&rotated.handle, NOW + SESSION_IDLE_TTL_NS + 1),
        Err(FamilyError::Expired)
    ));

    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let rotated = store.rotate(&opened.handle, NOW + 10 * ns::MINUTE).unwrap();
    assert!(matches!(
        store.admit(&rotated.handle, NOW + SESSION_ABSOLUTE_TTL_NS + 1),
        Err(FamilyError::Expired)
    ));

    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let rotated = store.rotate(&opened.handle, NOW + 1).unwrap();
    store
        .note_user_activity(&rotated.handle, NOW + 100)
        .unwrap();
    assert!(store
        .admit(&rotated.handle, NOW + SESSION_IDLE_TTL_NS + 99)
        .is_ok());
    assert!(matches!(
        store.admit(&rotated.handle, NOW + SESSION_ABSOLUTE_TTL_NS + 1),
        Err(FamilyError::Expired)
    ));
}

#[test]
fn rotation_race_admits_exactly_one_winner() {
    let store = Arc::new(SessionFamilyStore::new());
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let handle = opened.handle;
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            store.rotate(&handle, NOW)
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
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);

    let winner = winners.remove(0);
    let snapshot = store.snapshot_for_handle(&winner.handle).unwrap();
    assert_eq!(snapshot.generation.as_u64(), 2);
    assert!(store.admit(&winner.handle, NOW + 1).is_ok());
    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
}

#[test]
fn rotate_rejects_revoked_and_expired_families() {
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(store.revoke_family(&opened.internal_identity));
    assert!(matches!(
        store.rotate(&opened.handle, NOW + 1),
        Err(FamilyError::Revoked) | Err(FamilyError::UnknownHandle)
    ));

    let limits = FamilyLimits {
        idle_ttl_ns: 100,
        ..FamilyLimits::default()
    };
    let store = SessionFamilyStore::with_limits(limits);
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(matches!(
        store.rotate(&opened.handle, NOW + 101),
        Err(FamilyError::Expired)
    ));
}
