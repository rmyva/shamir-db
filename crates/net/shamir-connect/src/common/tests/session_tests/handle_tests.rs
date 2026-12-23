use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::common::crypto::sha256;
use crate::common::domain_tags::SESSION_HANDLE_DIGEST_V1;
use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
    HANDLE_WIRE_PREFIX,
};

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn next_base64_char(c: char) -> char {
    let position = BASE64_ALPHABET.iter().position(|&b| b == c as u8).unwrap();
    BASE64_ALPHABET[position + 1] as char
}

#[test]
fn wire_string_round_trips_with_prefix() {
    let handle = SessionHandle::from_bytes([0x12; 32]);
    let wire = handle.to_wire_string();
    assert!(wire.starts_with(HANDLE_WIRE_PREFIX));
    assert!(wire.starts_with("ss1."));
    assert_eq!(wire.len(), 4 + 43);
    assert_eq!(SessionHandle::parse_wire(&wire).unwrap(), handle);
}

#[test]
fn parse_wire_rejects_non_canonical_and_malformed_inputs() {
    let handle = SessionHandle::from_bytes([0x12; 32]);
    let wire = handle.to_wire_string();

    let wrong_prefix = format!("ss2.{}", &wire[4..]);
    assert!(SessionHandle::parse_wire(&wrong_prefix).is_err());

    let padded = format!("{}==", wire);
    assert!(SessionHandle::parse_wire(&padded).is_err());

    let short = format!("ss1.{}", URL_SAFE_NO_PAD.encode([0u8; 31]));
    assert!(SessionHandle::parse_wire(&short).is_err());

    let long = format!("ss1.{}", URL_SAFE_NO_PAD.encode([0u8; 33]));
    assert!(SessionHandle::parse_wire(&long).is_err());

    assert!(SessionHandle::parse_wire(&format!(" {wire}")).is_err());
    assert!(SessionHandle::parse_wire(&format!("{wire} ")).is_err());
    assert!(SessionHandle::parse_wire(&format!("{wire}\n")).is_err());

    let last_char = wire.chars().last().unwrap();
    let non_canonical = format!("{}{}", &wire[..wire.len() - 1], next_base64_char(last_char));
    assert_ne!(non_canonical, wire);
    assert!(SessionHandle::parse_wire(&non_canonical).is_err());
}

#[test]
fn digest_is_deterministic_and_domain_separated() {
    let handle_a = SessionHandle::from_bytes([0x12; 32]);
    let handle_b = SessionHandle::from_bytes([0x34; 32]);

    assert_eq!(handle_a.digest(), handle_a.digest());
    assert_ne!(handle_a.digest(), handle_b.digest());

    let mut input = Vec::new();
    input.extend_from_slice(SESSION_HANDLE_DIGEST_V1);
    input.extend_from_slice(&[0x12; 32]);
    assert_eq!(handle_a.digest(), HandleDigest::from_bytes(sha256(&input)));
}

#[test]
fn generation_starts_at_one_and_checks_overflow() {
    assert_eq!(Generation::INITIAL.as_u64(), 1);
    let second = Generation::INITIAL.next().unwrap();
    assert_eq!(second.as_u64(), 2);
    assert_eq!(Generation::from_u64(41).next().unwrap().as_u64(), 42);
    assert_eq!(Generation::from_u64(9).as_u64(), 9);
    assert!(Generation::from_u64(u64::MAX).next().is_none());
    assert!(Generation::INITIAL < second);
}

#[test]
fn debug_outputs_redact_secret_bytes() {
    let handle_debug = format!("{:?}", SessionHandle::from_bytes([0xab; 32]));
    assert!(handle_debug.contains("REDACTED"));
    assert!(!handle_debug.contains("abab"));
    assert!(!handle_debug.contains("171, 171"));

    let digest_debug = format!("{:?}", HandleDigest::from_bytes([0xab; 32]));
    assert!(digest_debug.contains("REDACTED"));
    assert!(!digest_debug.contains("abab"));
    assert!(!digest_debug.contains("171, 171"));

    let identity_debug = format!("{:?}", SessionIdentity::from_bytes([0xab; 32]));
    assert!(identity_debug.contains("REDACTED"));
    assert!(!identity_debug.contains("abab"));
    assert!(!identity_debug.contains("171, 171"));

    let generation_nonce_debug = format!("{:?}", GenerationNonce::from_bytes([0xab; 32]));
    assert!(generation_nonce_debug.contains("REDACTED"));
    assert!(!generation_nonce_debug.contains("abab"));
    assert!(!generation_nonce_debug.contains("171, 171"));

    let connection_nonce_debug = format!("{:?}", ConnectionNonce::from_bytes([0xab; 32]));
    assert!(connection_nonce_debug.contains("REDACTED"));
    assert!(!connection_nonce_debug.contains("abab"));
    assert!(!connection_nonce_debug.contains("171, 171"));

    assert_eq!(format!("{:?}", Generation::INITIAL), "Generation(1)");
}

#[test]
fn try_generate_produces_non_zero_values() {
    for _ in 0..4 {
        let handle = SessionHandle::try_generate().unwrap();
        assert!(handle.as_bytes().iter().any(|&b| b != 0));
        let wire = handle.to_wire_string();
        assert_eq!(SessionHandle::parse_wire(&wire).unwrap(), handle);

        let identity = SessionIdentity::try_generate().unwrap();
        assert!(identity.as_bytes().iter().any(|&b| b != 0));

        let generation_nonce = GenerationNonce::try_generate().unwrap();
        assert!(generation_nonce.as_bytes().iter().any(|&b| b != 0));

        let connection_nonce = ConnectionNonce::try_generate().unwrap();
        assert!(connection_nonce.as_bytes().iter().any(|&b| b != 0));
    }
}

#[derive(serde::Deserialize)]
struct HandleVector {
    fixed: HandleVectorFixed,
    expected: HandleVectorExpected,
}

#[derive(serde::Deserialize)]
struct HandleVectorFixed {
    handle_hex: String,
}

#[derive(serde::Deserialize)]
struct HandleVectorExpected {
    handle_wire: String,
    handle_digest_hex: String,
}

#[test]
fn auth_key_session_vector_pins_handle_wire_and_digest() {
    let vector: HandleVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_session_v1.toml"
    ))
    .unwrap();
    let handle_bytes: [u8; 32] = hex::decode(&vector.fixed.handle_hex)
        .unwrap()
        .try_into()
        .unwrap();
    let handle = SessionHandle::from_bytes(handle_bytes);
    assert_eq!(handle.to_wire_string(), vector.expected.handle_wire);
    let digest: [u8; 32] = hex::decode(&vector.expected.handle_digest_hex)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(handle.digest(), HandleDigest::from_bytes(digest));
}
