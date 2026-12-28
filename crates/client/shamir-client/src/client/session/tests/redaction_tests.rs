//! Redaction acceptance tests: session secrets must never surface in
//! `Debug` output, error strings, or client source (zeroizing + no
//! `Debug for Client`).

use std::net::SocketAddr;

use zeroize::Zeroizing;

use shamir_connect::common::credential::{HolderProof, HolderSigner, HolderVerifier};
use shamir_connect::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
};
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::frames::session::SessionGrant;

use crate::client::{CredentialKey, KeyConnectOptions, KeyLocalOptions};
use crate::error::ClientError;

/// `src/client/session/client.rs` — the session-secret store.
const CLIENT_SOURCE: &str = include_str!("../client.rs");
/// `src/client/handshake/key_login.rs` — the credential key + redaction.
const KEY_LOGIN_SOURCE: &str = include_str!("../../handshake/key_login.rs");

#[test]
fn credential_key_debug_is_redacted() {
    let key = CredentialKey::from_seed([0x11; 32]);
    let debug = format!("{key:?}");
    assert!(debug.contains("<REDACTED>"), "{debug}");
    assert!(!debug.contains(&"11".repeat(32)), "{debug}");
}

#[test]
fn credential_hex_error_does_not_echo_input() {
    let error = CredentialKey::from_hex("zz-secret").expect_err("non-hex must be refused");
    match &error {
        ClientError::InvalidCredential(reason) => {
            assert!(!reason.is_empty(), "typed refusal reason must be present");
        }
        other => panic!("expected InvalidCredential, got {other:?}"),
    }
    let text = error.to_string();
    assert!(text.contains("invalid credential key"), "{text}");
    assert!(
        !text.contains("zz-secret"),
        "error must not echo the input: {text}"
    );
}

#[test]
fn key_login_options_debug_hides_credentials_and_pins() {
    let options = KeyConnectOptions {
        addr: "127.0.0.1:7331".parse::<SocketAddr>().expect("addr"),
        server_name: "localhost".to_owned(),
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        credential: CredentialKey::from_seed([0x22; 32]),
        trusted_pin: [0x47; 32],
        canonical_authority: "localhost:7331".to_owned(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    };
    let debug = format!("{options:?}");
    assert!(debug.contains("KeyConnectOptions"), "{debug}");
    assert!(debug.contains("kid-1"), "{debug}");
    assert!(!debug.contains("credential"), "{debug}");
    assert!(!debug.contains("trusted_pin"), "{debug}");
    assert!(!debug.contains("canonical_authority"), "{debug}");
    assert!(!debug.contains(&"22".repeat(32)), "{debug}");
    assert!(!debug.contains(&"47".repeat(32)), "{debug}");

    let local = KeyLocalOptions {
        addr: "shamir.sock".to_owned(),
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        credential: CredentialKey::from_seed([0x22; 32]),
        trusted_pin: [0x47; 32],
        canonical_authority: "localhost:7331".to_owned(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    };
    let debug = format!("{local:?}");
    assert!(debug.contains("KeyLocalOptions"), "{debug}");
    assert!(!debug.contains("credential"), "{debug}");
    assert!(!debug.contains("trusted_pin"), "{debug}");
    assert!(!debug.contains("canonical_authority"), "{debug}");
    assert!(!debug.contains(&"22".repeat(32)), "{debug}");
}

#[test]
fn grant_handle_and_proof_debug_are_redacted() {
    let grant = SessionGrant {
        internal_identity: SessionIdentity::from_bytes([0x63; 32]),
        handle: SessionHandle::from_bytes([0x62; 32]),
        generation: Generation::from_u64(9),
        generation_nonce: GenerationNonce::from_bytes([0x64; 32]),
        connection_nonce: ConnectionNonce::from_bytes([0x51; 32]),
        expires_at_ns: 1,
        server_query_version: 0,
        server_min_query_version: None,
        dictionaries: Vec::new(),
    };
    let debug = format!("{grant:?}");
    assert!(debug.contains("<REDACTED>"), "{debug}");
    assert!(!debug.contains(&"62".repeat(32)), "{debug}");
    assert!(!debug.contains(&"63".repeat(32)), "{debug}");
    assert!(!debug.contains(&"64".repeat(32)), "{debug}");
    assert!(!debug.contains(&"51".repeat(32)), "{debug}");

    assert_eq!(
        format!("{:?}", SessionHandle::from_bytes([0x62; 32])),
        "SessionHandle(<REDACTED:32>)"
    );
    assert_eq!(
        format!("{:?}", HandleDigest::from_bytes([0x62; 32])),
        "HandleDigest(<REDACTED:32>)"
    );

    assert_eq!(
        format!("{:?}", HolderSigner::Mac(Zeroizing::new([0x45; 32]))),
        "HolderSigner(<REDACTED>)"
    );
    assert_eq!(
        format!("{:?}", HolderProof::Mac([0xaa; 32])),
        "HolderProof(<REDACTED>)"
    );
    assert_eq!(
        format!("{:?}", HolderVerifier::Mac(Zeroizing::new([0x45; 32]))),
        "HolderVerifier(<REDACTED>)"
    );

    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: HandleDigest::from_bytes([0x62; 32]),
        generation: 2,
        connection_nonce: [0x51; 32],
        generation_nonce: [0x64; 32],
        sequence: 5,
        request_id: Some(9),
        body: b"super-secret-body".to_vec(),
    };
    let frame = ProofRequestFrame::new(envelope, HolderProof::Ed25519([0xaa; 64])).expect("frame");
    let debug = format!("{frame:?}");
    assert!(debug.contains("<REDACTED>"), "{debug}");
    assert!(!debug.contains("super-secret-body"), "{debug}");
    assert!(!debug.contains(&"51".repeat(32)), "{debug}");
    assert!(!debug.contains(&"64".repeat(32)), "{debug}");
    assert!(!debug.contains(&"aa".repeat(64)), "{debug}");
}

#[test]
fn client_error_strings_carry_no_secret() {
    assert_eq!(
        ClientError::PrimaryLoginRequired.to_string(),
        "primary login required"
    );
    let text = ClientError::InvalidCredential("expected 64 hex digits").to_string();
    assert!(text.contains("invalid credential key"), "{text}");
}

#[test]
fn client_source_keeps_session_secrets_zeroized_and_undebugged() {
    assert!(
        CLIENT_SOURCE.contains("internal_identity: Zeroizing<[u8; 32]>"),
        "internal identity must be zeroized"
    );
    assert!(
        CLIENT_SOURCE.contains("handle: Zeroizing<[u8; 32]>"),
        "handle must be zeroized"
    );
    assert!(
        CLIENT_SOURCE.contains("generation_nonce: Zeroizing<[u8; 32]>"),
        "generation nonce must be zeroized"
    );
    assert!(
        CLIENT_SOURCE.contains("connection_nonce: Zeroizing<[u8; 32]>"),
        "connection nonce must be zeroized"
    );
    assert!(
        !CLIENT_SOURCE.contains("Debug for Client"),
        "the client must not derive or implement Debug"
    );
    assert!(
        KEY_LOGIN_SOURCE.contains("CredentialKey(<REDACTED>)"),
        "the credential key Debug must be redacted"
    );
    assert!(
        KEY_LOGIN_SOURCE.contains("impl fmt::Debug for CredentialKey"),
        "the credential key must hand-write its Debug"
    );
}
