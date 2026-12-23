//! Numeric-wire round-trip and accessor tests for `Pagination::After`.

use crate::read::Pagination;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::DVal;
use shamir_types::types::record_id::RecordId;

#[test]
fn after_with_limit_round_trip() {
    let key = vec![DVal::String("alice".to_owned()), DVal::Int(42)];
    let pagination = Pagination::after(key.clone(), Some(10));
    let bytes = wire_encode(&pagination).unwrap();
    assert_eq!(wire_decode::<Pagination>(&bytes).unwrap(), pagination);
    assert_eq!(pagination.keyset().unwrap(), (key.as_slice(), Some(10)));
}

#[test]
fn after_id_remains_separate_and_round_trips() {
    let id = RecordId::try_from_bytes(&[0u8; 16]).unwrap();
    let pagination = Pagination::after_with_id(vec![DVal::Int(20)], Some(3), Some(id));
    assert_eq!(pagination.after_id(), Some(&id));
    assert_eq!(
        wire_decode::<Pagination>(&wire_encode(&pagination).unwrap()).unwrap(),
        pagination
    );
}

#[test]
fn after_literal_dval_tuple_round_trips_numeric_wire() {
    let mut document = shamir_collections::TMap::default();
    document.insert(
        crate::read::FieldId::new(17).unwrap(),
        DVal::Array(vec![DVal::Bool(true), DVal::Binary(vec![1, 2])]),
    );
    let pagination = Pagination::after(vec![DVal::Int(7), DVal::Map(document), DVal::Null], None);
    let bytes = wire_encode(&pagination).unwrap();
    assert_eq!(
        bytes,
        [
            0x81, 0x02, 0x81, 0x00, 0x93, 0x07, 0x81, 0xc4, 0x01, 0x11, 0x92, 0xc3, 0xc4, 0x02,
            0x01, 0x02, 0xc0
        ]
    );
    assert_eq!(wire_decode::<Pagination>(&bytes).unwrap(), pagination);
}

#[test]
fn after_is_not_none() {
    assert!(!Pagination::after(vec![DVal::Int(1)], None).is_none());
}

#[test]
fn keyset_accessor_returns_dval_tuple() {
    let key = vec![DVal::Int(1), DVal::String("second".to_owned())];
    let pagination = Pagination::after(key.clone(), Some(3));
    assert_eq!(pagination.keyset().unwrap(), (key.as_slice(), Some(3)));
    assert!(Pagination::None.keyset().is_none());
    assert!(Pagination::LimitOffset {
        limit: Some(10),
        offset: 0
    }
    .keyset()
    .is_none());
    assert!(Pagination::page(1, 10).keyset().is_none());
}

#[test]
fn after_without_limit_round_trip() {
    let key = vec![DVal::Int(7)];
    let pagination = Pagination::after(key, None);
    let bytes = wire_encode(&pagination).unwrap();
    assert_eq!(wire_decode::<Pagination>(&bytes).unwrap(), pagination);
}

#[test]
fn after_with_id_none_equals_plain_after() {
    let a = Pagination::after_with_id(vec![DVal::Int(7)], Some(1), None);
    let b = Pagination::after(vec![DVal::Int(7)], Some(1));
    assert_eq!(a, b);
    assert_eq!(wire_encode(&a).unwrap(), wire_encode(&b).unwrap());
}

#[test]
fn after_without_tiebreaker_wire_shape_unchanged() {
    let id = RecordId::try_from_bytes(&[0u8; 16]).unwrap();
    let with_none = Pagination::after_with_id(vec![DVal::Int(30)], Some(2), None);
    let plain = Pagination::after(vec![DVal::Int(30)], Some(2));
    assert_eq!(with_none.after_id(), None);
    assert_eq!(
        wire_encode(&with_none).unwrap(),
        wire_encode(&plain).unwrap()
    );
    let with_some = Pagination::after_with_id(vec![DVal::Int(30)], Some(2), Some(id));
    assert_ne!(
        wire_encode(&with_some).unwrap(),
        wire_encode(&plain).unwrap()
    );
}

