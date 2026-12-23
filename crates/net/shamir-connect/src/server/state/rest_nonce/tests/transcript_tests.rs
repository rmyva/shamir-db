//! Tests for the REST request proof transcript and its pinned vectors.

use serde::Deserialize;

use crate::common::crypto::sha256;
use crate::common::domain_tags::SESSION_REST_REQUEST_V1;
use crate::common::handle::{HandleDigest, SessionHandle};
use crate::server::state::rest_nonce::layout::{
    decode_authorization_header, encode_authorization_header,
};
use crate::server::state::rest_nonce::nonce::RestNonce;
use crate::server::state::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};

#[derive(Deserialize)]
struct VectorFile {
    format: String,
    cases: Vec<VectorCase>,
}

#[derive(Deserialize)]
struct VectorCase {
    name: String,
    input: VectorInput,
    expected: VectorExpected,
}

#[derive(Deserialize)]
struct VectorInput {
    handle_hex: String,
    generation: u64,
    generation_nonce_hex: String,
    request_nonce_hex: String,
    audience: String,
    authority: String,
    method: String,
    path: String,
    content_type: String,
    request_id: u32,
    body_hex: String,
}

#[derive(Deserialize)]
struct VectorExpected {
    handle_wire: String,
    handle_digest_hex: String,
    request_nonce_wire: String,
    authorization_header: String,
    body_sha256_hex: String,
    transcript_hex: String,
}

fn hex_bytes(value: &str) -> Vec<u8> {
    hex::decode(value).unwrap()
}

fn hex_fixed<const N: usize>(value: &str) -> [u8; N] {
    hex_bytes(value).try_into().unwrap()
}

fn fields_for(input: &VectorInput, body_sha256: [u8; 32]) -> RestRequestProofFields {
    RestRequestProofFields {
        handle_digest: SessionHandle::from_bytes(hex_fixed(&input.handle_hex)).digest(),
        generation: input.generation,
        generation_nonce: hex_fixed(&input.generation_nonce_hex),
        request_nonce: hex_fixed(&input.request_nonce_hex),
        audience: input.audience.clone(),
        authority: input.authority.clone(),
        method: input.method.clone(),
        path: input.path.clone(),
        content_type: input.content_type.clone(),
        request_id: input.request_id,
        body_sha256,
    }
}

#[test]
fn pinned_vectors_match_byte_for_byte() {
    let vector: VectorFile = toml::from_str(include_str!(
        "../../../../../test-vectors/rest_request_proof_v1.toml"
    ))
    .unwrap();
    assert_eq!(vector.format, "SHAMIR-SESSION-REST-REQUEST-v1");
    for case in &vector.cases {
        let handle = SessionHandle::from_bytes(hex_fixed(&case.input.handle_hex));
        assert_eq!(
            handle.to_wire_string(),
            case.expected.handle_wire,
            "{}",
            case.name
        );
        assert_eq!(
            hex::encode(handle.digest().as_bytes()),
            case.expected.handle_digest_hex,
            "{}",
            case.name
        );
        let request_nonce = RestNonce::from_bytes(hex_fixed(&case.input.request_nonce_hex));
        assert_eq!(
            request_nonce.to_wire_string(),
            case.expected.request_nonce_wire,
            "{}",
            case.name
        );
        assert_eq!(
            encode_authorization_header(&handle),
            case.expected.authorization_header,
            "{}",
            case.name
        );
        assert_eq!(
            decode_authorization_header(&case.expected.authorization_header).unwrap(),
            handle,
            "{}",
            case.name
        );
        let body = hex_bytes(&case.input.body_hex);
        let body_sha256 = sha256(&body);
        assert_eq!(
            hex::encode(body_sha256),
            case.expected.body_sha256_hex,
            "{}",
            case.name
        );
        let fields = fields_for(&case.input, body_sha256);
        assert_eq!(
            hex::encode(build_rest_request_proof_transcript(&fields)),
            case.expected.transcript_hex,
            "{}",
            case.name
        );
    }
}

