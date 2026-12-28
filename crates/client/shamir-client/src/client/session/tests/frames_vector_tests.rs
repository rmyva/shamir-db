//! Byte-exact pins of the client's session frames against the shared
//! `session_frames_v1.toml` test vector (no toml/hex dependency: a tiny
//! local table parser and hex codec).

use std::fmt::Write as _;

use shamir_connect::common::activation::ActivationChallenge;
use shamir_connect::common::credential::{
    CredentialAlgorithm, HolderProof, UserPublicKey, UserSignature,
};
use shamir_connect::common::envelope::{ErrorEnvelope, ResponseEnvelope};
use shamir_connect::common::handle::{HandleDigest, SessionHandle};
use shamir_connect::common::key_login::KeyLoginClientProofs;
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use shamir_connect::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::SessionFrame;

const VECTOR: &str =
    include_str!("../../../../../../net/shamir-connect/test-vectors/session_frames_v1.toml");

/// One parsed key/value table of the vector file.
type Table = Vec<(String, String)>;

/// Parse the `[fixed]` / `[expected]` key = "value" tables of the vector.
fn parse_tables(text: &str) -> (Table, Table) {
    let mut fixed: Vec<(String, String)> = Vec::new();
    let mut expected: Vec<(String, String)> = Vec::new();
    let mut current: Option<&mut Vec<(String, String)>> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[fixed]" {
            current = Some(&mut fixed);
            continue;
        }
        if line == "[expected]" {
            current = Some(&mut expected);
            continue;
        }
        if line.starts_with('[') {
            current = None;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(target) = current.as_mut() else {
            continue;
        };
        target.push((
            key.trim().to_owned(),
            value.trim().trim_matches('"').to_owned(),
        ));
    }
    (fixed, expected)
}

/// Look up a key in a parsed table, panicking with the key name if missing.
fn get<'a>(table: &'a [(String, String)], key: &str) -> &'a str {
    table
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or_else(|| panic!("vector key missing: {key}"))
}

fn get_u64(table: &[(String, String)], key: &str) -> u64 {
    get(table, key).parse().expect("integer")
}

fn get_u8(table: &[(String, String)], key: &str) -> u8 {
    get(table, key).parse().expect("integer")
}

/// Local lowercase/uppercase hex decoder (panics on odd length / non-hex).
fn hex_bytes(hex: &str) -> Vec<u8> {
    let digits: Vec<u8> = hex
        .as_bytes()
        .iter()
        .map(|&b| match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => panic!("non-hex digit in vector"),
        })
        .collect();
    assert!(digits.len().is_multiple_of(2), "odd hex length in vector");
    digits
        .chunks_exact(2)
        .map(|pair| (pair[0] << 4) | pair[1])
        .collect()
}

fn hex_fixed<const N: usize>(hex: &str) -> [u8; N] {
    hex_bytes(hex).try_into().expect("hex length")
}