#[test]
fn pagination_key_numeric_wire_stays_pinned_and_named_frame_is_refused() {
    let pagination = Pagination::after(vec![DVal::Int(1)], None);
    let wire = wire_encode(&pagination).unwrap();
    assert_eq!(wire, [0x81, 0x02, 0x81, 0x00, 0x91, 0x01]);
    assert_eq!(wire_decode::<Pagination>(&wire).unwrap(), pagination);
    assert!(rmp_serde::from_slice::<Pagination>(&[
        0x81, 0xa4, b'm', b'o', b'd', b'e', 0xa5, b'A', b'f', b't', b'e', b'r', 0x81, 0xa3, b'k',
        b'e', b'y', 0x91, 0x01
    ])
    .is_err());
}

#[test]
fn after_equality_compares_wire_representation() {
    assert_eq!(
        Pagination::after(vec![DVal::Int(1), DVal::Float(0.0)], None),
        Pagination::after(vec![DVal::Int(1), DVal::Float(0.0)], None)
    );
    assert_ne!(
        Pagination::after(vec![DVal::Int(1), DVal::Float(0.0)], None),
        Pagination::after(vec![DVal::Int(1), DVal::Float(-0.0)], None)
    );
}

#[test]
fn after_equality_matches_messagepack_cross_product() {
    let nan_a = DVal::Float(f64::from_bits(0x7ff8_0000_0000_0001));
    let nan_b = DVal::Float(f64::from_bits(0x7ff8_0000_0000_0002));
    let mut map_a = shamir_collections::TMap::default();
    let mut map_b = shamir_collections::TMap::default();
    map_a.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
    map_a.insert(crate::read::FieldId::new(2).unwrap(), DVal::Int(2));
    map_b.insert(crate::read::FieldId::new(2).unwrap(), DVal::Int(2));
    map_b.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
    let values = vec![
        DVal::Null,
        DVal::Bool(false),
        DVal::Int(1),
        DVal::Uint(u64::MAX),
        DVal::Float(0.0),
        DVal::Float(-0.0),
        nan_a.clone(),
        nan_b.clone(),
        DVal::Binary(vec![1]),
        DVal::String("1".to_owned()),
        DVal::String("1.0".to_owned()),
        DVal::Array(vec![DVal::Int(1)]),
        DVal::Array(vec![DVal::String("1".to_owned())]),
        DVal::Map(map_a),
        DVal::Map(map_b),
    ];
    let wire_bytes =
        |value: &DVal| wire_encode(&Pagination::after(vec![value.clone()], None)).unwrap();
    for a in &values {
        for b in &values {
            let expected = wire_bytes(a) == wire_bytes(b);
            assert_eq!(
                Pagination::after(vec![a.clone()], None)
                    == Pagination::after(vec![b.clone()], None),
                expected,
                "{a:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn after_rejects_write_and_reflective_extensions_recursively() {
    let executable = DVal::Executable(crate::filter::FilterValue::Array(Vec::new()));
    assert!(wire_encode(&Pagination::after(vec![executable.clone()], None)).is_err());
    assert!(wire_encode(&Pagination::after(
        vec![DVal::Array(vec![executable])],
        None
    ))
    .is_err());

    let reflective = DVal::ReflectiveKey {
        scope: 0,
        field: crate::read::FieldId::new(1).unwrap(),
    };
    assert!(wire_encode(&Pagination::after(vec![reflective.clone()], None)).is_err());
    assert!(wire_encode(&Pagination::after(
        vec![DVal::Map({
            let mut map = shamir_collections::TMap::default();
            map.insert(
                crate::read::FieldId::new(1).unwrap(),
                DVal::Array(vec![reflective]),
            );
            map
        })],
        None
    ))
    .is_err());
}
