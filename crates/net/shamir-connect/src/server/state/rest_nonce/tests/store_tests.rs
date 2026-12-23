//! Tests for the concurrent one-use REST nonce store.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use crate::common::credential::HolderSigner;
use crate::common::crypto::Ed25519Keypair;
use crate::common::handle::SessionHandle;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::family::error::FamilyError;
use crate::server::family::snapshot::{NewFamily, OpenedFamily};
use crate::server::family::store::SessionFamilyStore;
use crate::server::state::rest_nonce::store::{RestNonceError, RestNonceStore};

const NOW: u64 = 1_000_000;
const AUDIENCE: &str = "rest:api.example:8443";
const THREADS: usize = 8;

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-http".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

fn new_family(holder: &HolderSigner, audience: &str) -> NewFamily {
    NewFamily {
        user_id: [0x11; 16],
        credential_id: "kid-rest".to_owned(),
        credential_epoch: 1,
        audience: audience.to_owned(),
        origin: None,
        binding: profile(),
        holder: holder.verifying(),
    }
}

fn open_store(
    holder: &HolderSigner,
    audience: &str,
) -> (Arc<SessionFamilyStore>, Arc<RestNonceStore>, OpenedFamily) {
    let families = Arc::new(SessionFamilyStore::new());
    let nonces = Arc::new(RestNonceStore::new());
    let opened = families
        .open_family(new_family(holder, audience), NOW)
        .unwrap();
    (families, nonces, opened)
}

fn ed_signer() -> HolderSigner {
    HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x41; 32]))
}

#[test]
fn issue_requires_live_family_and_matching_rest_audience() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);

    // Unknown/random handle.
    let random = SessionHandle::from_bytes([0x77; 32]);
    assert!(matches!(
        nonces.issue(&families, &random, AUDIENCE, NOW),
        Err(RestNonceError::Family(FamilyError::UnknownHandle))
    ));
    // Non-matching audiences.
    assert_eq!(
        nonces
            .issue(&families, &opened.handle, "rest:other.example", NOW)
            .unwrap_err(),
        RestNonceError::WrongAudience
    );
    assert_eq!(
        nonces
            .issue(&families, &opened.handle, "stream:api.example", NOW)
            .unwrap_err(),
        RestNonceError::WrongAudience
    );
    // Matching audience succeeds.
    let _nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    assert_eq!(nonces.outstanding_for_family(&opened.internal_identity), 1);
}

#[test]
fn limits_clamp_to_global_caps() {
    let unclamped = RestNonceStore::with_limits(usize::MAX, u64::MAX);
    assert_eq!(unclamped.max_per_family(), 32);
    assert_eq!(unclamped.nonce_ttl_ns(), 30 * 1_000_000_000);

    let zero = Arc::new(RestNonceStore::with_limits(0, 0));
    assert_eq!(zero.max_per_family(), 0);
    let holder = ed_signer();
    let (families, _nonces, opened) = open_store(&holder, AUDIENCE);
    assert!(matches!(
        zero.issue(&families, &opened.handle, AUDIENCE, NOW),
        Err(RestNonceError::CapReached)
    ));
}

#[test]
fn per_family_cap_and_recovery() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let mut issued = Vec::new();
    for _ in 0..32 {
        issued.push(
            nonces
                .issue(&families, &opened.handle, AUDIENCE, NOW)
                .unwrap(),
        );
    }
    assert!(matches!(
        nonces.issue(&families, &opened.handle, AUDIENCE, NOW),
        Err(RestNonceError::CapReached)
    ));
    assert_eq!(nonces.outstanding_for_family(&opened.internal_identity), 32);

    // Consuming one frees exactly one slot.
    let consumed = issued.swap_remove(0);
    let permit = nonces
        .consume(&families, &opened.handle, &consumed, AUDIENCE, NOW)
        .unwrap();
    drop(permit);
    let fresh = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    assert_eq!(nonces.outstanding_for_family(&opened.internal_identity), 32);
    assert_ne!(*fresh.as_bytes(), [0u8; 32]);
}

#[test]
fn nonce_is_one_use() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    let permit = nonces
        .consume(&families, &opened.handle, &nonce, AUDIENCE, NOW)
        .unwrap();
    drop(permit);
    assert!(matches!(
        nonces.consume(&families, &opened.handle, &nonce, AUDIENCE, NOW),
        Err(RestNonceError::UnknownOrUsed)
    ));
    assert_eq!(nonces.outstanding_for_family(&opened.internal_identity), 0);
}

