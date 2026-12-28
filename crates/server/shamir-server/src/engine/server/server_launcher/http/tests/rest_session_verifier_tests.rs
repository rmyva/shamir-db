//! Tests for the REST session verifier over real stores: the family's session
//! row, rate and in-flight limits, and the one-use nonce.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::{SessionHandle, SessionIdentity};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::family::snapshot::{FamilyLimits, NewFamily, RestSessionGrant};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use shamir_connect::server::rest_nonce::store::RestNonceStore;
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_connect::server::user_record::UserRecord;
use shamir_sync::connection::RequestBudget;
use shamir_transport_http::{
    RestRequestHead, RestSessionVerifier, RestVerifyError, VerifiedRestSession,
};
use zeroize::Zeroizing;

use super::super::RestSessionVerifierImpl;

const NOW: u64 = 1_000_000;
const AUTHORITY: &str = "localhost:8443";
const AUDIENCE: &str = "rest:localhost:8443";
/// The range the control side announces, from `shamir_sync::version`.
const QUERY_VERSION_RANGE: (u8, u8) = (5, 5);
const PASSWORD: &[u8] = b"correct horse";
const SIGNER_KEY: [u8; 32] = [0x5c; 32];
const BODY: [u8; 32] = [0xab; 32];

struct Fixture {
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    sessions: Arc<SessionStore>,
    user_dir: Arc<crate::user_directory::FjallUserDirectory>,
    identity: SessionIdentity,
    stream_handle: SessionHandle,
    grant: RestSessionGrant,
    verifier: RestSessionVerifierImpl,
    _dir: tempfile::TempDir,
}

fn kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn build() -> Fixture {
    build_with(FamilyLimits::default())
}

