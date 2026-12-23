//! The client signs an enrollment over its own session's server identity and
//! account, and only over a 32-byte nonce.

use shamir_connect::common::credential::build_auth_key_enrollment_transcript;

use crate::client::session::client::TEST_PINNED_HASH;
use crate::client::{Client, CredentialKey, LifecycleHooks};
use crate::error::ClientError;
use crate::KeyEnrollmentChallenge;

fn challenge(nonce: Vec<u8>) -> KeyEnrollmentChallenge {
    KeyEnrollmentChallenge {
        challenge_id: "c1".to_owned(),
        nonce,
        expires_at_ns: 9,
    }
}

#[tokio::test]
async fn enrollment_transcript_binds_session_and_account() {
    let (client_read, _server_write) = tokio::io::duplex(64);
    let (_server_read, client_write) = tokio::io::duplex(64);
    let mut client = Client::for_test(client_read, client_write, LifecycleHooks::default());
    let public_key = CredentialKey::from_seed([7; 32]).public_key();

    // A reconnected client does not know its account.
    assert!(matches!(
        client.auth_key_enrollment_transcript(None, &public_key, &challenge(vec![0x21; 32])),
        Err(ClientError::InvalidUsername(_))
    ));

    client.set_account_for_test("alice");
    let expected = build_auth_key_enrollment_transcript(
        &TEST_PINNED_HASH,
        "alice",
        &public_key,
        "c1",
        &[0x21; 32],
        9,
    );
    for for_user in [None, Some("Alice")] {
        let transcript = client
            .auth_key_enrollment_transcript(for_user, &public_key, &challenge(vec![0x21; 32]))
            .expect("transcript");
        assert_eq!(transcript, expected);
    }

    // 72 bytes is the size of a key-login credential-proof transcript.
    for length in [0, 31, 33, 72] {
        assert!(matches!(
            client.auth_key_enrollment_transcript(
                None,
                &public_key,
                &challenge(vec![0x21; length])
            ),
            Err(ClientError::Protocol(_))
        ));
    }
}