#[test]
fn ttl_boundary_and_expiry_burns_nonce() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let ttl = nonces.nonce_ttl_ns();
    let first = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    let second = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();

    // Inclusive boundary succeeds.
    let permit = nonces
        .consume(&families, &opened.handle, &first, AUDIENCE, NOW + ttl)
        .unwrap();
    drop(permit);

    // One tick past the boundary fails and burns the nonce.
    assert!(matches!(
        nonces.consume(&families, &opened.handle, &second, AUDIENCE, NOW + ttl + 1),
        Err(RestNonceError::Expired)
    ));
    assert!(matches!(
        nonces.consume(&families, &opened.handle, &second, AUDIENCE, NOW + ttl + 1),
        Err(RestNonceError::UnknownOrUsed)
    ));
}

#[test]
fn consume_rejects_wrong_audience() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    assert_eq!(
        nonces
            .consume(&families, &opened.handle, &nonce, "rest:other.example", NOW)
            .unwrap_err(),
        RestNonceError::WrongAudience
    );
}

#[test]
fn revoked_family_rejects_consume_and_cancel_drains() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    assert!(families.revoke_family(&opened.internal_identity));
    assert!(matches!(
        nonces.consume(&families, &opened.handle, &nonce, AUDIENCE, NOW),
        Err(RestNonceError::Family(
            FamilyError::Revoked | FamilyError::UnknownHandle,
        ))
    ));

    // Re-issue against the revoked family fails on admission; cancel drains.
    let cancelled = nonces.cancel_family(&opened.internal_identity);
    assert_eq!(cancelled, 1);
    assert_eq!(nonces.outstanding_for_family(&opened.internal_identity), 0);
}

#[test]
fn ended_family_rejects_an_outstanding_nonce() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    assert!(families.end_family(&opened.internal_identity));
    assert!(matches!(
        nonces.consume(&families, &opened.handle, &nonce, AUDIENCE, NOW),
        Err(RestNonceError::Family(
            FamilyError::Revoked | FamilyError::UnknownHandle,
        ))
    ));
}

#[test]
fn rotation_stales_issued_nonces() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let old_nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    let rotated = families.rotate(&opened.handle, NOW).unwrap();

    // Old handle no longer admits.
    assert!(matches!(
        nonces.consume(&families, &opened.handle, &old_nonce, AUDIENCE, NOW),
        Err(RestNonceError::Family(FamilyError::UnknownHandle))
    ));
    // The old nonce under the new handle records a generation mismatch.
    assert!(matches!(
        nonces.consume(&families, &rotated.handle, &old_nonce, AUDIENCE, NOW),
        Err(RestNonceError::StaleGeneration)
    ));
    // A fresh nonce on the new handle consumes successfully.
    let new_nonce = nonces
        .issue(&families, &rotated.handle, AUDIENCE, NOW)
        .unwrap();
    let permit = nonces
        .consume(&families, &rotated.handle, &new_nonce, AUDIENCE, NOW)
        .unwrap();
    drop(permit);
}

#[test]
fn concurrent_consumption_has_exactly_one_winner() {
    let holder = ed_signer();
    let (families, nonces, opened) = open_store(&holder, AUDIENCE);
    let nonce = nonces
        .issue(&families, &opened.handle, AUDIENCE, NOW)
        .unwrap();
    let identity = opened.internal_identity;

    let families = Arc::clone(&families);
    let nonces = Arc::clone(&nonces);
    let barrier = Arc::new(Barrier::new(THREADS));
    let successes = Arc::new(AtomicU64::new(0));
    let unknown_or_used = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    for _ in 0..THREADS {
        let families = Arc::clone(&families);
        let nonces = Arc::clone(&nonces);
        let barrier = Arc::clone(&barrier);
        let successes = Arc::clone(&successes);
        let unknown_or_used = Arc::clone(&unknown_or_used);
        let thread_handle = opened.handle;
        let thread_nonce = nonce;
        handles.push(thread::spawn(move || {
            barrier.wait();
            match nonces.consume(&families, &thread_handle, &thread_nonce, AUDIENCE, NOW) {
                Ok(permit) => {
                    drop(permit);
                    successes.fetch_add(1, Ordering::AcqRel);
                }
                Err(RestNonceError::UnknownOrUsed) => {
                    unknown_or_used.fetch_add(1, Ordering::AcqRel);
                }
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(successes.load(Ordering::Acquire), 1);
    assert_eq!(unknown_or_used.load(Ordering::Acquire), THREADS as u64 - 1);
    assert_eq!(nonces.outstanding_for_family(&identity), 0);
}