fn build_with(limits: FamilyLimits) -> Fixture {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let user_dir = Arc::new(
        crate::user_directory::FjallUserDirectory::open(dir.path().join("users"))
            .expect("open user dir"),
    );
    let derived = DerivedKeys::derive(PASSWORD, &[0x42u8; 16], &kdf()).expect("derive scram keys");
    user_dir
        .insert_with_scope(
            "alice".to_string(),
            UserRecord {
                salt: [0x42u8; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf(),
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert user");
    let mut state = None;
    for (_, candidate) in user_dir.list_all().expect("list users") {
        if candidate.username == "alice" {
            state = Some(candidate);
        }
    }
    let state = state.expect("alice in directory");
    let signer = HolderSigner::Mac(Zeroizing::new(SIGNER_KEY));
    let families = Arc::new(SessionFamilyStore::with_limits(limits));
    let opened = families
        .open_family(
            NewFamily {
                user_id: state.user_id,
                credential_id: String::new(),
                credential_epoch: state.credential_epoch,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0u8; 32],
                ),
                holder: signer.verifying(),
            },
            NOW,
        )
        .expect("open family");
    // The session row the control connection put in the store.
    let sessions = Arc::new(SessionStore::new());
    sessions.insert(
        *opened.internal_identity.as_bytes(),
        Session::new(
            state.user_id,
            state.username.clone(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            NOW,
        ),
    );
    let grant = families
        .open_rest_session(
            &opened.internal_identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open rest session");
    let nonces = Arc::new(RestNonceStore::new());
    let verifier = RestSessionVerifierImpl::new(
        Arc::clone(&families),
        Arc::clone(&nonces),
        Arc::clone(&sessions),
        Arc::clone(&user_dir),
        AUTHORITY.to_owned(),
        AUDIENCE.to_owned(),
    );
    Fixture {
        families,
        nonces,
        sessions,
        user_dir,
        identity: opened.internal_identity,
        stream_handle: opened.handle,
        grant,
        verifier,
        _dir: dir,
    }
}

fn issue(fixture: &Fixture) -> RestNonce {
    fixture
        .nonces
        .issue_for_family(&fixture.families, &fixture.identity, 1, NOW)
        .expect("issue nonce")
        .remove(0)
}

/// A head signed over `authority`, `audience` and [`BODY`].
fn head_with(
    fixture: &Fixture,
    nonce: RestNonce,
    authority: &str,
    audience: &str,
) -> RestRequestHead {
    let family = fixture
        .families
        .snapshot_for_handle(&fixture.grant.handle)
        .expect("live rest session");
    let fields = RestRequestProofFields {
        handle_digest: family.handle_digest,
        generation: family.generation.as_u64(),
        generation_nonce: *family.generation_nonce.as_bytes(),
        request_nonce: *nonce.as_bytes(),
        audience: audience.to_owned(),
        authority: authority.to_owned(),
        method: "POST".to_owned(),
        path: "/shamir/v1/request".to_owned(),
        content_type: "application/msgpack".to_owned(),
        request_id: 7,
        body_sha256: BODY,
    };
    let signer = HolderSigner::Mac(Zeroizing::new(SIGNER_KEY));
    RestRequestHead {
        handle: fixture.grant.handle,
        nonce,
        proof: signer.prove(&build_rest_request_proof_transcript(&fields)),
        request_id: 7,
        method: "POST".to_owned(),
        path: "/shamir/v1/request".to_owned(),
        authority: authority.to_owned(),
        audience: audience.to_owned(),
        content_type: "application/msgpack".to_owned(),
        body_len: 1,
    }
}

fn head(fixture: &Fixture) -> RestRequestHead {
    head_with(fixture, issue(fixture), AUTHORITY, AUDIENCE)
}

fn verify(
    fixture: &Fixture,
    head: RestRequestHead,
    body_sha256: [u8; 32],
) -> Result<VerifiedRestSession, RestVerifyError> {
    fixture.verifier.admit(head, NOW)?.verify(body_sha256, NOW)
}

fn refused(result: Result<VerifiedRestSession, RestVerifyError>) -> RestVerifyError {
    result.expect_err("request must be refused")
}

#[test]
fn valid_request_runs_as_the_family_session_row() {
    let fixture = build();
    let session = verify(&fixture, head(&fixture), BODY).expect("verify ok");
    let row = fixture
        .sessions
        .lookup_at(fixture.identity.as_bytes(), NOW)
        .expect("row");
    assert!(Arc::ptr_eq(&session.session, &row));
}

#[test]
fn replayed_nonce_is_rejected() {
    let fixture = build();
    let request = head(&fixture);
    verify(&fixture, request.clone(), BODY).expect("first use ok");
    assert_eq!(
        refused(verify(&fixture, request, BODY)),
        RestVerifyError::Unauthorized
    );
}

#[test]
fn changed_body_is_rejected_and_keeps_the_nonce() {
    let fixture = build();
    let request = head(&fixture);
    assert_eq!(
        refused(verify(&fixture, request.clone(), [0xcd; 32])),
        RestVerifyError::Unauthorized
    );
    verify(&fixture, request, BODY).expect("the failed proof did not burn the nonce");
}

#[test]
fn wrong_audience_and_authority_are_rejected() {
    let fixture = build();
    let audience = head_with(
        &fixture,
        issue(&fixture),
        AUTHORITY,
        "rest:other.example:8443",
    );
    assert_eq!(
        refused(verify(&fixture, audience, BODY)),
        RestVerifyError::Unauthorized
    );
    let authority = head_with(&fixture, issue(&fixture), "other.example:8443", AUDIENCE);
    assert_eq!(
        refused(verify(&fixture, authority, BODY)),
        RestVerifyError::Unauthorized
    );
}

#[test]
fn a_stream_handle_is_refused_before_the_body() {
    let fixture = build();
    let mut request = head(&fixture);
    request.handle = fixture.stream_handle;
    assert_eq!(
        fixture.verifier.admit(request, NOW).err(),
        Some(RestVerifyError::Unauthorized)
    );
}

#[test]
fn an_expired_nonce_is_rejected() {
    let fixture = build();
    let request = head(&fixture);
    let later = NOW + fixture.nonces.nonce_ttl_ns() + 1;
    assert_eq!(
        fixture.verifier.admit(request, later).err(),
        Some(RestVerifyError::Unauthorized)
    );
}

#[test]
fn the_rate_limit_is_the_one_of_the_family_session() {
    let fixture = build();
    let request = head(&fixture);
    let row = fixture
        .sessions
        .lookup_at(fixture.identity.as_bytes(), NOW)
        .expect("row");
    // Stream requests of this family drain the bucket.
    while row.check_post_auth_rate_limit(NOW).is_none() {}
    assert_eq!(
        refused(verify(&fixture, request.clone(), BODY)),
        RestVerifyError::RateLimited
    );
    // The refusal kept the nonce: it serves once the budget has refilled.
    let later = NOW + 1_000_000_000;
    fixture
        .verifier
        .admit(request, later)
        .expect("admitted")
        .verify(BODY, later)
        .expect("verify");
}

/// Requests the holder never signed: a made-up nonce, then an outstanding one
/// with a proof that does not fit the body.
fn send_unproven(fixture: &Fixture, at: u64) {
    let outstanding = head(fixture);
    let mut made_up = outstanding.clone();
    made_up.nonce = RestNonce::from_bytes([0x17; 32]);
    assert_eq!(
        fixture.verifier.admit(made_up, at).err(),
        Some(RestVerifyError::Unauthorized)
    );
    let pending = fixture.verifier.admit(outstanding, at).expect("admitted");
    assert_eq!(
        refused(pending.verify([0xcd; 32], at)),
        RestVerifyError::Unauthorized
    );
}

/// The requests the session row still allows at `at`.
fn budget_left(fixture: &Fixture, at: u64) -> usize {
    let row = fixture
        .sessions
        .peek(fixture.identity.as_bytes())
        .expect("row");
    std::iter::from_fn(|| row.check_post_auth_rate_limit(at).is_none().then_some(())).count()
}

fn row_activity(fixture: &Fixture) -> u64 {
    fixture
        .sessions
        .peek(fixture.identity.as_bytes())
        .expect("row")
        .last_activity_ns
        .load(Ordering::Relaxed)
}

#[test]
fn an_unproven_request_spends_nothing_of_the_request_budget() {
    let untouched = budget_left(&build(), NOW);
    let fixture = build();
    for _ in 0..3 {
        send_unproven(&fixture, NOW);
    }
    assert_eq!(budget_left(&fixture, NOW), untouched);
}

#[test]
fn an_unproven_request_is_not_activity() {
    const IDLE: u64 = 10_000;
    let fixture = build_with(FamilyLimits {
        idle_ttl_ns: IDLE,
        ..FamilyLimits::default()
    });
    let row_before = row_activity(&fixture);
    send_unproven(&fixture, NOW + IDLE);
    assert_eq!(row_activity(&fixture), row_before);
    assert!(fixture
        .families
        .admit(&fixture.stream_handle, NOW + IDLE + 1)
        .is_err());
}

#[test]
fn a_proven_request_is_activity() {
    const IDLE: u64 = 10_000;
    let fixture = build_with(FamilyLimits {
        idle_ttl_ns: IDLE,
        ..FamilyLimits::default()
    });
    let request = head(&fixture);
    fixture
        .verifier
        .admit(request, NOW + IDLE)
        .expect("admitted")
        .verify(BODY, NOW + IDLE)
        .expect("verify");
    assert_eq!(row_activity(&fixture), NOW + IDLE);
    assert!(fixture
        .families
        .admit(&fixture.stream_handle, NOW + IDLE + 1)
        .is_ok());
}

#[test]
fn the_in_flight_slots_are_the_ones_of_the_family() {
    let fixture = build_with(FamilyLimits {
        max_admissions_per_family: 1,
        ..FamilyLimits::default()
    });
    let request = head(&fixture);
    let stream = fixture
        .families
        .admit(&fixture.stream_handle, NOW)
        .expect("stream request in flight");
    assert_eq!(
        fixture.verifier.admit(request.clone(), NOW).err(),
        Some(RestVerifyError::Capacity)
    );
    drop(stream);
    // The REST request holds the slot until its reply is dropped.
    let session = verify(&fixture, request, BODY).expect("verify");
    assert!(fixture.families.admit(&fixture.stream_handle, NOW).is_err());
    drop(session);
    assert!(fixture.families.admit(&fixture.stream_handle, NOW).is_ok());
}

#[test]
fn a_family_without_a_control_connection_is_rejected() {
    let fixture = build();
    let request = head(&fixture);
    fixture.sessions.remove(fixture.identity.as_bytes());
    assert_eq!(
        refused(verify(&fixture, request, BODY)),
        RestVerifyError::Unauthorized
    );
}

#[test]
fn a_family_revoked_while_the_body_arrives_is_rejected() {
    let fixture = build();
    let pending = fixture
        .verifier
        .admit(head(&fixture), NOW)
        .expect("admitted");
    assert!(fixture.families.revoke_family(&fixture.identity));
    assert_eq!(
        refused(pending.verify(BODY, NOW)),
        RestVerifyError::Unauthorized
    );
}

#[test]
fn quarantined_credentials_are_rejected() {
    let fixture = build();
    let request = head(&fixture);
    fixture
        .user_dir
        .quarantine_all_credentials("test", NOW)
        .expect("quarantine");
    assert_eq!(
        refused(verify(&fixture, request, BODY)),
        RestVerifyError::Unauthorized
    );
}

#[test]
fn a_user_missing_from_the_directory_is_rejected() {
    let fixture = build();
    let signer = HolderSigner::Mac(Zeroizing::new(SIGNER_KEY));
    let stranger = fixture
        .families
        .open_family(
            NewFamily {
                user_id: [0x99; 16],
                credential_id: String::new(),
                credential_epoch: 1,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0u8; 32],
                ),
                holder: signer.verifying(),
            },
            NOW,
        )
        .expect("open family");
    fixture.sessions.insert(
        *stranger.internal_identity.as_bytes(),
        Session::new(
            [0x99; 16],
            "ghost".to_owned(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            NOW,
        ),
    );
    let grant = fixture
        .families
        .open_rest_session(
            &stranger.internal_identity,
            AUDIENCE,
            NOW,
            QUERY_VERSION_RANGE.0,
            QUERY_VERSION_RANGE.1,
        )
        .expect("open rest session");
    let mut request = head(&fixture);
    request.handle = grant.handle;
    assert_eq!(
        fixture.verifier.admit(request, NOW).err(),
        Some(RestVerifyError::Unauthorized)
    );
}

/// CR #2597 — HTTP charges the request body's bytes against the account's
/// share BEFORE the body is read: the first charge is admitted, a charge
/// beyond the share is refused without reading, and release restores it.
#[test]
fn admit_body_charges_the_account_share_before_the_body() {
    // Share = cap / 16 = 16 MiB. Two 10 MiB bodies exceed it together.
    const BIG_BODY: usize = 10 * 1024 * 1024;
    let fixture = build();
    let handle = fixture.grant.handle;

    let first = fixture
        .verifier
        .admit_body(&handle, BIG_BODY)
        .expect("the first body fits the account's share");
    // The account's share is spent: refused without reading the body.
    assert!(
        fixture.verifier.admit_body(&handle, BIG_BODY).is_none(),
        "a share-spent account must be refused"
    );
    // Another account's body is unaffected (no holder to resolve here — a
    // distinct store would resolve its own user id, so only the refusal of
    // the SAME account is asserted).
    drop(first);
    fixture
        .verifier
        .admit_body(&handle, BIG_BODY)
        .expect("release restores the share");

    // A small body is uncharged: accepted without a reservation.
    assert!(fixture.verifier.admit_body(&handle, 128).is_some());
    // An unknown handle has no account to charge: refused.
    let stranger = SessionHandle::from_bytes([0x07_u8; 32]);
    assert!(fixture.verifier.admit_body(&stranger, BIG_BODY).is_none());
}

/// CR #2597 — the REST body charge competes on the SAME per-account share
/// ledger the stream transports use (`RequestBudget::default()`'s process
/// statics): a stream connection of the same account holding its share
/// refuses the REST charge; another account, or a released share, is
/// unaffected.
#[tokio::test]
async fn admit_body_shares_the_account_ledger_with_the_stream_budget() {
    const BIG_BODY: usize = 10 * 1024 * 1024;
    let fixture = build();
    let handle = fixture.grant.handle;
    let user_id = fixture
        .families
        .snapshot_for_handle(&handle)
        .expect("live rest session")
        .user_id;

    // A stream connection of the SAME account holds its share first — via
    // the same charge path a stream frame takes, not the try shortcut.
    let mut stream_budget = RequestBudget::default();
    stream_budget.set_holder(&user_id);
    let held = stream_budget.admit(BIG_BODY).await.unwrap().unwrap();
    assert!(
        fixture.verifier.admit_body(&handle, BIG_BODY).is_none(),
        "the account's share is spent by the stream holder"
    );

    // A DIFFERENT account's stream body is unaffected by alice's share.
    let mut other_budget = RequestBudget::default();
    let other_user = [0x98_u8; 16];
    other_budget.set_holder(&other_user);
    assert!(
        other_budget.admit(BIG_BODY).await.unwrap().is_some(),
        "another account still gets its share",
    );

    // Release restores alice's share for REST.
    drop(held);
    fixture
        .verifier
        .admit_body(&handle, BIG_BODY)
        .expect("release restores the share");
}
