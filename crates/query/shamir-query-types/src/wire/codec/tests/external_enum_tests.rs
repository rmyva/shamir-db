use crate::wire::codec::tests::derive::typed_error_contract;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
enum Source {
    Empty,
    Data(Data),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Data {
    value: u8,
}

crate::external_enum!(Source => Wire { Empty = 0, Data = 1 (Data) });

#[test]
fn generated_enum_is_numeric_in_any_serializer_and_refuses_named_bodies() {
    assert_eq!(rmp_serde::to_vec_named(&Wire::Empty).unwrap(), [0x00]);

    let named_payload = [
        0x81, 0xa4, b'k', b'i', b'n', b'd', 0xa5, b'E', b'm', b'p', b't', b'y',
    ];
    assert!(rmp_serde::from_slice::<Wire>(&named_payload).is_err());
    let error = crate::wire::codec::wire_decode::<Wire>(&named_payload).unwrap_err();
    assert!(
        matches!(error, crate::wire::codec::StrictIdsError::InvalidIdentifier),
        "{error:?}"
    );
}

#[test]
fn generated_enum_matches_the_shared_typed_error_contract() {
    for &(bytes, expected) in typed_error_contract::CASES {
        let error = crate::wire::codec::wire_decode::<Wire>(bytes).unwrap_err();
        assert!(typed_error_contract::matches(&error, expected), "{error:?}");
    }
    let wrong_payload = crate::wire::codec::wire_decode::<Wire>(&[0x81, 0x01, 0xc0]).unwrap_err();
    assert!(matches!(
        wrong_payload,
        crate::wire::codec::StrictIdsError::Decode(_)
    ));
    let truncated = crate::wire::codec::wire_decode::<Wire>(&[0x81]).unwrap_err();
    assert!(matches!(
        truncated,
        crate::wire::codec::StrictIdsError::Decode(_)
    ));
}

#[test]
fn generated_enum_streams_through_entry_points_without_nested_adapter_wrappers() {
    for source in [Source::Empty, Source::Data(Data { value: 5 })] {
        let wire = Wire::from(source.clone());
        let bytes = crate::wire::codec::wire_encode(&wire).unwrap();
        assert_eq!(
            crate::wire::codec::wire_decode::<Wire>(&bytes).unwrap(),
            wire
        );
        assert_eq!(Source::from(wire), source);
    }
    assert_eq!(
        crate::wire::codec::wire_encode(&Wire::Empty).unwrap(),
        [0x00]
    );
    assert_eq!(
        crate::wire::codec::wire_encode(&Wire::Data(Data { value: 5 })).unwrap(),
        [0x81, 0x01, 0x81, 0x00, 0x05]
    );
}
