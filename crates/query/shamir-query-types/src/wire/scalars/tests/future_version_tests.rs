//! What a newer peer sends: replies and requests this build does not fully
//! know.

use crate::wire::preflight::{
    decode_db_request, decode_db_response, decode_future_fault, peek_query_version, FutureFault,
};
use crate::wire::scalars::wire_fault::WireFaultCode;

/// `{14: {0: 112, 11: "later"}}`: a code and a member from the future.
const UNKNOWN_CODE: &[u8] = &[
    0x81, 0x0e, 0x82, 0x00, 0x70, 0x0b, 0xa5, b'l', b'a', b't', b'e', b'r',
];
/// `{14: {0: 10, 11: 1}}`: a known code with a member from the future.
const UNKNOWN_MEMBER: &[u8] = &[0x81, 0x0e, 0x82, 0x00, 0x0a, 0x0b, 0x01];
/// `{2: {0: 6, 9: 1}}`: an `Execute` of language 6 with a member from the
/// future.
const NEWER_REQUEST: &[u8] = &[0x81, 0x02, 0x82, 0x00, 0x06, 0x09, 0x01];

#[test]
fn an_unregistered_code_keeps_its_number() {
    assert!(decode_db_response(UNKNOWN_CODE).is_err());
    assert_eq!(
        decode_future_fault(UNKNOWN_CODE),
        Some(FutureFault::Unknown(112))
    );
}

#[test]
fn an_unknown_member_of_a_known_code_is_dropped() {
    assert!(decode_db_response(UNKNOWN_MEMBER).is_err());
    let Some(FutureFault::Known(fault)) = decode_future_fault(UNKNOWN_MEMBER) else {
        panic!("a known code must stay typed");
    };
    assert_eq!(fault.code, WireFaultCode::Internal);
}

#[test]
fn a_reply_that_is_no_error_is_not_salvaged() {
    assert_eq!(decode_future_fault(&[0x00]), None);
    assert_eq!(decode_future_fault(&[0x81, 0x03, 0x80]), None);
}

#[test]
fn the_version_of_a_request_is_read_before_its_shape() {
    assert!(decode_db_request(NEWER_REQUEST).is_err());
    assert_eq!(peek_query_version(NEWER_REQUEST), Some(6));
}
