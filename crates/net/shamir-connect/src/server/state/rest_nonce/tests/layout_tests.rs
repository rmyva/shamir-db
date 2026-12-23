//! Tests for REST wire constants and header encoding helpers.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::common::credential::HolderProof;
use crate::common::handle::{SessionHandle, HANDLE_WIRE_PREFIX};
use crate::common::time::ns;
use crate::server::state::rest_nonce::layout::{
    decode_authorization_header, decode_rest_proof_header, encode_authorization_header,
    encode_request_id_header, encode_rest_proof_header, parse_request_id_header,
    MAX_OUTSTANDING_REST_NONCES, REST_AUTH_SCHEME, REST_CONTENT_TYPE, REST_NONCE_BYTES,
    REST_NONCE_TTL_NS, REST_PING_PATH, REST_REQUEST_PATH, REST_REQUEST_PROOF_VERSION,
};
use crate::server::state::rest_nonce::nonce::RestNonce;

const URL_SAFE_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[test]
fn layout_constants_are_stable() {
    assert_eq!(REST_PING_PATH, "/shamir/v1/ping");
    assert_eq!(REST_REQUEST_PATH, "/shamir/v1/request");
    assert_eq!(REST_CONTENT_TYPE, "application/msgpack");
    assert_eq!(REST_AUTH_SCHEME, "ShamirSession");
    assert_eq!(REST_REQUEST_PROOF_VERSION, 1);
    assert_eq!(REST_NONCE_BYTES, 32);
    assert_eq!(REST_NONCE_TTL_NS, 30 * ns::SECOND);
    assert_eq!(MAX_OUTSTANDING_REST_NONCES, 32);
}

#[test]
fn proof_header_round_trips_mac_and_ed25519() {
    let proofs = [
        HolderProof::Mac([0x22; 32]),
        HolderProof::Ed25519([0x11; 64]),
    ];
    for proof in &proofs {
        let header = encode_rest_proof_header(proof);
        assert!(!header.contains('='));
        assert_eq!(decode_rest_proof_header(&header).unwrap(), *proof);
    }
}

#[test]
fn proof_header_rejects_malformed_values() {
    let valid = encode_rest_proof_header(&HolderProof::Mac([0x22; 32]));

    assert!(decode_rest_proof_header("").is_err());
    // Padded base64.
    assert!(decode_rest_proof_header(&format!("{valid}=")).is_err());
    // Embedded whitespace.
    assert!(decode_rest_proof_header(&format!("{valid} ")).is_err());
    assert!(decode_rest_proof_header(&format!(" {valid}")).is_err());
    // Wrong decoded length (drop two chars, re-pad cannot apply; truncated).
    assert!(decode_rest_proof_header(&valid[..valid.len() - 2]).is_err());
    // Unknown kind byte (0x00).
    let mut bad_kind = vec![0u8];
    bad_kind.extend_from_slice(&[0x22; 32]);
    assert!(decode_rest_proof_header(&URL_SAFE_NO_PAD.encode(&bad_kind)).is_err());
    // Trailing byte after a valid proof.
    let mut trailing = HolderProof::Mac([0x22; 32]).encode();
    trailing.push(0x00);
    assert!(decode_rest_proof_header(&URL_SAFE_NO_PAD.encode(&trailing)).is_err());
}

#[test]
fn authorization_header_round_trips() {
    let handle = SessionHandle::from_bytes([0x12; 32]);
    let header = encode_authorization_header(&handle);
    assert_eq!(
        header,
        format!("{REST_AUTH_SCHEME} {}", handle.to_wire_string())
    );
    assert_eq!(decode_authorization_header(&header).unwrap(), handle);
}

#[test]
fn authorization_header_rejects_malformed_values() {
    let handle = SessionHandle::from_bytes([0x12; 32]);
    let wire = handle.to_wire_string();

    // Wrong scheme.
    assert!(decode_authorization_header(&format!("Bearer {wire}")).is_err());
    // Missing space.
    assert!(decode_authorization_header(&format!("{REST_AUTH_SCHEME}{wire}")).is_err());
    // Double space.
    assert!(decode_authorization_header(&format!("{REST_AUTH_SCHEME}  {wire}")).is_err());
    // Trailing space.
    assert!(decode_authorization_header(&format!("{REST_AUTH_SCHEME} {wire} ")).is_err());
    // Empty remainder.
    assert!(decode_authorization_header(&format!("{REST_AUTH_SCHEME} ")).is_err());
    // Non-canonical handle (padded base64 remainder).
    let padded = format!("{}=", &wire[HANDLE_WIRE_PREFIX.len()..]);
    assert!(decode_authorization_header(&format!("{REST_AUTH_SCHEME} ss1.{padded}")).is_err());
}

#[test]
fn request_id_header_round_trips() {
    for request_id in [0u32, 7, u32::MAX] {
        assert_eq!(
            parse_request_id_header(&encode_request_id_header(request_id)).unwrap(),
            request_id
        );
    }
    assert_eq!(encode_request_id_header(0), "0");
    assert_eq!(encode_request_id_header(u32::MAX), "4294967295");
}

#[test]
fn request_id_header_rejects_malformed_values() {
    for value in ["", "00", "07", "+1", "-1", "1 ", "abc", "4294967296"] {
        assert!(
            parse_request_id_header(value).is_err(),
            "request id should be rejected: {value}"
        );
    }
    assert!(parse_request_id_header("0").is_ok());
}

#[test]
fn rest_nonce_wire_string_round_trips() {
    let nonce = RestNonce::from_bytes([0x44; 32]);
    let wire = nonce.to_wire_string();
    assert!(!wire.contains('='));
    assert_eq!(RestNonce::parse_wire(&wire).unwrap(), nonce);
}

#[test]
fn rest_nonce_parse_rejects_malformed_wire() {
    let wire = RestNonce::from_bytes([0x44; 32]).to_wire_string();

    assert!(RestNonce::parse_wire("").is_err());
    // Padding.
    assert!(RestNonce::parse_wire(&format!("{wire}=")).is_err());
    // Non-canonical trailing bits: bump the last alphabet char.
    let mut chars: Vec<char> = wire.chars().collect();
    let last_idx = chars.len() - 1;
    let last = chars[last_idx] as u8;
    let index = URL_SAFE_ALPHABET.iter().position(|&c| c == last).unwrap();
    chars[last_idx] = URL_SAFE_ALPHABET[(index + 1) % 64] as char;
    let mutated: String = chars.into_iter().collect();
    assert!(RestNonce::parse_wire(&mutated).is_err());
    // Wrong decoded length (31 bytes).
    let short_wire = URL_SAFE_NO_PAD.encode([0x44u8; 31]);
    assert!(RestNonce::parse_wire(&short_wire).is_err());
}

#[test]
fn rest_nonce_debug_redacts() {
    let debug = format!("{:?}", RestNonce::from_bytes([0x44; 32]));
    assert!(debug.contains("REDACTED"));
    assert!(!debug.contains(&RestNonce::from_bytes([0x44; 32]).to_wire_string()));
}

#[test]
fn rest_nonce_try_generate_yields_parseable_non_zero() {
    let nonce = RestNonce::try_generate().unwrap();
    assert!(nonce.as_bytes().iter().any(|&b| b != 0));
    let wire = nonce.to_wire_string();
    assert_eq!(RestNonce::parse_wire(&wire).unwrap(), nonce);
}
