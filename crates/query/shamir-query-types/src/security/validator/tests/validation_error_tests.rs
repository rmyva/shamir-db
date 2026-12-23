use crate::validator::ValidationError;
use crate::wire::{WireFault, WireFaultCode};

#[test]
fn wire_fault_roundtrip_and_named_shape_is_numeric_only() {
    let err = ValidationError(WireFault::code(WireFaultCode::Validation));
    let bytes = rmp_serde::to_vec_named(&err).unwrap();
    assert_eq!(bytes, [0x81, 0x00, 0x06]);
    assert_eq!(
        rmp_serde::from_slice::<ValidationError>(&bytes).unwrap(),
        err
    );
    assert!(rmp_serde::from_slice::<ValidationError>(&[
        0x81, 0xa4, b'c', b'o', b'd', b'e', 0xa1, b'x'
    ])
    .is_err());
}

#[test]
fn wire_fault_refuses_member_one_and_unscoped_path() {
    assert!(rmp_serde::from_slice::<WireFault>(&[0x82, 0x00, 0x06, 0x01, 0xc0]).is_err());
    assert!(rmp_serde::from_slice::<WireFault>(&[0x82, 0x00, 0x06, 0x03, 0x91, 0x01]).is_err());
}
