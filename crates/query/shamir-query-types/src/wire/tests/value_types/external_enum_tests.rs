//! Round-trip tests for wire-only external enum mirrors.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Source {
    Idle,
    Ready,
    Text(Payload),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    text: String,
}

crate::external_enum!(Source => Wire { Idle = 10, Ready = 30, Text = 70 (Payload) });

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum OtherSource {
    Cold,
    Warm,
    Hot,
    Count(Counter),
    Label(Labelled),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Counter {
    n: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Labelled {
    label: String,
}

crate::external_enum!(OtherSource => OtherWire {
    Cold = 5, Warm = 15, Hot = 25, Count = 35 (Counter), Label = 45 (Labelled)
});

#[test]
fn source_named_values_round_trip_through_wire() {
    let marker_payload = Source::Text(Payload {
        text: "EXTERNAL_ENUM_INVALID_IDENTIFIER".to_owned(),
    });
    let marker_bytes = crate::wire::codec::wire_encode(&Wire::from(marker_payload.clone()))
        .expect("marker payload encoding");
    assert_eq!(
        crate::wire::codec::wire_decode::<Wire>(&marker_bytes).expect("marker payload decode"),
        Wire::from(marker_payload)
    );

    let examples = [
        Source::Idle,
        Source::Ready,
        Source::Text(Payload {
            text: "hello".to_owned(),
        }),
    ];
    for source in examples {
        let named = rmp_serde::to_vec_named(&source).expect("named source encoding");
        let decoded_source: Source = rmp_serde::from_slice(&named).expect("named source decode");
        let wire = Wire::from(decoded_source.clone());
        let bytes = crate::wire::codec::wire_encode(&wire).expect("wire encoding");
        if matches!(&wire, Wire::Idle) {
            assert_eq!(bytes, [0x0a]);
        }
        if matches!(&wire, Wire::Text(_)) {
            assert_eq!(
                bytes,
                [0x81, 0x46, 0x81, 0x00, 0xa5, b'h', b'e', b'l', b'l', b'o']
            );
        }
        let decoded = crate::wire::codec::wire_decode::<Wire>(&bytes).expect("strict wire decode");
        assert_eq!(Source::from(decoded), decoded_source);
    }
}

#[test]
fn distinct_source_shape_round_trips_through_wire() {
    for source in [
        OtherSource::Cold,
        OtherSource::Warm,
        OtherSource::Hot,
        OtherSource::Count(Counter { n: 42 }),
        OtherSource::Label(Labelled {
            label: "tag".to_owned(),
        }),
    ] {
        let named = rmp_serde::to_vec_named(&source).expect("named source encoding");
        let decoded_source: OtherSource =
            rmp_serde::from_slice(&named).expect("named source decode");
        let wire = OtherWire::from(decoded_source.clone());
        let bytes = crate::wire::codec::wire_encode(&wire).expect("wire encoding");
        if matches!(&wire, OtherWire::Hot) {
            assert_eq!(bytes, [0x19]);
        }
        let decoded =
            crate::wire::codec::wire_decode::<OtherWire>(&bytes).expect("strict wire decode");
        assert_eq!(OtherSource::from(decoded), decoded_source);
    }
}

#[test]
fn strict_decoder_rejects_invalid_shapes_and_tags() {
    use crate::wire::codec::StrictIdsError;
    let named_nested_field = [0x81, 0x46, 0x81, 0xa4, b't', b'e', b'x', b't', 0xa1, b'x'];
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&named_nested_field),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    let indexed_nested_field = [0x81, 0x46, 0x81, 0x00, 0xa1, b'x'];
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&indexed_nested_field),
        Ok(Wire::Text(Payload { text })) if text == "x"
    ));
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&[0x81, 0x46, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&[0xd0, 0x0a]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&[0x0a]),
        Ok(Wire::Idle)
    ));
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&[0x81, 0x0a, 0xc0]),
        Ok(Wire::Idle)
    ));
    for invalid_shape in [
        &[0xc0][..],
        &[0xa1, b'x'][..],
        &[0x91, 0x00][..],
        &[0xc3][..],
    ] {
        assert!(matches!(
            crate::wire::codec::wire_decode::<Wire>(invalid_shape),
            Err(StrictIdsError::InvalidShape)
        ));
    }
    let signed_map_key = [0x81, 0xd0, 0x46, 0x81, 0x00, 0xa1, b'x'];
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&signed_map_key),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    for multiple in [
        &[0x82, 0x46, 0x81, 0x00, 0xa1, b'x', 0x0a, 0xc0][..],
        &[0x82, 0x0a, 0xc0, 0x0a, 0xc0][..],
    ] {
        assert!(matches!(
            crate::wire::codec::wire_decode::<Wire>(multiple),
            Err(StrictIdsError::MultipleEntries)
        ));
    }
    for unknown in [&[0x63][..], &[0x81, 0x63, 0xc0][..]] {
        assert!(matches!(
            crate::wire::codec::wire_decode::<Wire>(unknown),
            Err(StrictIdsError::InvalidIdentifier)
        ));
    }
    let string_identifier = [0x81, 0xa1, b'x', 0xc0];
    assert!(matches!(
        crate::wire::codec::wire_decode::<Wire>(&string_identifier),
        Err(StrictIdsError::InvalidIdentifier)
    ));
}
