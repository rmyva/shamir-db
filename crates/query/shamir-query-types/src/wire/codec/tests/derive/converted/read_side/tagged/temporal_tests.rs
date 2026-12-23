use crate::read::Temporal;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

#[test]
fn temporal_latest_has_exact_numeric_bytes_and_refuses_the_named_frame() {
    let value = Temporal::Latest;
    let numeric = [0x00];
    assert_eq!(wire_encode(&value).unwrap(), numeric);
    assert_eq!(wire_decode::<Temporal>(&numeric).unwrap(), value);

    // {"kind": "latest"}
    let named = [
        0x81, 0xa4, b'k', b'i', b'n', b'd', 0xa6, b'l', b'a', b't', b'e', b's', b't',
    ];
    assert!(matches!(
        wire_decode::<Temporal>(&named),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<Temporal>(&named).is_err());
    assert_eq!(Temporal::default(), Temporal::Latest);
}

#[test]
fn temporal_follows_the_shared_typed_error_contract() {
    typed_error_contract::assert_cases::<Temporal>("Temporal");
}

#[test]
fn temporal_rejects_unknown_and_positional_payloads() {
    // History declares field ids 0 to 3 and all of them default, so id 4 is the only defect.
    let unknown_field = [0x81, 0x02, 0x81, 0x04, 0xc0];
    assert!(matches!(
        wire_decode::<Temporal>(&unknown_field),
        Err(StrictIdsError::Decode(_))
    ));

    // An array payload is rejected where the indexed field map is required.
    let positional = [0x81, 0x01, 0x91, 0xc0];
    assert!(matches!(
        wire_decode::<Temporal>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}

// AsOf is excluded because it contains unconverted At; History is excluded because it contains
// Option<At> and unconverted OrderDirection. Neither variant has a successful numeric byte
// or round-trip oracle in this test.
