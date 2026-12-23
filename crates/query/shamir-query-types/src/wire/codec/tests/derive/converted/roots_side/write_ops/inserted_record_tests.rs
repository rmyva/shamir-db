use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::InsertedRecord;
use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

#[test]
fn inserted_record_numeric_wire_is_explicitly_refused() {
    let value = InsertedRecord {
        id: None,
        fields: QueryValue::Map({
            let mut fields = TMap::default();
            fields.insert("a".to_string(), QueryValue::Int(1));
            fields
        }),
    };
    // Production `inserted_record.rs` refuses serialization and deserialization
    // on every channel; `InsertedRecord` has no wire representation.
    assert!(wire_encode(&value).is_err());
    assert!(wire_decode::<InsertedRecord>(&[0x81, 0xa1, b'a', 0x01]).is_err());
    assert!(rmp_serde::to_vec_named(&value).is_err());
}

#[test]
fn inserted_record_with_id_is_refused() {
    let value = InsertedRecord {
        id: Some(RecordId::try_from_bytes(&[0; 16]).unwrap()),
        fields: QueryValue::Map({
            let mut fields = TMap::default();
            fields.insert("a".to_string(), QueryValue::Int(1));
            fields
        }),
    };
    assert!(wire_encode(&value).is_err());
    assert!(rmp_serde::to_vec_named(&value).is_err());
}
