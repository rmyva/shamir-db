use crate::admin::ListShapeStatsReq;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const NAMED_WITH_LIMIT: &[u8] = &[
    0x83, 0xb0, b'l', b'i', b's', b't', b'_', b's', b'h', b'a', b'p', b'e', b'_', b's', b't', b'a',
    b't', b's', 0xc3, 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n', 0xa5, b'l', b'i',
    b'm', b'i', b't', 0x40,
];
const NAMED_WITHOUT_LIMIT: &[u8] = &[
    0x82, 0xb0, b'l', b'i', b's', b't', b'_', b's', b'h', b'a', b'p', b'e', b'_', b's', b't', b'a',
    b't', b's', 0xc3, 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
];
const NUMERIC_WITH_LIMIT: &[u8] = &[0x82, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x01, 0x40];
const NUMERIC_WITHOUT_LIMIT: &[u8] = &[0x81, 0x00, 0xa4, b'm', b'a', b'i', b'n'];

fn value(limit: Option<u32>) -> ListShapeStatsReq {
    ListShapeStatsReq {
        repo: "main".into(),
        limit,
    }
}

fn assert_error(bytes: &[u8], expected: typed_error_contract::Expected) {
    assert!(!crate::wire::codec::is_wire_mode());
    let error = wire_decode::<ListShapeStatsReq>(bytes).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn list_shape_stats_req_preserves_named_form_and_uses_numeric_payload() {
    let with_limit = value(Some(64));
    assert_eq!(
        rmp_serde::to_vec_named(&with_limit).unwrap(),
        NAMED_WITH_LIMIT
    );
    assert_eq!(
        rmp_serde::from_slice::<ListShapeStatsReq>(NAMED_WITH_LIMIT).unwrap(),
        with_limit
    );

    // Payload only: `repo` is declaration-index field 0 and `limit` is field 1;
    // BatchOp supplies routing separately.
    assert_eq!(wire_encode(&with_limit).unwrap(), NUMERIC_WITH_LIMIT);
    assert_eq!(
        wire_decode::<ListShapeStatsReq>(NUMERIC_WITH_LIMIT).unwrap(),
        with_limit
    );
    assert_eq!(
        wire_decode::<ListShapeStatsReq>(&wire_encode(&with_limit).unwrap()).unwrap(),
        with_limit
    );
    assert!(!crate::wire::codec::is_wire_mode());

    let without_limit = value(None);
    assert_eq!(
        rmp_serde::to_vec_named(&without_limit).unwrap(),
        NAMED_WITHOUT_LIMIT
    );
    assert_eq!(
        rmp_serde::from_slice::<ListShapeStatsReq>(NAMED_WITHOUT_LIMIT).unwrap(),
        without_limit
    );
    assert_eq!(wire_encode(&without_limit).unwrap(), NUMERIC_WITHOUT_LIMIT);
    // The encoded map has one entry, so id 1 remains absent instead of receiving the server default.
    assert_eq!(
        wire_decode::<ListShapeStatsReq>(NUMERIC_WITHOUT_LIMIT).unwrap(),
        without_limit
    );
    assert_eq!(
        wire_decode::<ListShapeStatsReq>(&wire_encode(&without_limit).unwrap()).unwrap(),
        without_limit
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn list_shape_stats_req_rejects_invalid_numeric_payloads() {
    // Missing required `repo`, unknown numeric id, and a value of the wrong type are strict
    // struct decode errors rather than identifier/shape errors.
    assert_error(&[0x80], typed_error_contract::Expected::Decode);
    assert_error(&[0x81, 0x01, 0x40], typed_error_contract::Expected::Decode);
    assert_error(
        &[0x82, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0xc0],
        typed_error_contract::Expected::Decode,
    );
    assert_error(&[0x81, 0x00, 0x01], typed_error_contract::Expected::Decode);

    // Named identifiers, including the legacy routing marker, are refused by StrictIds.
    assert_error(
        NAMED_WITH_LIMIT,
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(
        &[0x81, 0xa1, b'x', 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(
        &[0x81, 0xd0, 0x00, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );

    // The shared enum contract's malformed top-level shapes that apply to a struct site.
    assert_error(&[0xa1, b'x'], typed_error_contract::Expected::Decode);
    assert_error(&[0xc0], typed_error_contract::Expected::Decode);

    let positional = [0x92, 0xa4, b'm', b'a', b'i', b'n', 0x40];
    assert!(!crate::wire::codec::is_wire_mode());
    assert!(matches!(
        wire_decode::<ListShapeStatsReq>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
    assert!(!crate::wire::codec::is_wire_mode());

    let trailing = [0x81, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0xff];
    assert_error(&trailing, typed_error_contract::Expected::Decode);
}