fn hex_string(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn digest_hex(handle: &SessionHandle) -> String {
    hex_string(handle.digest().as_bytes())
}

#[test]
fn frame_vector_file_parses() {
    let (fixed, expected) = parse_tables(VECTOR);
    assert!(!fixed.is_empty(), "[fixed] table must not be empty");
    assert!(!expected.is_empty(), "[expected] table must not be empty");
    for key in ["handle_hex", "handle_digest_hex"] {
        assert!(!get(&fixed, key).is_empty(), "fixed key {key}");
    }
    for key in [
        "key_login_hello_hex",
        "key_login_challenge_hex",
        "session_request_hex",
        "session_response_hex",
        "session_error_hex",
    ] {
        assert!(!get(&expected, key).is_empty(), "expected key {key}");
    }
}

#[test]
fn handle_digest_matches_the_vector() {
    let (fixed, _) = parse_tables(VECTOR);
    let handle = SessionHandle::from_bytes(hex_fixed::<32>(get(&fixed, "handle_hex")));
    let digest = digest_hex(&handle);
    assert_eq!(
        digest,
        get(&fixed, "handle_digest_hex"),
        "SessionHandle::digest must match the pinned vector digest"
    );
}

#[test]
fn key_login_frames_match_the_vector() {
    let (fixed, expected) = parse_tables(VECTOR);

    // Challenge frame: decode, check every field, re-encode byte-exact.
    let challenge_bytes = hex_bytes(get(&expected, "key_login_challenge_hex"));
    let challenge_frame = KeyLoginChallengeFrame::decode(&challenge_bytes).expect("challenge");
    let challenge = &challenge_frame.challenge;
    assert_eq!(
        challenge_frame.connection_nonce,
        hex_fixed::<32>(get(&fixed, "connection_nonce_hex"))
    );
    assert_eq!(
        challenge.server_nonce,
        hex_fixed::<32>(get(&fixed, "server_nonce_hex"))
    );
    assert_eq!(
        challenge.challenge_id,
        hex_fixed::<16>(get(&fixed, "challenge_id_hex"))
    );
    assert_eq!(challenge.expires_at_ns, get_u64(&fixed, "expires_at_ns"));
    assert_eq!(
        challenge.server_identity_key,
        hex_fixed::<32>(get(&fixed, "server_identity_key_hex"))
    );
    assert_eq!(challenge.server_identity_version, 7);
    assert!(challenge.challenge_rotation.is_none());
    assert_eq!(
        challenge.challenge_sig,
        hex_fixed::<64>(get(&fixed, "challenge_sig_hex"))
    );
    assert_eq!(
        challenge_frame.encode().expect("re-encode"),
        challenge_bytes,
        "challenge frame must re-encode byte-exact"
    );

    // Hello frame: build from fixed inputs, encode byte-exact.
    let hello = KeyLoginHelloFrame {
        username: get(&fixed, "username").to_owned(),
        kid: get(&fixed, "kid").to_owned(),
        algorithm: CredentialAlgorithm::from_u8(get_u8(&fixed, "algorithm")).expect("algorithm"),
        client_nonce: hex_fixed::<32>(get(&fixed, "client_nonce_hex")),
        audience: get(&fixed, "audience").to_owned(),
        session_signing_key: UserPublicKey::from_bytes(hex_fixed::<32>(get(
            &fixed,
            "session_signing_key_hex",
        ))),
        authority: get(&fixed, "authority").to_owned(),
    };
    assert_eq!(
        hello.encode().expect("hello encode"),
        hex_bytes(get(&expected, "key_login_hello_hex")),
        "hello frame must match the vector"
    );

    // Proofs frame: build from fixed inputs, encode byte-exact.
    let proofs = KeyLoginProofsFrame {
        challenge_id: hex_fixed::<16>(get(&fixed, "challenge_id_hex")),
        proofs: KeyLoginClientProofs {
            credential_proof: UserSignature::from_bytes(hex_fixed::<64>(get(
                &fixed,
                "credential_proof_hex",
            ))),
            session_key_proof: HolderProof::decode(&hex_bytes(get(
                &fixed,
                "session_key_proof_hex",
            )))
            .expect("proof"),
            server_identity_key: hex_fixed::<32>(get(&fixed, "server_identity_key_hex")),
            challenge_transcript_hash: hex_fixed::<32>(get(
                &fixed,
                "challenge_transcript_hash_hex",
            )),
        },
    };
    assert_eq!(
        proofs.encode().expect("proofs encode"),
        hex_bytes(get(&expected, "key_login_proofs_hex")),
        "proofs frame must match the vector"
    );

    // Grant frame: decode and check every field including the session grant.
    let grant = KeyLoginGrantFrame::decode(&hex_bytes(get(&expected, "key_login_grant_hex")))
        .expect("grant decode");
    assert_eq!(grant.username, "alice");
    assert_eq!(grant.kid, "kid-1");
    assert_eq!(grant.audience, "shamir-db");
    assert_eq!(
        grant.session_signing_key.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "session_signing_key_hex"))
    );
    assert_eq!(
        grant.server_identity_key,
        hex_fixed::<32>(get(&fixed, "server_identity_key_hex"))
    );
    assert_eq!(grant.server_identity_version, 7);
    assert_eq!(
        grant.challenge_transcript_hash,
        hex_fixed::<32>(get(&fixed, "challenge_transcript_hash_hex"))
    );
    assert_eq!(
        grant.receipt_sig,
        hex_fixed::<64>(get(&fixed, "receipt_sig_hex"))
    );

    let session = &grant.session;
    assert_eq!(
        session.internal_identity.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "internal_identity_hex"))
    );
    assert_eq!(
        session.handle.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "handle_hex"))
    );
    assert_eq!(session.generation.as_u64(), 9);
    assert_eq!(
        session.generation_nonce.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "generation_nonce_hex"))
    );
    assert_eq!(
        session.connection_nonce.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "connection_nonce_hex"))
    );
    assert_eq!(session.expires_at_ns, get_u64(&fixed, "expires_at_ns"));
    assert_eq!(session.server_query_version, 5);
    assert_eq!(
        session.server_min_query_version,
        Some(2),
        "the shared vector announces the range"
    );
    assert_eq!(session.dictionaries.len(), 1);
    let dictionary = &session.dictionaries[0];
    assert_eq!(dictionary.database, "default");
    assert_eq!(dictionary.repo, "main");
    assert_eq!(
        dictionary.incarnation,
        hex_fixed::<16>(get(&fixed, "dictionary_incarnation_hex"))
    );
    assert_eq!(dictionary.watermark, 1);
    assert!(dictionary.complete);
    assert_eq!(dictionary.entries, vec![(1u64, "id".to_owned())]);
}

