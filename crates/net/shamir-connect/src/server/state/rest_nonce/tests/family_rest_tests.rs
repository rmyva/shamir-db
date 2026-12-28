//! The REST session of a family: it shares the family's slots, login time and
//! revocation, never stands in for the stream handle, and its nonces are
//! claimed by one request at a time.

use crate::common::credential::HolderSigner;
use crate::common::crypto::Ed25519Keypair;
use crate::common::handle::SessionIdentity;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::family::error::FamilyError;
use crate::server::family::snapshot::{FamilyLimits, NewFamily, OpenedFamily};
use crate::server::family::store::SessionFamilyStore;
use crate::server::state::rest_nonce::nonce::RestNonce;
use crate::server::state::rest_nonce::store::{RestNonceError, RestNonceStore};

const NOW: u64 = 1_000_000;
const STREAM: &str = "shamir-db";
const AUDIENCE: &str = "rest:api.example:8443";
/// shamir-connect does not know the version list; the caller threads the
/// announced range in. Any consistent pair serves these tests.
const QUERY_VERSION_RANGE: (u8, u8) = (5, 5);

fn open_family(families: &SessionFamilyStore) -> OpenedFamily {
    let holder = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x41; 32]));
    families
        .open_family(
            NewFamily {
                user_id: [0x11; 16],
                credential_id: String::new(),
                credential_epoch: 1,
                audience: STREAM.to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0x5a; 32],
                ),
                holder: holder.verifying(),
            },
            NOW,
        )
        .expect("open family")
}

fn issue_one(
    families: &SessionFamilyStore,
    nonces: &RestNonceStore,
    identity: &SessionIdentity,
) -> RestNonce {
    nonces
        .issue_for_family(families, identity, 1, NOW)
        .expect("issue")
        .remove(0)
}

#[test]
fn rest_session_shares_the_family_and_is_not_the_stream_handle() {
    let families = SessionFamilyStore::with_limits(FamilyLimits {
        max_admissions_per_family: 1,
        ..FamilyLimits::default()
    });
    let opened = open_family(&families);
    let grant = families
        .open_rest_session(
            &opened.internal_identity,
            AUDIENCE,
            NOW + 5,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open rest session");
    assert_ne!(grant.handle.digest(), opened.handle.digest());
    assert_eq!(grant.created_at_ns, NOW, "the login time is the family's");

    let rest = families.snapshot_for_handle(&grant.handle).expect("rest");
    assert_eq!(rest.audience, AUDIENCE);
    let stream = families
        .snapshot_for_handle(&opened.handle)
        .expect("stream");
    assert_eq!(stream.audience, STREAM);

    // Stream operations refuse the REST handle.
    assert!(matches!(
        families.rotate(&grant.handle, NOW),
        Err(FamilyError::UnknownHandle)
    ));
    assert!(!families.bind_connection(&grant.handle, |_| {}));

    // One slot for both handles.
    let held = families.admit(&opened.handle, NOW).expect("stream admit");
    assert!(matches!(
        families.admit(&grant.handle, NOW),
        Err(FamilyError::AdmissionLimitReached)
    ));
    drop(held);
    let permit = families.admit(&grant.handle, NOW).expect("rest admit");
    assert!(families.is_live(&permit, NOW));
    assert!(families.revoke_family(&opened.internal_identity));
    assert!(!families.is_live(&permit, NOW));
    assert!(families.snapshot_for_handle(&grant.handle).is_none());
}

#[test]
fn rotation_and_reopen_end_the_rest_handle() {
    let families = SessionFamilyStore::new();
    let nonces = RestNonceStore::new();
    let opened = open_family(&families);
    let identity = opened.internal_identity;
    assert_eq!(
        nonces
            .issue_for_family(&families, &identity, 1, NOW)
            .unwrap_err(),
        RestNonceError::NoRestSession
    );
    let first = families
        .open_rest_session(
            &identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("first");
    let second = families
        .open_rest_session(
            &identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("second");
    assert!(families.snapshot_for_handle(&first.handle).is_none());
    assert!(families.snapshot_for_handle(&second.handle).is_some());

    families.rotate(&opened.handle, NOW).expect("rotate");
    assert!(families.snapshot_for_handle(&second.handle).is_none());
    assert_eq!(
        nonces
            .issue_for_family(&families, &identity, 1, NOW)
            .unwrap_err(),
        RestNonceError::NoRestSession
    );
}

#[test]
fn ending_the_family_ends_the_rest_handle() {
    let families = SessionFamilyStore::new();
    let opened = open_family(&families);
    let grant = families
        .open_rest_session(
            &opened.internal_identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open");
    assert!(families.end_family(&opened.internal_identity));
    assert!(families.snapshot_for_handle(&grant.handle).is_none());
    assert!(matches!(
        families.open_rest_session(
            &opened.internal_identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1
        ),
        Err(FamilyError::UnknownHandle)
    ));
}

#[test]
fn a_batch_of_nonces_stops_at_the_cap() {
    let families = SessionFamilyStore::new();
    let nonces = RestNonceStore::new();
    let identity = open_family(&families).internal_identity;
    families
        .open_rest_session(
            &identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open");
    let batch = nonces
        .issue_for_family(&families, &identity, 30, NOW)
        .expect("first batch");
    assert_eq!(batch.len(), 30);
    let rest = nonces
        .issue_for_family(&families, &identity, 30, NOW)
        .expect("second batch");
    assert_eq!(rest.len(), 2);
    assert_eq!(
        nonces
            .issue_for_family(&families, &identity, 1, NOW)
            .unwrap_err(),
        RestNonceError::CapReached
    );
}

#[test]
fn a_claimed_nonce_serves_one_request() {
    let families = SessionFamilyStore::new();
    let nonces = RestNonceStore::new();
    let identity = open_family(&families).internal_identity;
    let grant = families
        .open_rest_session(
            &identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open");
    let nonce = issue_one(&families, &nonces, &identity);
    let first = families.admit(&grant.handle, NOW).expect("admit");
    let second = families.admit(&grant.handle, NOW).expect("admit");

    let claim = nonces
        .claim(first.snapshot(), &nonce, AUDIENCE, NOW)
        .expect("claim");
    assert_eq!(
        nonces
            .claim(second.snapshot(), &nonce, AUDIENCE, NOW)
            .unwrap_err(),
        RestNonceError::UnknownOrUsed
    );
    // A request that fails before consuming gives the nonce back.
    drop(claim);
    let claim = nonces
        .claim(second.snapshot(), &nonce, AUDIENCE, NOW)
        .expect("claim again");
    claim.consume(NOW).expect("consume");
    assert_eq!(nonces.outstanding_for_family(&identity), 0);
    assert_eq!(
        nonces
            .claim(first.snapshot(), &nonce, AUDIENCE, NOW)
            .unwrap_err(),
        RestNonceError::UnknownOrUsed
    );
}

#[test]
fn a_nonce_expires_between_claim_and_consume() {
    let families = SessionFamilyStore::new();
    let nonces = RestNonceStore::new();
    let identity = open_family(&families).internal_identity;
    let grant = families
        .open_rest_session(
            &identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open");
    let nonce = issue_one(&families, &nonces, &identity);
    let permit = families.admit(&grant.handle, NOW).expect("admit");
    let claim = nonces
        .claim(permit.snapshot(), &nonce, AUDIENCE, NOW)
        .expect("claim");
    assert_eq!(
        claim.consume(NOW + nonces.nonce_ttl_ns() + 1),
        Err(RestNonceError::Expired)
    );
}
