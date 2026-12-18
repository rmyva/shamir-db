use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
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
    // Production inserted_record.rs:32-35 and 91-95 rejects both numeric
    // serialization and deserialization; §14's row tag 22 is not implemented.
    assert!(wire_encode(&value).is_err());
    assert!(wire_decode::<InsertedRecord>(&[0x81, 0xa1, b'a', 0x01]).is_err());
    assert!(rmp_serde::to_vec_named(&value).is_ok());
    assert!(!is_wire_mode());
}

#[test]
fn inserted_record_id_payload_remains_named_only() {
    let value = InsertedRecord {
        id: Some(RecordId::try_from_bytes(&[0; 16]).unwrap()),
        fields: QueryValue::Map({
            let mut fields = TMap::default();
            fields.insert("a".to_string(), QueryValue::Int(1));
            fields
        }),
    };
    assert!(wire_encode(&value).is_err());
    assert!(rmp_serde::to_vec_named(&value).is_ok());
    assert!(!is_wire_mode());
}
