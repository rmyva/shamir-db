//! Mode-aware Filter wire representation tests.

use crate::filter::{Filter, FilterValue};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

#[test]
fn selected_filter_variants_use_numeric_ids_and_recurse() {
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: vec!["x".into()],
                value: FilterValue::Int(7),
            },
            Filter::Not {
                filter: Box::new(Filter::Like {
                    field: vec!["name".into()],
                    pattern: "%a%".into(),
                }),
            },
            Filter::IsNull {
                field: vec!["deleted".into()],
            },
        ],
    };
    let encoded = wire_encode(&filter).unwrap();
    assert_eq!(&encoded[..2], &[0x81, 19]);
    for variant in [0, 6, 9, 21] {
        assert!(encoded.windows(2).any(|bytes| bytes == [0x81, variant]));
    }
    assert_eq!(wire_decode::<Filter>(&encoded).unwrap(), filter);
}

#[test]
fn field_path_deserialize_with_and_strict_ids_round_trip() {
    let filter = Filter::Eq {
        field: vec!["x".into()],
        value: FilterValue::Int(7),
    };
    let encoded = wire_encode(&filter).unwrap();
    assert_eq!(wire_decode::<Filter>(&encoded).unwrap(), filter);

    let signed_id = [0x81, 0xd0, 0x00, 0x81, 0x00, 0x91, 0xa1, b'x', 0x07];
    assert!(matches!(
        wire_decode::<Filter>(&signed_id),
        Err(StrictIdsError::InvalidIdentifier)
    ));
}

#[test]
fn named_filter_serialization_remains_unchanged() {
    let filter = Filter::Eq {
        field: vec!["x".into()],
        value: FilterValue::Int(7),
    };
    let json = serde_json::to_value(&filter).unwrap();
    assert_eq!(json["op"], "eq");
    assert_eq!(json["field"][0], "x");
    assert_eq!(serde_json::from_value::<Filter>(json).unwrap(), filter);
}
