use crate::admin::{ActivityKind, ActivityScope, ListActivityReq};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const NAMED: &[u8] = &[
    0x85, 0xad, b'l', b'i', b's', b't', b'_', b'a', b'c', b't', b'i', b'v', b'i', b't', b'y', 0xc3,
    0xa5, b's', b'c', b'o', b'p', b'e', 0xa3, b'o', b'w', b'n', 0xa4, b'k', b'i', b'n', b'd', 0xa8,
    b'r', b'e', b'q', b'u', b'e', b's', b't', b's', 0xa5, b'l', b'i', b'm', b'i', b't', 0x0a, 0xac,
    b'c', b'o', b'n', b't', b'i', b'n', b'u', b'a', b't', b'i', b'o', b'n', 0xa1, b'c',
];
const NUMERIC: &[u8] = &[0x84, 0x00, 0x01, 0x01, 0x01, 0x02, 0x0a, 0x03, 0xa1, b'c'];
const NUMERIC_WITHOUT_OPTIONS: &[u8] = &[0x82, 0x00, 0x01, 0x01, 0x01];
const NUMERIC_WITHOUT_LIMIT: &[u8] = &[0x83, 0x00, 0x01, 0x01, 0x01, 0x03, 0xa1, b'c'];
const NUMERIC_WITHOUT_CONTINUATION: &[u8] = &[0x83, 0x00, 0x01, 0x01, 0x01, 0x02, 0x0a];

fn value(limit: Option<u32>, continuation: Option<&str>) -> ListActivityReq {
    ListActivityReq {
        scope: ActivityScope::Own,
        kind: ActivityKind::Requests,
        limit,
        continuation: continuation.map(str::to_owned),
    }
}

fn assert_error(bytes: &[u8], expected: typed_error_contract::Expected) {
    assert!(!crate::wire::codec::is_wire_mode());
    let error = wire_decode::<ListActivityReq>(bytes).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

fn assert_positional_error(bytes: &[u8]) {
    assert!(!crate::wire::codec::is_wire_mode());
    assert!(matches!(
        wire_decode::<ListActivityReq>(bytes),
        Err(StrictIdsError::PositionalStruct)
    ));
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn list_activity_req_preserves_named_form_and_uses_numeric_payload() {
    let with_options = value(Some(10), Some("c"));
    assert_eq!(rmp_serde::to_vec_named(&with_options).unwrap(), NAMED);
    assert_eq!(
        rmp_serde::from_slice::<ListActivityReq>(NAMED).unwrap(),
        with_options
    );

    // Payload only; the operation marker is supplied separately by BatchOp.
    assert_eq!(wire_encode(&with_options).unwrap(), NUMERIC);
    assert_eq!(
        wire_decode::<ListActivityReq>(NUMERIC).unwrap(),
        with_options
    );
    assert_eq!(
        wire_decode::<ListActivityReq>(&wire_encode(&with_options).unwrap()).unwrap(),
        with_options
    );
    assert!(!crate::wire::codec::is_wire_mode());

    let without_options = value(None, None);
    assert_eq!(
        wire_encode(&without_options).unwrap(),
        NUMERIC_WITHOUT_OPTIONS
    );
    assert_eq!(
        wire_decode::<ListActivityReq>(NUMERIC_WITHOUT_OPTIONS).unwrap(),
        without_options
    );
    assert_eq!(
        wire_decode::<ListActivityReq>(&wire_encode(&without_options).unwrap()).unwrap(),
        without_options
    );

    // Omitting id 2 leaves id 3 present; the continuation field does not collapse into id 2.
    let without_limit = value(None, Some("c"));
    assert_eq!(wire_encode(&without_limit).unwrap(), NUMERIC_WITHOUT_LIMIT);
    assert_eq!(
        wire_decode::<ListActivityReq>(NUMERIC_WITHOUT_LIMIT).unwrap(),
        without_limit
    );

    let without_continuation = value(Some(10), None);
    assert_eq!(
        wire_encode(&without_continuation).unwrap(),
        NUMERIC_WITHOUT_CONTINUATION
    );
    assert_eq!(
        wire_decode::<ListActivityReq>(NUMERIC_WITHOUT_CONTINUATION).unwrap(),
        without_continuation
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn list_activity_req_nested_enum_ids_follow_declaration_order() {
    // Explicit declaration-index oracle: ActivityScope::All/Own are 0/1, and
    // ActivityKind::Sessions/Requests/Transactions/Cursors/All are 0/1/2/3/4.
    let cases = [
        (ActivityScope::All, ActivityKind::Sessions, 0, 0),
        (ActivityScope::All, ActivityKind::Requests, 0, 1),
        (ActivityScope::All, ActivityKind::Transactions, 0, 2),
        (ActivityScope::All, ActivityKind::Cursors, 0, 3),
        (ActivityScope::All, ActivityKind::All, 0, 4),
        (ActivityScope::Own, ActivityKind::Sessions, 1, 0),
        (ActivityScope::Own, ActivityKind::Requests, 1, 1),
        (ActivityScope::Own, ActivityKind::Transactions, 1, 2),
        (ActivityScope::Own, ActivityKind::Cursors, 1, 3),
        (ActivityScope::Own, ActivityKind::All, 1, 4),
    ];

    for (scope, kind, scope_id, kind_id) in cases {
        let request = ListActivityReq {
            scope,
            kind,
            limit: None,
            continuation: None,
        };
        let expected = [0x82, 0x00, scope_id, 0x01, kind_id];
        assert_eq!(wire_encode(&request).unwrap(), expected);
        assert_eq!(wire_decode::<ListActivityReq>(&expected).unwrap(), request);
    }
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn list_activity_req_rejects_invalid_numeric_payloads() {
    // Each required field is independently required; unknown ids and wrong payload types are
    // ordinary strict-struct decode errors.
    assert_error(&[0x81, 0x01, 0x01], typed_error_contract::Expected::Decode);
    assert_error(&[0x81, 0x00, 0x00], typed_error_contract::Expected::Decode);
    assert_error(
        &[0x83, 0x00, 0x00, 0x01, 0x00, 0x04, 0xc0],
        typed_error_contract::Expected::Decode,
    );
    assert_error(
        &[0x82, 0x00, 0xc0, 0x01, 0x00],
        typed_error_contract::Expected::Decode,
    );

    // The old named marker is never accepted by the numeric decoder; identifiers are unsigned-only.
    assert_error(NAMED, typed_error_contract::Expected::InvalidIdentifier);
    assert_error(
        &[0x81, 0xd0, 0x00, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0xc0], typed_error_contract::Expected::Decode);
    assert_positional_error(&[0x94, 0x00, 0x00, 0x00, 0x00]);

    let mut trailing = NUMERIC.to_vec();
    trailing.push(0xff);
    assert_error(&trailing, typed_error_contract::Expected::Decode);
}