#[test]
fn activation_frames_match_the_vector() {
    let (fixed, expected) = parse_tables(VECTOR);

    let challenge_bytes = hex_bytes(get(&expected, "activation_challenge_hex"));
    let challenge =
        ActivationChallengeFrame::decode(&challenge_bytes).expect("activation challenge");
    assert_eq!(
        challenge.challenge,
        ActivationChallenge {
            challenge: hex_fixed::<32>(get(&fixed, "activation_challenge_hex")),
            expires_at_ns: get_u64(&fixed, "expires_at_ns"),
        }
    );
    assert_eq!(
        challenge.session_identity.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "internal_identity_hex"))
    );

    let confirm = ActivationConfirmFrame {
        challenge: hex_fixed::<32>(get(&fixed, "activation_challenge_hex")),
        mac: hex_fixed::<32>(get(&fixed, "activation_mac_hex")),
    };
    let confirm_bytes = confirm.encode().expect("confirm encode");
    assert_eq!(
        confirm_bytes,
        hex_bytes(get(&expected, "activation_confirm_hex")),
        "activation confirm must match the vector"
    );
    assert_eq!(
        ActivationConfirmFrame::decode(&confirm_bytes).expect("decode"),
        confirm
    );

    let grant_bytes = hex_bytes(get(&expected, "activation_grant_hex"));
    let grant = ActivationGrantFrame::decode(&grant_bytes).expect("activation grant");
    let key_login_grant =
        KeyLoginGrantFrame::decode(&hex_bytes(get(&expected, "key_login_grant_hex")))
            .expect("key login grant");
    assert_eq!(
        grant.session, key_login_grant.session,
        "activation grant session must equal the key-login grant session"
    );
    assert_eq!(
        grant.session.server_min_query_version,
        Some(2),
        "the shared vector announces the range"
    );
}

#[test]
fn reconnect_frames_match_the_vector() {
    let (fixed, expected) = parse_tables(VECTOR);

    let request = ReconnectRequestFrame {
        handle: SessionHandle::from_bytes(hex_fixed::<32>(get(&fixed, "handle_hex"))),
        client_nonce: hex_fixed::<32>(get(&fixed, "reconnect_client_nonce_hex")),
        audience: get(&fixed, "audience").to_owned(),
        origin: Some(get(&fixed, "reconnect_origin").to_owned()),
        listener_profile: get(&fixed, "reconnect_listener_profile").to_owned(),
        transport_kind: TransportKind::from_u8(get_u8(&fixed, "reconnect_transport_kind"))
            .expect("transport"),
        binding_mode: BindingMode::from_u8(get_u8(&fixed, "reconnect_binding_mode"))
            .expect("binding"),
        tls_exporter_or_zeros: hex_fixed::<32>(get(&fixed, "reconnect_exporter_hex")),
        server_identity_version: 7,
    };
    assert_eq!(
        request.encode().expect("request encode"),
        hex_bytes(get(&expected, "reconnect_request_hex")),
        "reconnect request must match the vector"
    );

    let challenge_bytes = hex_bytes(get(&expected, "reconnect_challenge_hex"));
    let challenge = ReconnectChallengeFrame::decode(&challenge_bytes).expect("challenge decode");
    assert_eq!(
        challenge.handle_digest.as_bytes(),
        &hex_fixed::<32>(get(&fixed, "handle_digest_hex"))
    );
    assert_eq!(challenge.generation, 2);
    assert_eq!(
        challenge.generation_nonce,
        hex_fixed::<32>(get(&fixed, "generation_nonce_hex"))
    );
    assert_eq!(
        challenge.client_nonce,
        hex_fixed::<32>(get(&fixed, "reconnect_client_nonce_hex"))
    );
    assert_eq!(
        challenge.server_nonce,
        hex_fixed::<32>(get(&fixed, "reconnect_server_nonce_hex"))
    );
    assert_eq!(
        challenge.new_connection_nonce,
        hex_fixed::<32>(get(&fixed, "reconnect_new_connection_nonce_hex"))
    );
    assert_eq!(challenge.audience, "shamir-db");
    assert_eq!(challenge.origin, Some("https://new.example".to_owned()));
    assert_eq!(challenge.listener_profile, "listener-tcp");
    assert_eq!(challenge.transport_kind, TransportKind::Tcp);
    assert_eq!(
        challenge.binding_mode,
        BindingMode::from_u8(1).expect("binding mode")
    );
    assert_eq!(
        challenge.tls_exporter_or_zeros,
        hex_fixed::<32>(get(&fixed, "reconnect_exporter_hex"))
    );
    assert_eq!(
        challenge.server_identity_key,
        hex_fixed::<32>(get(&fixed, "server_identity_key_hex"))
    );
    assert_eq!(challenge.server_identity_version, 7);
    assert_eq!(challenge.expires_at_ns, get_u64(&fixed, "expires_at_ns"));
    assert_eq!(
        challenge.challenge_sig,
        hex_fixed::<64>(get(&fixed, "reconnect_challenge_sig_hex"))
    );

    let proof = ReconnectProofFrame {
        proof: HolderProof::decode(&hex_bytes(get(&fixed, "reconnect_proof_hex"))).expect("proof"),
    };
    let proof_bytes = proof.encode().expect("proof encode");
    assert_eq!(
        proof_bytes,
        hex_bytes(get(&expected, "reconnect_proof_hex")),
        "reconnect proof must match the vector"
    );
    assert_eq!(
        ReconnectProofFrame::decode(&proof_bytes).expect("decode"),
        proof
    );

    let grant = ReconnectGrantFrame::decode(&hex_bytes(get(&expected, "reconnect_grant_hex")))
        .expect("reconnect grant decode");
    let key_login_grant =
        KeyLoginGrantFrame::decode(&hex_bytes(get(&expected, "key_login_grant_hex")))
            .expect("key login grant");
    assert_eq!(
        grant.session, key_login_grant.session,
        "reconnect grant session must equal the key-login grant session"
    );
    assert_eq!(
        grant.session.server_min_query_version,
        Some(2),
        "the shared vector announces the range"
    );
}