fn sample_fields() -> RestRequestProofFields {
    RestRequestProofFields {
        handle_digest: HandleDigest::from_bytes([0x01; 32]),
        generation: 1,
        generation_nonce: [0x02; 32],
        request_nonce: [0x03; 32],
        audience: "rest:api.example:8443".to_owned(),
        authority: "api.example:8443".to_owned(),
        method: "POST".to_owned(),
        path: "/shamir/v1/request".to_owned(),
        content_type: "application/msgpack".to_owned(),
        request_id: 7,
        body_sha256: [0x04; 32],
    }
}

#[test]
fn transcript_starts_with_tag_and_version() {
    let transcript = build_rest_request_proof_transcript(&sample_fields());
    assert!(transcript.starts_with(SESSION_REST_REQUEST_V1));
    assert_eq!(transcript[SESSION_REST_REQUEST_V1.len()], 1);
}

#[test]
fn mutating_any_field_changes_the_transcript() {
    let body_sha256 = sha256(b"payload");
    let fields = fields_for(
        &VectorInput {
            handle_hex: "1212121212121212121212121212121212121212121212121212121212121212"
                .to_owned(),
            generation: 1,
            generation_nonce_hex:
                "3333333333333333333333333333333333333333333333333333333333333333".to_owned(),
            request_nonce_hex: "4444444444444444444444444444444444444444444444444444444444444444"
                .to_owned(),
            audience: "rest:api.example:8443".to_owned(),
            authority: "api.example:8443".to_owned(),
            method: "POST".to_owned(),
            path: "/shamir/v1/request".to_owned(),
            content_type: "application/msgpack".to_owned(),
            request_id: 7,
            body_hex: String::new(),
        },
        body_sha256,
    );
    let baseline = build_rest_request_proof_transcript(&fields);

    let mutations: Vec<RestRequestProofFields> = vec![
        RestRequestProofFields {
            handle_digest: HandleDigest::from_bytes([0x99; 32]),
            ..fields.clone()
        },
        RestRequestProofFields {
            generation: 2,
            ..fields.clone()
        },
        RestRequestProofFields {
            generation_nonce: [0x99; 32],
            ..fields.clone()
        },
        RestRequestProofFields {
            request_nonce: [0x99; 32],
            ..fields.clone()
        },
        RestRequestProofFields {
            audience: "rest:other.example".to_owned(),
            ..fields.clone()
        },
        RestRequestProofFields {
            authority: "other.example".to_owned(),
            ..fields.clone()
        },
        RestRequestProofFields {
            method: "PUT".to_owned(),
            ..fields.clone()
        },
        RestRequestProofFields {
            path: "/shamir/v1/ping".to_owned(),
            ..fields.clone()
        },
        RestRequestProofFields {
            content_type: "application/json".to_owned(),
            ..fields.clone()
        },
        RestRequestProofFields {
            request_id: 8,
            ..fields.clone()
        },
        RestRequestProofFields {
            body_sha256: [0x99; 32],
            ..fields.clone()
        },
    ];
    for mutated in &mutations {
        assert_ne!(
            build_rest_request_proof_transcript(mutated),
            baseline,
            "mutation should change the transcript"
        );
    }
    // The untouched copy is unchanged (clone equality sanity check).
    assert_eq!(build_rest_request_proof_transcript(&fields), baseline);
}

#[test]
fn debug_output_redacts_secrets() {
    let fields = sample_fields();
    let debug = format!("{fields:?}");
    assert!(debug.contains("REDACTED"));
    assert!(!debug.contains(&hex::encode(fields.generation_nonce)));
    assert!(!debug.contains(&hex::encode(fields.request_nonce)));
    assert!(!debug.contains(&hex::encode(fields.body_sha256)));
}
