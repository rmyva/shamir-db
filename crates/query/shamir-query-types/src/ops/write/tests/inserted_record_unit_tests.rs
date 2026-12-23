//! Unit tests for `InsertedRecord` (moved out of `ops/write/inserted_record.rs`).

use shamir_types::mpack;
use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{QueryValue, Value};

use crate::wire::codec::wire_encode;
use crate::write::InsertedRecord;

fn make_direct() -> InsertedRecord {
    let mut map: TMap<String, Value<String>> = TMap::default();
    map.insert("name".to_string(), Value::Str("widget".to_string()));
    map.insert("qty".to_string(), Value::Int(42));
    let id = RecordId::system("test-id-00");
    InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(map),
    }
}

/// Typed serde is refused: neither a plain serializer nor the numeric wire
/// accepts `InsertedRecord`; field data is inspected directly.
#[test]
fn inserted_record_wire_forms_are_refused() {
    let direct = make_direct();
    assert!(rmp_serde::to_vec_named(&direct).is_err());
    assert!(wire_encode(&direct).is_err());
    assert!(rmp_serde::from_slice::<InsertedRecord>(&[0x80]).is_err());
    let name = direct.fields.get("name").and_then(QueryValue::as_str);
    let qty = direct.fields.get("qty").and_then(QueryValue::as_i64);
    assert_eq!(name, Some("widget"));
    assert_eq!(qty, Some(42));
}

#[test]
fn inserted_record_get_value_owned_id() {
    let direct = make_direct();
    let id_val = direct.get_value_owned("_id");
    assert!(id_val.is_some(), "_id must be synthesised from id field");
    assert!(matches!(id_val, Some(QueryValue::Str(_))));
}

#[test]
fn inserted_record_get_value_owned_field() {
    let direct = make_direct();
    let qty = direct.get_value_owned("qty");
    assert_eq!(qty, Some(QueryValue::Int(42)));
}

/// Serialization is refused for every record shape; shape checks stay.
#[test]
fn inserted_record_serialization_is_refused() {
    let direct = make_direct();
    assert!(rmp_serde::to_vec_named(&direct).is_err());
    assert!(wire_encode(&direct).is_err());
    assert!(rmp_serde::from_slice::<InsertedRecord>(&[0x80]).is_err());
    assert!(direct.id.is_some());
    assert_eq!(
        direct.fields.get("name").and_then(QueryValue::as_str),
        Some("widget")
    );
}

#[test]
fn idless_non_map_values_refuse_serialization() {
    for fields in [
        QueryValue::Null,
        QueryValue::Int(42),
        QueryValue::Bin(vec![1, 2, 3]),
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Bool(true)]),
    ] {
        let original = InsertedRecord { id: None, fields };
        assert!(rmp_serde::to_vec_named(&original).is_err());
        assert!(wire_encode(&original).is_err());
        assert!(rmp_serde::from_slice::<InsertedRecord>(&[0x80]).is_err());
    }
}

#[test]
fn inserted_record_no_id_refuses_serialization() {
    let rec = InsertedRecord {
        id: None,
        fields: mpack!({ "name": "widget", "qty": 42_i64 }),
    };
    assert!(rmp_serde::to_vec_named(&rec).is_err());
    assert!(wire_encode(&rec).is_err());
    assert!(rmp_serde::from_slice::<InsertedRecord>(&[0x80]).is_err());
}
