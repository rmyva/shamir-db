use crate::common::envelope::{ErrorEnvelope, RequestEnvelope, ResponseEnvelope, ROLE_PUSH};
use crate::common::push_envelope::{PushEnvelope, PushKind};
use rmpv::Value;

const VECTORS: &str = include_str!("../../../../test-vectors/numeric_session_envelopes.json");

fn string_field<'a>(object: &'a str, key: &str) -> &'a str {
    let marker = format!("\"{key}\": \"");
    let start = object.find(&marker).unwrap() + marker.len();
    let rest = &object[start..];
    &rest[..rest.find('"').unwrap()]
}

fn vector_rows() -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for object in VECTORS
        .split('{')
        .skip(1)
        .filter_map(|part| part.split('}').next())
    {
        if object.contains("session-envelope-") {
            rows.push((
                string_field(object, "name").to_owned(),
                string_field(object, "hex").to_owned(),
            ));
        }
    }
    rows
}

fn push_bytes(push: &PushEnvelope) -> Vec<u8> {
    let mut fields = vec![
        (Value::from(0u64), Value::from(3u64)),
        (Value::from(1u64), Value::from(push.sub)),
        (Value::from(2u64), Value::from(push.seq)),
    ];
    if let Some(data) = &push.data {
        fields.push((Value::from(3u64), Value::Binary(data.clone())));
    }
    if let Some(gap_at) = push.gap_at {
        fields.push((Value::from(4u64), Value::from(gap_at)));
    }
    rmp_serde::to_vec(&Value::Array(vec![
        Value::from(ROLE_PUSH),
        Value::Map(fields),
    ]))
    .unwrap()
}

#[test]
fn shared_session_envelope_vectors_round_trip() {
    let rows = vector_rows();
    assert_eq!(rows.len(), 4);
    for (name, row_hex) in rows {
        let expected_bytes = hex::decode(row_hex).unwrap();
        let encoded = match name.as_str() {
            "session-envelope-request" => {
                let envelope = RequestEnvelope::new([0; 32], Some(7), vec![0xaa, 0xbb]);
                let encoded = envelope.to_msgpack().unwrap();
                assert_eq!(encoded, expected_bytes);
                assert_eq!(
                    RequestEnvelope::from_msgpack(&expected_bytes).unwrap(),
                    envelope
                );
                encoded
            }
            "session-envelope-response" => {
                let envelope = ResponseEnvelope::ok(Some(7), vec![0xaa, 0xbb]);
                let encoded = envelope.to_msgpack().unwrap();
                assert_eq!(encoded, expected_bytes);
                assert_eq!(
                    ResponseEnvelope::from_msgpack(&expected_bytes).unwrap(),
                    envelope
                );
                encoded
            }
            "session-envelope-error" => {
                let envelope = ErrorEnvelope::new(None, "invalid_request");
                let encoded = envelope.to_msgpack().unwrap();
                assert_eq!(encoded, expected_bytes);
                assert_eq!(
                    ErrorEnvelope::from_msgpack(&expected_bytes).unwrap(),
                    envelope
                );
                encoded
            }
            "session-envelope-push-ready" => {
                let push = PushEnvelope {
                    push: PushKind::Ready,
                    sub: 1,
                    seq: 2,
                    data: None,
                    gap_at: None,
                };
                let encoded = push_bytes(&push);
                assert_eq!(encoded, expected_bytes);
                let decoded: Value = rmp_serde::from_slice(&expected_bytes).unwrap();
                let outer = decoded.as_array().unwrap();
                assert_eq!(outer[0].as_u64(), Some(3));
                let payload = outer[1].as_map().unwrap();
                assert_eq!(payload.len(), 3);
                assert_eq!(payload[0].0.as_u64(), Some(0));
                assert_eq!(payload[0].1.as_u64(), Some(3));
                assert_eq!(payload[1].0.as_u64(), Some(1));
                assert_eq!(payload[1].1.as_u64(), Some(1));
                assert_eq!(payload[2].0.as_u64(), Some(2));
                assert_eq!(payload[2].1.as_u64(), Some(2));
                let decoded = PushEnvelope {
                    push: PushKind::Ready,
                    sub: payload[1].1.as_u64().unwrap(),
                    seq: payload[2].1.as_u64().unwrap(),
                    data: None,
                    gap_at: None,
                };
                assert_eq!(decoded, push);
                assert_eq!(push_bytes(&decoded), expected_bytes);
                encoded
            }
            _ => panic!("unexpected session envelope vector: {name}"),
        };
        assert_eq!(encoded, expected_bytes);
    }
    for (name, row_hex) in vector_rows() {
        if name == "session-envelope-push-ready" {
            continue;
        }
        let mut mutated = hex::decode(row_hex).unwrap();
        mutated.push(0);
        let refused = match name.as_str() {
            "session-envelope-request" => RequestEnvelope::from_msgpack(&mutated).is_err(),
            "session-envelope-response" => ResponseEnvelope::from_msgpack(&mutated).is_err(),
            "session-envelope-error" => ErrorEnvelope::from_msgpack(&mutated).is_err(),
            _ => continue,
        };
        assert!(refused, "trailing byte accepted for {name}");
    }
}
