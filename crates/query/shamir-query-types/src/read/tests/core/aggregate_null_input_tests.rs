//! Aggregate input presence on the MessagePack wire.

use crate::filter::FilterValue;
use crate::read::{AggFunc, AggregateField, FieldId, FieldTarget, IdPath, SelectItem};
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn literal_null_uses_filter_value_unit_tag() {
    assert_eq!(wire_encode(&FilterValue::Null).unwrap(), [0x00]);
    assert_eq!(
        wire_decode::<FilterValue>(&[0x00]).unwrap(),
        FilterValue::Null
    );
}

#[test]
fn aggregate_input_states_roundtrip_numeric_wire() {
    let field_ref = FilterValue::field_ref(FieldTarget::Source(
        IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
    ));
    let cases = [
        (
            None,
            [
                0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x03, 0x00, 0x04, 0xc2,
            ]
            .as_slice(),
            [
                0x81, 0x04, 0x85, 0x00, 0xa6, b'm', b'e', b'd', b'i', b'a', b'n', 0x01, 0x01, 0x03,
                0x90, 0x04, 0x01, 0x05, 0xc2,
            ]
            .as_slice(),
        ),
        (
            Some(FilterValue::Null),
            [
                0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x01, 0x02, 0x00, 0x03, 0x00, 0x04, 0xc2,
            ]
            .as_slice(),
            [
                0x81, 0x04, 0x86, 0x00, 0xa6, b'm', b'e', b'd', b'i', b'a', b'n', 0x01, 0x01, 0x02,
                0x00, 0x03, 0x90, 0x04, 0x01, 0x05, 0xc2,
            ]
            .as_slice(),
        ),
        (
            Some(field_ref),
            [
                0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x01, 0x02, 0x81, 0x07, 0x81, 0x00, 0x91, 0x01,
                0x03, 0x00, 0x04, 0xc2,
            ]
            .as_slice(),
            [
                0x81, 0x04, 0x86, 0x00, 0xa6, b'm', b'e', b'd', b'i', b'a', b'n', 0x01, 0x01, 0x02,
                0x81, 0x07, 0x81, 0x00, 0x91, 0x01, 0x03, 0x90, 0x04, 0x01, 0x05, 0xc2,
            ]
            .as_slice(),
        ),
    ];

    for (input, aggregate_bytes, aggregate_fn_bytes) in cases {
        let items = [
            (
                SelectItem::Aggregate {
                    func: AggFunc::Count,
                    field: AggregateField::All,
                    input: input.clone(),
                    alias: crate::read::OutputSlot(0),
                    distinct: false,
                },
                aggregate_bytes,
            ),
            (
                SelectItem::AggregateFn {
                    name: "median".into(),
                    field: AggregateField::All,
                    input,
                    args: Vec::new(),
                    alias: crate::read::OutputSlot(1),
                    distinct: false,
                },
                aggregate_fn_bytes,
            ),
        ];

        for (item, expected_bytes) in items {
            let bytes = wire_encode(&item).unwrap();
            assert_eq!(bytes, expected_bytes);
            let decoded = wire_decode::<SelectItem>(expected_bytes).unwrap();
            assert_eq!(decoded, item);
        }
    }
}
