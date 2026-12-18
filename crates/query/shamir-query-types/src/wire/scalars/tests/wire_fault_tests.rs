use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::scalars::wire_fault::{field_fault, WireFault, WireFaultCode};

#[test]
fn member_ten_leaf_faults_are_exact_bounded_and_non_recursive() {
    let mut fault = WireFault::code(WireFaultCode::Internal);
    fault.faults = Some(vec![WireFault::code(WireFaultCode::Validation)]);
    let expected = [0x82, 0x00, 0x0a, 0x0a, 0x91, 0x81, 0x00, 0x06];
    assert_eq!(wire_encode(&fault).unwrap(), expected);
    assert_eq!(wire_decode::<WireFault>(&expected).unwrap(), fault);
    let too_many = {
        let mut x = WireFault::code(WireFaultCode::Internal);
        x.faults = Some(vec![WireFault::code(WireFaultCode::Validation); 33]);
        x
    };
    assert!(wire_encode(&too_many).is_err());
    let mut many_bytes = vec![0x82, 0x00, 0x0a, 0x0a, 0xdc, 0x00, 0x21];
    for _ in 0..33 {
        many_bytes.extend_from_slice(&[0x81, 0x00, 0x06]);
    }
    assert!(wire_decode::<WireFault>(&many_bytes).is_err());
    let nested = [
        0x82, 0x00, 0x0a, 0x0a, 0x91, 0x82, 0x00, 0x06, 0x0a, 0x91, 0x81, 0x00, 0x0a,
    ];
    assert!(wire_decode::<WireFault>(&nested).is_err());
}

#[test]
fn member_ten_and_fault_maps_refuse_invalid_forms() {
    for bytes in [
        &b"\x81\x00\xa1x"[..],
        &[0x81, 0x00, 0xd0, 0x00][..],
        &[0x81, 0xd0, 0x00, 0x0a][..],
        &[0x81, 0xd0, 0x01, 0x0a][..],
        &[0x82, 0x00, 0x0a, 0x0a, 0x91, 0x81, 0xd0, 0x00, 0x0a][..],
        &[0x81, 0xa1, b'x', 0x0a][..],
        &[0x82, 0x00, 0x0a, 0x00, 0x01, 0xc0][..],
        &[0x82, 0x00, 0x0a, 0x00, 0x0e, 0xc0][..],
        &[0x82, 0x00, 0x0a, 0x00, 0x00, 0x06][..],
        &[0x81, 0x00, 0x0a, 0x00][..],
        &[0x81, 0x00, 0x0e][..],
        &[0x82, 0x00, 0x0a, 0x0a, 0x90][..],
    ] {
        assert!(wire_decode::<WireFault>(bytes).is_err(), "{bytes:02x?}");
    }
}

#[test]
fn field_fault_refuses_empty_or_zero_paths() {
    assert!(field_fault(WireFaultCode::Validation, 7, vec![]).is_err());
    assert!(field_fault(WireFaultCode::Validation, 7, vec![1, 0, 2]).is_err());
    assert_eq!(
        field_fault(WireFaultCode::Validation, 7, vec![1, 2])
            .unwrap()
            .path
            .unwrap()
            .segments()
            .len(),
        2
    );
}
