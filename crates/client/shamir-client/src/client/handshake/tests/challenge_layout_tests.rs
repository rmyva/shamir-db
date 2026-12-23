use crate::client::handshake::scram::decode_challenge_v2;
use crate::client::handshake::wire::decode_auth_ok_envelope;
use crate::error::ClientError;
use serde::Serialize;
use shamir_connect::common::wire::ChallengeRotationWire;

const OUTER_LAYOUT_VECTORS: &str = include_str!(
    "../../../../../../net/shamir-connect/test-vectors/challenge_outer_layout_v2.toml"
);

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The outer nine-slot layout plus, for a non-empty rotation slot, the inner triple (design 4.1 rule 4).
fn decode_full_layout(bytes: &[u8]) -> Result<(), ClientError> {
    let wire = decode_challenge_v2(bytes)?;
    if !wire.challenge_rotation.is_empty() {
        ChallengeRotationWire::decode(&wire.challenge_rotation)
            .map_err(|error| ClientError::handshake_with("invalid challenge layout", error))?;
    }
    Ok(())
}

fn decode_hex(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    assert_eq!(bytes.len() % 2, 0, "odd-length vector hex");
    bytes
        .chunks_exact(2)
        .map(|pair| {
            let high = hex_nibble(pair[0]).expect("invalid vector hex");
            let low = hex_nibble(pair[1]).expect("invalid vector hex");
            (high << 4) | low
        })
        .collect()
}

#[derive(Serialize)]
struct AuthOkWire {
    #[serde(with = "serde_bytes")]
    server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
    #[serde(with = "serde_bytes")]
    resumption_ticket: Vec<u8>,
    resumption_expires_at_ns: u64,
    server_query_version: u8,
    rotation_in_progress: u8,
}

#[test]
fn auth_ok_continuity_precedes_recovery_decode() {
    let bytes = rmp_serde::to_vec(&AuthOkWire {
        server_signature: vec![1; 64],
        server_pub_key: vec![2; 32],
        identity_sig: vec![3; 64],
        session_id: vec![4; 16],
        expires_at_ns: 1,
        resumption_ticket: Vec::new(),
        resumption_expires_at_ns: 0,
        server_query_version: 0,
        rotation_in_progress: 0xc1,
    })
    .unwrap();
    let envelope = decode_auth_ok_envelope(&bytes).unwrap();
    let expected_server_key = [5; 32];
    let mismatch = envelope.ensure_continuity(&expected_server_key);
    assert!(matches!(
        mismatch,
        Err(ClientError::ServerIdentityChanged(change)) if change.context.starts_with("server identity continuity failure")
    ));

    let matching_server_key: [u8; 32] = envelope.server_pub_key.as_slice().try_into().unwrap();
    envelope.ensure_continuity(&matching_server_key).unwrap();
    assert!(matches!(
        envelope.parse_recovery(),
        Err(ClientError::Decode(_))
    ));
}

#[test]
fn outer_challenge_layout_vectors_use_production_decoder() {
    // This corpus is deliberately read as plain key/value lines so the test
    // uses no TOML or hex dev-dependency in shamir-client.
    let rows: Vec<(String, String, String)> = OUTER_LAYOUT_VECTORS
        .split("[[rows]]")
        .skip(1)
        .map(|row| {
            let mut name = None;
            let mut expected = None;
            let mut hex = None;
            for line in row.lines() {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let value = value.trim().trim_matches('"');
                match key.trim() {
                    "name" => name = Some(value.to_owned()),
                    "expected" => expected = Some(value.to_owned()),
                    "hex" => hex = Some(value.to_owned()),
                    _ => {}
                }
            }
            (
                name.expect("vector row is missing name"),
                expected.expect("vector row is missing expected"),
                hex.expect("vector row is missing hex"),
            )
        })
        .collect();

    assert!(rows.len() >= 20);
    for (name, expected, hex) in rows {
        let bytes = decode_hex(&hex);
        let decoded = decode_full_layout(&bytes);
        match expected.as_str() {
            "accept" => assert!(decoded.is_ok(), "{name}"),
            "reject" => match decoded {
                Err(ClientError::Handshake {
                    context,
                    source: Some(source),
                }) => {
                    assert!(
                        context.contains("invalid challenge layout"),
                        "{name}: {context}"
                    );
                    assert!(
                        matches!(
                            source.downcast_ref::<shamir_connect::Error>(),
                            Some(shamir_connect::Error::ChallengeLayout)
                        ),
                        "{name}: expected typed challenge layout error, got {source}"
                    );
                }
                Err(error) => panic!("{name}: expected typed layout error, got {error}"),
                Ok(_) => panic!("{name}: expected typed layout error, got success"),
            },
            other => panic!("unexpected expectation {other}"),
        }
    }
}
