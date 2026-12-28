//! Round-trip and rejection tests for the activation frames.

use crate::common::activation::ActivationChallenge;
use crate::common::handle::SessionIdentity;
use crate::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
    ACTIVATION_CHALLENGE_TAG, ACTIVATION_CONFIRM_TAG, ACTIVATION_GRANT_TAG,
};
use crate::frames::session::SessionGrant;

fn sample_session_grant() -> SessionGrant {
    SessionGrant {
        internal_identity: SessionIdentity::from_bytes([0x63; 32]),
        handle: crate::common::handle::SessionHandle::from_bytes([0x62; 32]),
        generation: crate::common::handle::Generation::from_u64(9),
        generation_nonce: crate::common::handle::GenerationNonce::from_bytes([0x64; 32]),
        connection_nonce: crate::common::handle::ConnectionNonce::from_bytes([0x51; 32]),
        expires_at_ns: 1_000_000_000_000,
        server_query_version: 5,
        server_min_query_version: None,
        dictionaries: Vec::new(),
    }
}

fn sample_challenge() -> ActivationChallengeFrame {
    ActivationChallengeFrame {
        challenge: ActivationChallenge {
            challenge: [0x72; 32],
            expires_at_ns: 1_000_000_000_000,
        },
        session_identity: SessionIdentity::from_bytes([0x63; 32]),
    }
}

#[test]
fn challenge_round_trip() {
    let frame = sample_challenge();
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x94);
    assert_eq!(bytes[1], ACTIVATION_CHALLENGE_TAG);
    assert_eq!(
        ActivationChallengeFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn confirm_round_trip() {
    let frame = ActivationConfirmFrame {
        challenge: [0x72; 32],
        mac: [0x77; 32],
    };
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x93);
    assert_eq!(bytes[1], ACTIVATION_CONFIRM_TAG);
    assert_eq!(
        ActivationConfirmFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn grant_round_trip() {
    let frame = ActivationGrantFrame {
        session: sample_session_grant(),
    };
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x99);
    assert_eq!(bytes[1], ACTIVATION_GRANT_TAG);
    assert_eq!(ActivationGrantFrame::decode(&bytes).expect("decode"), frame);
}

#[test]
fn challenge_rejects_wrong_tag() {
    let mut bytes = sample_challenge().encode().expect("encode");
    bytes[1] = ACTIVATION_CONFIRM_TAG;
    assert!(ActivationChallengeFrame::decode(&bytes).is_err());
}

#[test]
fn challenge_rejects_trailing_byte() {
    let mut bytes = sample_challenge().encode().expect("encode");
    bytes.push(0x00);
    assert!(ActivationChallengeFrame::decode(&bytes).is_err());
}

#[test]
fn challenge_rejects_wrong_bin_length() {
    let mut bytes = sample_challenge().encode().expect("encode");
    let pos = bytes
        .iter()
        .position(|&b| b == 0x72)
        .expect("challenge byte")
        - 1;
    bytes[pos] = 0x1f;
    assert!(ActivationChallengeFrame::decode(&bytes).is_err());
}

#[test]
fn confirm_rejects_trailing_byte() {
    let mut bytes = ActivationConfirmFrame {
        challenge: [0x72; 32],
        mac: [0x77; 32],
    }
    .encode()
    .expect("encode");
    bytes.push(0x00);
    assert!(ActivationConfirmFrame::decode(&bytes).is_err());
}

#[test]
fn grant_rejects_trailing_byte() {
    let mut bytes = ActivationGrantFrame {
        session: sample_session_grant(),
    }
    .encode()
    .expect("encode");
    bytes.push(0x00);
    assert!(ActivationGrantFrame::decode(&bytes).is_err());
}
