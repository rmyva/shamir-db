//! Shape and refusal tests for `InsertedRecord`.
//!
//! These cover the UPDATE-RETURNING and SET-upsert result shapes.
//! Serialization is refused on the typed wire: both serialize and
//! deserialize on a plain serializer return an error.

use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{QueryValue, Value};

use crate::wire::codec::wire_encode;
use crate::write::InsertedRecord;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn make_base_map() -> TMap<String, Value<String>> {
    let mut m: TMap<String, Value<String>> = TMap::default();
    m.insert("name".to_string(), Value::Str("widget".to_string()));
    m.insert("qty".to_string(), Value::Int(42));
    m
}

fn assert_refused(rec: &InsertedRecord) {
    assert!(rmp_serde::to_vec_named(rec).is_err());
    assert!(wire_encode(rec).is_err());
    assert!(rmp_serde::from_slice::<InsertedRecord>(&[0x80]).is_err());
}

// ---------------------------------------------------------------------------
// 1. UPDATE-RETURNING — no _id, just data fields + overlay
// ---------------------------------------------------------------------------

/// Base fields only, no overlay, no _id.
#[test]
fn update_returning_base_only() {
    let rec = InsertedRecord {
        id: None,
        fields: QueryValue::Map(make_base_map()),
    };
    assert_eq!(
        rec.get_value_owned("name"),
        Some(QueryValue::Str("widget".into()))
    );
    assert_eq!(rec.get_value_owned("qty"), Some(QueryValue::Int(42)));
    assert_refused(&rec);
}

/// Base fields + overlay with a NEW field not in the base record.
#[test]
fn update_returning_with_new_overlay_field() {
    let mut m = make_base_map();
    // Overlay: change qty, add brand-new "color" field.
    m.insert("qty".to_string(), Value::Int(99));
    m.insert("color".to_string(), Value::Str("red".to_string()));

    let rec = InsertedRecord {
        id: None,
        fields: QueryValue::Map(m),
    };
    assert_eq!(rec.get_value_owned("qty"), Some(QueryValue::Int(99)));
    assert_eq!(
        rec.get_value_owned("color"),
        Some(QueryValue::Str("red".into()))
    );
    assert_refused(&rec);
}

// ---------------------------------------------------------------------------
// 2. SET-UPDATE — no _id, data fields + _created: false
// ---------------------------------------------------------------------------

/// SET update path: fields + _created=false, no _id.
#[test]
fn set_update_with_created_false() {
    let mut m = make_base_map();
    m.insert("_created".to_string(), Value::Bool(false));

    let rec = InsertedRecord {
        id: None,
        fields: QueryValue::Map(m),
    };
    assert_eq!(
        rec.get_value_owned("_created"),
        Some(QueryValue::Bool(false))
    );
    assert_eq!(
        rec.get_value_owned("name"),
        Some(QueryValue::Str("widget".into()))
    );
    assert_refused(&rec);
}

// ---------------------------------------------------------------------------
// 3. SET-INSERT (map) — _id injected by Direct, data fields + _created: true
// ---------------------------------------------------------------------------

/// SET insert path (map value): _id injected, _created=true.
#[test]
fn set_insert_map_with_id_and_created() {
    let id = RecordId::system("set-ins-01");
    let mut m = make_base_map();
    m.insert("_created".to_string(), Value::Bool(true));

    let rec = InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(m),
    };
    assert!(rec.id.is_some());
    assert_eq!(
        rec.get_value_owned("_created"),
        Some(QueryValue::Bool(true))
    );
    assert!(rec.get_value_owned("_id").is_some());
    assert_refused(&rec);
}

// ---------------------------------------------------------------------------
// 4. SET-INSERT (non-map _value) — _id injected, _value + _created
// ---------------------------------------------------------------------------

/// SET insert path (non-map value): wraps as {_value: 42, _created: true},
/// Direct injects _id.
#[test]
fn set_insert_non_map_value_with_id_and_created() {
    let id = RecordId::system("set-ins-02");
    let mut m: TMap<String, Value<String>> = TMap::default();
    m.insert("_value".to_string(), Value::Int(42));
    m.insert("_created".to_string(), Value::Bool(true));

    let rec = InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(m),
    };
    assert_eq!(rec.get_value_owned("_value"), Some(QueryValue::Int(42)));
    assert_eq!(
        rec.get_value_owned("_created"),
        Some(QueryValue::Bool(true))
    );
    assert_refused(&rec);
}

// ---------------------------------------------------------------------------
// 5. Synthetic-key interleave stress: _created sits between user keys
// ---------------------------------------------------------------------------

/// Keys that interleave with underscore-prefixed synthetic keys.
#[test]
fn synthetic_key_interleave_order() {
    let mut m: TMap<String, Value<String>> = TMap::default();
    m.insert("name".to_string(), Value::Str("x".to_string()));
    m.insert("a_field".to_string(), Value::Int(1));
    m.insert("_created".to_string(), Value::Bool(false));

    let rec = InsertedRecord {
        id: None,
        fields: QueryValue::Map(m),
    };
    assert_eq!(rec.get_value_owned("a_field"), Some(QueryValue::Int(1)));
    assert_eq!(
        rec.get_value_owned("_created"),
        Some(QueryValue::Bool(false))
    );
    assert_refused(&rec);
}

/// Same interleave but with _id injected (SET-INSERT scenario).
#[test]
fn synthetic_key_interleave_with_id() {
    let id = RecordId::system("interleave-01");
    let mut m: TMap<String, Value<String>> = TMap::default();
    m.insert("name".to_string(), Value::Str("x".to_string()));
    m.insert("a_field".to_string(), Value::Int(1));
    m.insert("_created".to_string(), Value::Bool(true));

    let rec = InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(m),
    };
    assert!(rec.id.is_some());
    assert_eq!(rec.get_value_owned("a_field"), Some(QueryValue::Int(1)));
    assert!(rec.get_value_owned("_id").is_some());
    assert_refused(&rec);
}

// ---------------------------------------------------------------------------
// 6. id: None, non-map fields — edge case (refused on the wire)
// ---------------------------------------------------------------------------

/// No id, non-map value — construction is legal but serialization is refused.
#[test]
fn no_id_non_map_value_shape_and_refusal() {
    let rec = InsertedRecord {
        id: None,
        fields: QueryValue::Int(42),
    };
    assert_eq!(rec.fields, QueryValue::Int(42));
    assert!(rec.id.is_none());
    assert_refused(&rec);
}

/// RV-QUERY-TYPES-2D9F22F0: `get_value_owned("_id")` works both when the id
/// lives in `fields` (id-less record) and when it is synthesised from
/// `id: Some` — no serde round-trip involved.
#[test]
fn rv_query_types_2d9f22f0_decoded_id_reachable_via_get_value_owned() {
    let id_str = RecordId::system("rt-2d9f22f0").to_string();

    let mut m = make_base_map();
    m.insert("_id".to_string(), Value::Str(id_str.clone()));
    let idless = InsertedRecord {
        id: None,
        fields: QueryValue::Map(m),
    };
    assert_eq!(
        idless.get_value_owned("_id"),
        Some(QueryValue::Str(id_str.clone()))
    );

    let with_id = InsertedRecord {
        id: Some(RecordId::system("rt-2d9f22f0")),
        fields: QueryValue::Map(make_base_map()),
    };
    assert_eq!(
        with_id.get_value_owned("_id"),
        Some(QueryValue::Str(id_str))
    );
}
