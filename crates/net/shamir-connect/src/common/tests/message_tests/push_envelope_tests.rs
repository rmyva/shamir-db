use crate::common::envelope::{
    ErrorEnvelope, RequestEnvelope, RequestEnvelopeRef, RequestEnvelopeView, ResponseEnvelope,
};
use crate::common::push_envelope::{PushEnvelope, PushKind};

#[test]
fn role_tagged_envelopes_match_canonical_vectors() {
    let request = RequestEnvelope::new([0; 32], Some(7), vec![0xaa, 0xbb]);
    let request_bytes = request.to_msgpack().unwrap();
    assert_eq!(
        hex::encode(&request_bytes),
        "9400c420000000000000000000000000000000000000000000000000000000000000000007c402aabb"
    );
    assert_eq!(
        RequestEnvelope::from_msgpack(&request_bytes).unwrap(),
        request
    );
    assert_eq!(
        RequestEnvelopeView::from_msgpack(&request_bytes)
            .unwrap()
            .req,
        vec![0xaa, 0xbb]
    );
    let sid = [0; 32];
    let reference = RequestEnvelopeRef {
        session_id: &sid,
        request_id: Some(7),
        req: &[0xaa, 0xbb],
    };
    assert_eq!(reference.to_msgpack().unwrap(), request_bytes);
    let response = ResponseEnvelope::ok(Some(7), vec![0xaa, 0xbb]);
    let response_bytes = response.to_msgpack().unwrap();
    assert_eq!(hex::encode(&response_bytes), "930107c402aabb");
    assert_eq!(
        ResponseEnvelope::from_msgpack(&response_bytes).unwrap(),
        response
    );

    let error = ErrorEnvelope::new(None, "invalid_request");
    let error_bytes = error.to_msgpack().unwrap();
    assert_eq!(
        hex::encode(&error_bytes),
        "9302c0af696e76616c69645f72657175657374"
    );
    assert_eq!(ErrorEnvelope::from_msgpack(&error_bytes).unwrap(), error);
    let outer = rmpv::Value::Array(vec![
        rmpv::Value::from(3u64),
        rmpv::Value::Map(vec![
            (rmpv::Value::from(0u64), rmpv::Value::from(3u64)),
            (rmpv::Value::from(1u64), rmpv::Value::from(1u64)),
            (rmpv::Value::from(2u64), rmpv::Value::from(2u64)),
        ]),
    ]);
    let push_payload = rmp_serde::to_vec(&outer).unwrap();
    assert_eq!(hex::encode(push_payload), "920383000301010202");
}

#[test]
fn tagged_outer_push_bytes_are_canonical() {
    let push_payload = rmp_serde::to_vec(&rmpv::Value::Array(vec![
        rmpv::Value::from(3u64),
        rmpv::Value::Map(vec![
            (rmpv::Value::from(0u64), rmpv::Value::from(3u64)),
            (rmpv::Value::from(1u64), rmpv::Value::from(1u64)),
            (rmpv::Value::from(2u64), rmpv::Value::from(2u64)),
        ]),
    ]))
    .unwrap();
    assert_eq!(hex::encode(push_payload), "920383000301010202");
}

#[test]
fn named_and_malformed_session_envelopes_are_refused() {
    let named = hex::decode("83a372696407a3726573c402aabb").unwrap();
    assert!(RequestEnvelope::from_msgpack(&named).is_err());
    assert!(RequestEnvelopeView::from_msgpack(&named).is_err());

    for bytes in [
        hex::decode("930107c402aabb00").unwrap(),
        hex::decode("920007").unwrap(),
        hex::decode("930907c402aabb").unwrap(),
        hex::decode("930107c402aabb01").unwrap(),
    ] {
        assert!(RequestEnvelope::from_msgpack(&bytes).is_err());
        assert!(RequestEnvelopeView::from_msgpack(&bytes).is_err());
    }
}

#[test]
fn response_envelope_payload_has_canonical_numeric_bytes() {
    let response = ResponseEnvelope::ok(Some(7), vec![0xaa, 0xbb]);
    assert_eq!(
        hex::encode(response.to_msgpack().unwrap()),
        "930107c402aabb"
    );
}

#[test]
fn push_kind_round_trip() {
    for kind in [
        PushKind::Ready,
        PushKind::Event,
        PushKind::Gap,
        PushKind::SlowConsumer,
        PushKind::Closed,
    ] {
        let bytes = rmp_serde::to_vec_named(&kind).unwrap();
        let back: PushKind = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(back, kind);
    }
}

#[test]
fn push_envelope_round_trip() {
    let envelope = PushEnvelope {
        push: PushKind::Event,
        sub: 42,
        seq: 7,
        data: Some(vec![1, 2, 3]),
        gap_at: None,
    };
    let bytes = rmp_serde::to_vec_named(&envelope).unwrap();
    let back: PushEnvelope = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(back, envelope);
}

#[test]
fn push_envelope_gap() {
    let envelope = PushEnvelope {
        push: PushKind::Gap,
        sub: 1,
        seq: 100,
        data: None,
        gap_at: Some(50),
    };
    let bytes = rmp_serde::to_vec_named(&envelope).unwrap();
    let back: PushEnvelope = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(back, envelope);
    assert_eq!(back.gap_at, Some(50));
}

#[test]
fn push_data_encodes_as_msgpack_bin() {
    let envelope = PushEnvelope {
        push: PushKind::Event,
        sub: 1,
        seq: 2,
        data: Some(vec![1, 2, 3]),
        gap_at: None,
    };
    let bytes = rmp_serde::to_vec_named(&envelope).unwrap();
    let expected: [u8; 5] = [0xc4, 0x03, 0x01, 0x02, 0x03];
    assert!(bytes.windows(5).any(|w| w == expected));
    let back: PushEnvelope = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(back, envelope);
}
