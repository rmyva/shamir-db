//! Tests for the server-local enrollment-challenge store.

use shamir_connect::common::time::ns;

use super::super::auth_key_challenges::{
    AuthKeyEnrollmentChallenges, ChallengeError, IssueEnrollment,
    MAX_PENDING_ENROLLMENT_CHALLENGES, MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER,
};

fn sample_issue() -> IssueEnrollment {
    IssueEnrollment {
        target_user_id: [0x11; 16],
        target_username: "alice".to_string(),
        algorithm: shamir_query_types::auth::auth_key::AuthKeyAlgorithm::Ed25519,
        fingerprint: "aa".repeat(32),
        label: "laptop".to_string(),
        approving_session: [0x22; 32],
        approving_user_id: [0x11; 16],
        credential_epoch: 0,
    }
}

/// An issue requested by the `index`-th user, `PER_USER` per user.
fn issue_of_user(index: usize) -> IssueEnrollment {
    let user = u8::try_from(index / MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER).expect("user");
    IssueEnrollment {
        approving_user_id: [user; 16],
        ..sample_issue()
    }
}

#[test]
fn issue_returns_32_byte_nonce_and_non_empty_id() {
    let store = AuthKeyEnrollmentChallenges::new();
    let issued = store
        .issue(sample_issue(), 1_000)
        .expect("issue at empty store");
    assert_eq!(issued.nonce.len(), 32);
    assert!(!issued.challenge_id.is_empty());
    assert_eq!(
        issued.expires_at_ns,
        1_000 + super::super::auth_key_challenges::ENROLLMENT_CHALLENGE_TTL_NS
    );
}

#[test]
fn consume_returns_record_once_then_unknown_or_used() {
    let store = AuthKeyEnrollmentChallenges::new();
    let issued = store.issue(sample_issue(), 1_000).expect("issue");
    let record = store
        .consume(&issued.challenge_id, 1_001)
        .expect("first consume");
    assert_eq!(record.target_user_id, [0x11; 16]);
    assert_eq!(record.nonce, issued.nonce);
    assert_eq!(
        store.consume(&issued.challenge_id, 1_001),
        Err(ChallengeError::UnknownOrUsed)
    );
}

#[test]
fn consume_after_ttl_reports_expired() {
    let store = AuthKeyEnrollmentChallenges::new();
    let ttl = ns::SECOND * 60;
    let issued = store.issue(sample_issue(), 1_000).expect("issue");
    assert_eq!(
        store.consume(&issued.challenge_id, 1_000 + ttl + 1),
        Err(ChallengeError::Expired)
    );
    // The entry stayed consumed.
    assert_eq!(
        store.consume(&issued.challenge_id, 1_000 + ttl + 1),
        Err(ChallengeError::UnknownOrUsed)
    );
}

#[test]
fn cap_is_enforced_and_freed_by_consumption() {
    let store = AuthKeyEnrollmentChallenges::new();
    let mut issued = Vec::new();
    for index in 0..MAX_PENDING_ENROLLMENT_CHALLENGES {
        issued.push(
            store
                .issue(issue_of_user(index), 1_000)
                .expect("issue under cap"),
        );
    }
    let fresh_user = issue_of_user(MAX_PENDING_ENROLLMENT_CHALLENGES);
    assert!(
        matches!(
            store.issue(fresh_user, 1_000),
            Err(ChallengeError::Capacity)
        ),
        "the cap-exceeding issue must be refused"
    );
    // Freeing one slot makes issuing succeed again.
    store
        .consume(&issued[0].challenge_id, 1_000)
        .expect("consume one");
    store
        .issue(issue_of_user(0), 1_000)
        .expect("issue after free");
}

#[test]
fn one_user_cannot_take_the_whole_cap() {
    let store = AuthKeyEnrollmentChallenges::new();
    let mut issued = Vec::new();
    for _ in 0..MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER {
        issued.push(store.issue(sample_issue(), 1_000).expect("own share"));
    }
    assert!(matches!(
        store.issue(sample_issue(), 1_000),
        Err(ChallengeError::UserCapacity)
    ));
    let other = issue_of_user(MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER);
    store
        .issue(other, 1_000)
        .expect("another user is not blocked");

    // Consumption and expiry both return the share.
    store
        .consume(&issued[0].challenge_id, 1_000)
        .expect("consume one");
    store.issue(sample_issue(), 1_000).expect("after consume");
    let later = 1_000 + ns::SECOND * 61;
    for _ in 0..MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER {
        store.issue(sample_issue(), later).expect("after expiry");
    }
}

#[test]
fn stores_have_distinct_instance_bindings() {
    let a = AuthKeyEnrollmentChallenges::new();
    let b = AuthKeyEnrollmentChallenges::new();
    assert_ne!(a.instance_binding(), b.instance_binding());
    let issued = a.issue(sample_issue(), 1_000).expect("issue on A");
    let record = a
        .consume(&issued.challenge_id, 1_000)
        .expect("consume on A");
    // A record from A fails the binding check of B.
    assert_ne!(Some(record.server_binding), b.instance_binding());
    assert_eq!(Some(record.server_binding), a.instance_binding());
}
