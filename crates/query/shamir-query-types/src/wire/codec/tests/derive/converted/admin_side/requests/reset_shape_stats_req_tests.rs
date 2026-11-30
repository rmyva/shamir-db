use crate::admin::ResetShapeStatsReq;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const NAMED: &[u8] = &[
    0x82, 0xb1, b'r', b'e', b's', b'e', b't', b'_', b's', b'h', b'a', b'p', b'e', b'_', b's', b't',
    b'a', b't', b's', 0xc3, 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
];
const NUMERIC: &[u8] = &[0x81, 0x00, 0xa4, b'm', b'a', b'i', b'n'];

fn value() -> ResetShapeStatsReq {
    ResetShapeStatsReq {
        repo: "main".into(),
    }
}

fn assert_error(bytes: &[u8], expected: typed_error_contract::Expected) {
    assert!(!crate::wire::codec::is_wire_mode());
    let error = wire_decode::<ResetShapeStatsReq>(bytes).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn reset_shape_stats_req_preserves_named_form_and_uses_numeric_payload() {
    let value = value();
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), NAMED);
    assert_eq!(
        rmp_serde::from_slice::<ResetShapeStatsReq>(NAMED).unwrap(),
        value
    );

    // Payload only: `repo` is declaration-index field 0; BatchOp supplies routing separately.
    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<ResetShapeStatsReq>(NUMERIC).unwrap(), value);
    assert_eq!(
        wire_decode::<ResetShapeStatsReq>(&wire_encode(&value).unwrap()).unwrap(),
        value
    );
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn reset_shape_stats_req_rejects_invalid_numeric_payloads() {
    // Missing required `repo` and unknown numeric field id are ordinary strict-struct decode errors,
    // not enum identifier/shape errors.
    assert_error(&[0x80], typed_error_contract::Expected::Decode);
    assert_error(
        &[0x82, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0x01, 0xc0],
        typed_error_contract::Expected::Decode,
    );
    assert_error(&[0x81, 0x00, 0x01], typed_error_contract::Expected::Decode);

    // A legacy named marker is an identifier at the numeric struct site, and is rejected strictly.
    assert_error(NAMED, typed_error_contract::Expected::InvalidIdentifier);

    let positional = [0x91, 0xa4, b'm', b'a', b'i', b'n'];
    assert!(!crate::wire::codec::is_wire_mode());
    assert!(matches!(
        wire_decode::<ResetShapeStatsReq>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
    assert!(!crate::wire::codec::is_wire_mode());

    // Shared contract cases that apply to a struct site: identifiers stay unsigned-only. Struct
    // nil has a serde Decode error (the shared InvalidShape expectation is enum-specific).
    assert_error(
        &[0x81, 0xa1, b'x', 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0xc0], typed_error_contract::Expected::Decode);

    let trailing = [0x81, 0x00, 0xa4, b'm', b'a', b'i', b'n', 0xff];
    assert_error(&trailing, typed_error_contract::Expected::Decode);
}