#[test]
fn session_frames_match_the_vector() {
    let (fixed, expected) = parse_tables(VECTOR);

    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: HandleDigest::from_bytes(hex_fixed::<32>(get(&fixed, "handle_digest_hex"))),
        generation: get_u64(&fixed, "request_generation"),
        connection_nonce: hex_fixed::<32>(get(&fixed, "connection_nonce_hex")),
        generation_nonce: hex_fixed::<32>(get(&fixed, "generation_nonce_hex")),
        sequence: get_u64(&fixed, "request_sequence"),
        request_id: Some(u32::try_from(get_u64(&fixed, "request_id")).expect("rid")),
        body: hex_bytes(get(&fixed, "request_body_hex")),
    };
    let proof = HolderProof::decode(&hex_bytes(get(&fixed, "request_proof_hex"))).expect("proof");
    let frame = ProofRequestFrame::new(envelope.clone(), proof.clone()).expect("frame");

    let request_bytes = hex_bytes(get(&expected, "session_request_hex"));
    assert_eq!(
        frame.to_msgpack().expect("encode"),
        request_bytes,
        "proof request frame must match the vector"
    );
    assert_eq!(
        SessionFrame::Request(Box::new(frame))
            .encode()
            .expect("encode"),
        request_bytes,
        "SessionFrame::Request must match the vector"
    );
    let decoded = ProofRequestFrame::from_msgpack(&request_bytes).expect("decode");
    assert_eq!(decoded.envelope(), &envelope);
    assert_eq!(*decoded.proof(), proof);

    let response = ResponseEnvelope::ok(Some(9), hex_bytes(get(&fixed, "response_body_hex")));
    let response_bytes = hex_bytes(get(&expected, "session_response_hex"));
    assert_eq!(
        response.to_msgpack().expect("encode"),
        response_bytes,
        "response envelope must match the vector"
    );
    assert_eq!(
        ResponseEnvelope::from_msgpack(&response_bytes).expect("decode"),
        response
    );
    assert_eq!(
        SessionFrame::Response(response).encode().expect("encode"),
        response_bytes,
        "SessionFrame::Response must match the vector"
    );

    let error = ErrorEnvelope::new(Some(9), get(&fixed, "error_message"));
    let error_bytes = hex_bytes(get(&expected, "session_error_hex"));
    assert_eq!(
        error.to_msgpack().expect("encode"),
        error_bytes,
        "error envelope must match the vector"
    );
    assert_eq!(
        ErrorEnvelope::from_msgpack(&error_bytes).expect("decode"),
        error
    );
    assert_eq!(
        SessionFrame::Error(error).encode().expect("encode"),
        error_bytes,
        "SessionFrame::Error must match the vector"
    );
}
