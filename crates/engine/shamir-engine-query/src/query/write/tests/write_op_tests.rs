//! Tests for write operations — construction & parsing (numeric contract).
//!
//! Write DTOs are built directly as numeric `DVal` documents (`FieldId`-keyed
//! maps) and round-tripped through the numeric wire codec
//! (`shamir_query_types::wire::codec::{wire_encode, wire_decode}`). The
//! retired named grammar (`doc().set("name", …)`, `values` member) must be
//! refused on the wire.

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::{ByteBuf, DVal};
use shamir_types::mpack;
use shamir_types::types::common::{new_map, new_map_wc};

use crate::query::write::{
    ConflictAction, DeleteOp, InsertConflict, InsertOp, InsertSelect, SetOp, UpdateOp,
    UpdateReturnMode, UpdateSelect,
};
use crate::query::TableRef;

// ── numeric document helpers ─────────────────────────────────────────────

/// Field id for a test document key (nonzero).
fn fid(id: u64) -> FieldId {
    FieldId::new(id).expect("nonzero test field id")
}

/// One-segment source path.
fn path(id: u64) -> IdPath {
    IdPath::new(vec![fid(id)]).expect("nonempty test path")
}

/// Build one numeric record document: {id → DVal} pairs.
fn record(fields: &[(u64, DVal)]) -> DVal {
    let mut map: shamir_types::types::common::TMap<FieldId, DVal> = new_map_wc(fields.len());
    for (id, value) in fields {
        map.insert(fid(*id), value.clone());
    }
    DVal::Map(map)
}

/// Encode one record to its id-keyed storage msgpack BIN.
fn record_bin(fields: &[(u64, DVal)]) -> ByteBuf {
    wire_encode(&record(fields))
        .expect("encode numeric record")
        .into()
}

// ============================================================================
// INSERT
// ============================================================================

#[test]
fn test_insert_single_record() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::String("Alice".into())),
            (2, DVal::String("alice@example.com".into())),
        ])],
        select: None,
        on_conflict: None,
    };

    assert_eq!(op.insert_into, TableRef::new("users"));
    assert_eq!(op.records_idmsgpack.len(), 1);
    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).expect("decode record");
    match decoded {
        DVal::Map(map) => {
            assert_eq!(map.get(&fid(1)), Some(&DVal::String("Alice".into())));
            assert_eq!(
                map.get(&fid(2)),
                Some(&DVal::String("alice@example.com".into()))
            );
        }
        other => panic!("record must decode to a numeric map, got {other:?}"),
    }
}

#[test]
fn test_insert_multiple_records() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![
            record_bin(&[(1, DVal::String("Alice".into()))]),
            record_bin(&[(1, DVal::String("Bob".into()))]),
            record_bin(&[(1, DVal::String("Charlie".into()))]),
        ],
        select: None,
        on_conflict: None,
    };

    assert_eq!(op.records_idmsgpack.len(), 3);
    let first: DVal = wire_decode(&op.records_idmsgpack[0]).unwrap();
    let second: DVal = wire_decode(&op.records_idmsgpack[1]).unwrap();
    let third: DVal = wire_decode(&op.records_idmsgpack[2]).unwrap();
    let get_name = |value: &DVal| match value {
        DVal::Map(map) => map.get(&fid(1)).cloned(),
        _ => None,
    };
    assert_eq!(get_name(&first), Some(DVal::String("Alice".into())));
    assert_eq!(get_name(&second), Some(DVal::String("Bob".into())));
    assert_eq!(get_name(&third), Some(DVal::String("Charlie".into())));
}

#[test]
fn test_insert_nested_data() {
    let mut nested = new_map();
    nested.insert(fid(10), DVal::String("NYC".into()));
    nested.insert(fid(11), DVal::Array(vec![DVal::Int(1), DVal::Int(2)]));
    let op = InsertOp {
        insert_into: TableRef::new("orders"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::Int(1)),
            (2, DVal::Int(100)),
            (12, DVal::Map(nested)),
        ])],
        select: None,
        on_conflict: None,
    };

    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).unwrap();
    let DVal::Map(map) = decoded else {
        panic!("expected map record")
    };
    let DVal::Map(inner) = map.get(&fid(12)).cloned().unwrap_or(DVal::Null) else {
        panic!("expected nested numeric map")
    };
    assert_eq!(inner.get(&fid(10)), Some(&DVal::String("NYC".into())));
    assert_eq!(
        inner.get(&fid(11)),
        Some(&DVal::Array(vec![DVal::Int(1), DVal::Int(2)]))
    );
}

#[test]
fn test_insert_returning_projection_uses_field_targets() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[(1, DVal::String("Alice".into()))])],
        // RETURNING keeps selected document keys: one-segment source paths
        // (row 5 — not dotted traversal, not output aliases).
        select: Some(InsertSelect {
            fields: Some(vec![FieldTarget::Source(path(1))]),
        }),
        on_conflict: None,
    };
    let select = op.select.expect("returning present");
    let fields = select.fields.expect("fields present");
    assert_eq!(fields.len(), 1);
    let FieldTarget::Source(returned) = &fields[0] else {
        panic!("insert returning fields are one-segment source paths")
    };
    assert_eq!(returned.segments(), &[fid(1)]);
}

#[test]
fn test_insert_on_conflict_atomic_get_or_create() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[(1, DVal::String("Alice".into()))])],
        select: None,
        on_conflict: Some(InsertConflict {
            target: vec![path(1)],
            action: ConflictAction::Select,
        }),
    };
    let conflict = op.on_conflict.expect("conflict present");
    assert_eq!(conflict.target, vec![path(1)]);
}

#[test]
fn test_insert_wire_roundtrip_preserves_id_keys() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[(7, DVal::Int(42))])],
        select: None,
        on_conflict: None,
    };
    let bytes = wire_encode(&op).expect("encode InsertOp");
    let back: InsertOp = wire_decode(&bytes).expect("decode InsertOp");
    assert_eq!(back.insert_into, op.insert_into);
    assert_eq!(back.records_idmsgpack, op.records_idmsgpack);
    assert!(back.select.is_none() && back.on_conflict.is_none());
}

// ============================================================================
// Restored coverage: update round-trips, returning modes, wire refusals,
// value types (numeric successors of the retired builder tests)
// ============================================================================

#[test]
fn test_update_roundtrip() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::Int(42),
        }),
        set: record(&[(2, DVal::String("Updated".into()))]),
        select: None,
        expected_version: None,
    };
    let bytes = wire_encode(&op).expect("encode UpdateOp");
    let decoded: UpdateOp = wire_decode(&bytes).expect("decode UpdateOp");
    assert_eq!(decoded, op);
}

#[test]
fn test_update_select_all_mode() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::Int(1),
        }),
        set: record(&[(2, DVal::String("Updated".into()))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::All,
            fields: None,
        }),
        expected_version: None,
    };
    let select = op.select.expect("returning present");
    assert_eq!(select.return_mode, UpdateReturnMode::All);
}

#[test]
fn test_update_select_unchanged_mode() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::Int(1),
        }),
        set: record(&[(2, DVal::String("active".into()))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::Unchanged,
            fields: None,
        }),
        expected_version: None,
    };
    let select = op.select.expect("returning present");
    assert_eq!(select.return_mode, UpdateReturnMode::Unchanged);
}

#[test]
fn test_update_select_with_fields() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::Int(1),
        }),
        set: record(&[
            (2, DVal::String("Updated".into())),
            (3, DVal::String("active".into())),
        ]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::Changed,
            fields: Some(vec![
                FieldTarget::Source(path(1)),
                FieldTarget::Source(path(2)),
                FieldTarget::Source(path(3)),
            ]),
        }),
        expected_version: None,
    };
    let select = op.select.expect("returning present");
    assert_eq!(select.return_mode, UpdateReturnMode::Changed);
    let fields = select.fields.expect("fields present");
    assert_eq!(
        fields,
        vec![
            FieldTarget::Source(path(1)),
            FieldTarget::Source(path(2)),
            FieldTarget::Source(path(3)),
        ]
    );
}

#[test]
fn test_update_select_roundtrip() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::Int(1),
        }),
        set: record(&[(2, DVal::String("Updated".into()))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::Changed,
            fields: Some(vec![
                FieldTarget::Source(path(1)),
                FieldTarget::Source(path(2)),
            ]),
        }),
        expected_version: None,
    };
    let bytes = wire_encode(&op).expect("encode UpdateOp");
    let decoded: UpdateOp = wire_decode(&bytes).expect("decode UpdateOp");
    assert_eq!(decoded, op);
}

#[test]
fn test_update_without_select() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::Int(1),
        }),
        set: record(&[(2, DVal::String("Updated".into()))]),
        select: None,
        expected_version: None,
    };
    assert!(op.select.is_none());
}

#[test]
fn test_update_select_serializes_without_optional_fields() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: record(&[(2, DVal::String("active".into()))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::Changed,
            fields: None,
        }),
        expected_version: None,
    };
    // No `fields` key is set when returning_fields was not called.
    let sel = op.select.clone().expect("returning present");
    assert!(sel.fields.is_none());
    assert_eq!(sel.return_mode, UpdateReturnMode::Changed);
    // The optional fields member is absent on the wire.
    let bytes = wire_encode(&op).expect("encode UpdateOp");
    let decoded: UpdateOp = wire_decode(&bytes).expect("decode UpdateOp");
    assert!(decoded.select.expect("returning present").fields.is_none());
}

#[test]
fn test_update_select_default_mode() {
    // The serde default for UpdateReturnMode is Changed.
    assert_eq!(UpdateReturnMode::default(), UpdateReturnMode::Changed);
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: record(&[(2, DVal::String("active".into()))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::Changed,
            fields: None,
        }),
        expected_version: None,
    };
    let bytes = wire_encode(&op).expect("encode UpdateOp");
    let decoded: UpdateOp = wire_decode(&bytes).expect("decode UpdateOp");
    assert_eq!(
        decoded.select.expect("returning present").return_mode,
        UpdateReturnMode::Changed
    );
}

// ============================================================================
// UPDATE
// ============================================================================

#[test]
fn test_update_with_predicate_and_set() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::String("Alice".into()),
        }),
        set: record(&[(2, DVal::String("new@example.com".into()))]),
        select: None,
        expected_version: None,
    };
    assert_eq!(op.update, TableRef::new("users"));
    assert_eq!(
        op.set,
        record(&[(2, DVal::String("new@example.com".into()))])
    );
    assert!(matches!(op.where_clause, Some(Filter::Eq { .. })));
}

#[test]
fn test_update_returning_uses_record_identity_or_one_segment_paths() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: record(&[(2, DVal::Int(5))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::Changed,
            fields: Some(vec![
                FieldTarget::Source(path(2)),
                FieldTarget::RecordIdentity,
            ]),
        }),
        expected_version: None,
    };
    let select = op.select.expect("returning present");
    assert_eq!(select.return_mode, UpdateReturnMode::Changed);
    let fields = select.fields.expect("fields present");
    assert!(matches!(fields[1], FieldTarget::RecordIdentity));
}

// ============================================================================
// DELETE
// ============================================================================

#[test]
fn test_delete_requires_predicate_and_roundtrips() {
    let op = DeleteOp {
        delete_from: TableRef::new("users"),
        where_clause: Filter::Eq {
            field: FieldTarget::Source(path(1)),
            value: FilterValue::String("Bob".into()),
        },
        select: Some(shamir_query_types::write::DeleteSelect { fields: None }),
        expected_version: None,
    };
    assert!(matches!(op.where_clause, Filter::Eq { .. }));
    let bytes = wire_encode(&op).expect("encode DeleteOp");
    let back: DeleteOp = wire_decode(&bytes).expect("decode DeleteOp");
    assert_eq!(back.delete_from, op.delete_from);
    assert_eq!(back.where_clause, op.where_clause);
    assert_eq!(back.select, op.select);
}

// ============================================================================
// SET (upsert)
// ============================================================================

#[test]
fn test_set_key_and_value_are_numeric_dvals() {
    let op = SetOp {
        set: TableRef::new("config"),
        key: DVal::String("theme".into()),
        value: DVal::String("dark".into()),
    };
    assert_eq!(op.key, DVal::String("theme".into()));
    assert_eq!(op.value, DVal::String("dark".into()));
    let bytes = wire_encode(&op).expect("encode SetOp");
    let back: SetOp = wire_decode(&bytes).expect("decode SetOp");
    assert_eq!(back, op);
}

#[test]
fn test_set_composite_key() {
    // A composite key is a numeric map DVal of field-id pairs.
    let key = record(&[(1, DVal::Int(1)), (5, DVal::Int(5))]);
    let value = record(&[(6, DVal::Int(3)), (7, DVal::Float(19.99))]);
    let op = SetOp {
        set: TableRef::new("order_items"),
        key: key.clone(),
        value: value.clone(),
    };
    assert_eq!(op.set, TableRef::new("order_items"));
    let bytes = wire_encode(&op).expect("encode SetOp");
    let back: SetOp = wire_decode(&bytes).expect("decode SetOp");
    assert_eq!(back, op);
    assert_eq!(back.key, key);
    assert_eq!(back.value, value);
}

// ============================================================================
// Retired named grammar refusal
// ============================================================================

#[test]
fn test_empty_map_is_valid_empty_dval_map() {
    // An empty map carries no string keys, so it is a VALID `DVal::Map`
    // (zero entries): emptiness is not the retired named grammar. Only a
    // map with a name-bearing key is refused (see the hostile-key test).
    let bytes =
        rmp_serde::to_vec_named(&shamir_types::types::value::QueryValue::Map(new_map_wc(0)))
            .expect("encode empty map");
    let decoded: DVal = wire_decode(&bytes).expect("empty map is a valid DVal::Map");
    assert_eq!(decoded, DVal::Map(new_map_wc(0)));
}

/// A genuine hostile string-key document (a field-spelling key riding on the
/// retired named grammar, not an empty map) must be refused: document keys on
/// the numeric wire are `FieldId`s only, and a name-bearing key is one
/// dictionary lookup, never admissible as text.
#[test]
fn test_hostile_string_key_document_is_refused_on_wire() {
    let mut hostile = new_map_wc(1);
    hostile.insert(
        "secret_field".to_owned(),
        shamir_types::types::value::QueryValue::Str("y".into()),
    );
    let bytes = rmp_serde::to_vec_named(&shamir_types::types::value::QueryValue::Map(hostile))
        .expect("encode hostile named document");
    let decoded: Result<DVal, _> = wire_decode(&bytes);
    assert!(
        decoded.is_err(),
        "string-keyed document must be refused by the numeric wire decoder"
    );
}

/// A zero field id is refused everywhere a `FieldId` is built.
#[test]
fn test_zero_field_id_is_refused() {
    assert!(FieldId::new(0).is_none());
    let _ = new_map::<u64, u64>();
}

// ============================================================================
// Restored coverage: value types and required-member wire refusals
// ============================================================================

#[test]
fn test_insert_with_null() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::String("Alice".into())),
            (2, DVal::Null),
        ])],
        select: None,
        on_conflict: None,
    };
    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).expect("decode record");
    let DVal::Map(map) = decoded else {
        panic!("expected map record")
    };
    assert_eq!(map.get(&fid(2)), Some(&DVal::Null));
}

#[test]
fn test_insert_with_boolean() {
    let op = InsertOp {
        insert_into: TableRef::new("flags"),
        records_idmsgpack: vec![record_bin(&[(1, DVal::Bool(true)), (2, DVal::Bool(false))])],
        select: None,
        on_conflict: None,
    };
    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).expect("decode record");
    let DVal::Map(map) = decoded else {
        panic!("expected map record")
    };
    assert_eq!(map.get(&fid(1)), Some(&DVal::Bool(true)));
    assert_eq!(map.get(&fid(2)), Some(&DVal::Bool(false)));
}

#[test]
fn test_insert_with_numbers() {
    let op = InsertOp {
        insert_into: TableRef::new("products"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::Int(1)),
            (2, DVal::Float(99.99)),
            (3, DVal::Int(100)),
            (4, DVal::Float(1.5e-3)),
        ])],
        select: None,
        on_conflict: None,
    };
    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).expect("decode record");
    let DVal::Map(map) = decoded else {
        panic!("expected map record")
    };
    assert_eq!(map.get(&fid(1)), Some(&DVal::Int(1)));
    assert_eq!(map.get(&fid(2)), Some(&DVal::Float(99.99)));
    assert_eq!(map.get(&fid(3)), Some(&DVal::Int(100)));
    assert_eq!(map.get(&fid(4)), Some(&DVal::Float(1.5e-3)));
}

#[test]
fn test_insert_with_special_characters() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::String("O'Brien".into())),
            (2, DVal::String("Line1\nLine2\tTabbed".into())),
            (3, DVal::String("\u{1f600}\u{1f389}".into())),
        ])],
        select: None,
        on_conflict: None,
    };
    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).expect("decode record");
    let DVal::Map(map) = decoded else {
        panic!("expected map record")
    };
    assert_eq!(map.get(&fid(1)), Some(&DVal::String("O'Brien".into())));
    assert_eq!(
        map.get(&fid(2)),
        Some(&DVal::String("Line1\nLine2\tTabbed".into()))
    );
    assert_eq!(
        map.get(&fid(3)),
        Some(&DVal::String("\u{1f600}\u{1f389}".into()))
    );
}

// Required members are enforced by the wire decoder: an operation map
// missing a mandatory member must be refused, not defaulted.

#[test]
fn test_insert_requires_values() {
    let bytes = rmp_serde::to_vec_named(&mpack!({"insert_into": "users"})).unwrap();
    let result: Result<InsertOp, _> = wire_decode(&bytes);
    assert!(result.is_err());
}

#[test]
fn test_delete_requires_where() {
    let bytes = rmp_serde::to_vec_named(&mpack!({"delete_from": "users"})).unwrap();
    let result: Result<DeleteOp, _> = wire_decode(&bytes);
    assert!(result.is_err());
}

#[test]
fn test_set_requires_key() {
    let bytes =
        rmp_serde::to_vec_named(&mpack!({"set": "users", "value": {"name": "Alice"}})).unwrap();
    let result: Result<SetOp, _> = wire_decode(&bytes);
    assert!(result.is_err());
}

#[test]
fn test_set_requires_value() {
    let bytes = rmp_serde::to_vec_named(&mpack!({"set": "users", "key": {"id": 1}})).unwrap();
    let result: Result<SetOp, _> = wire_decode(&bytes);
    assert!(result.is_err());
}
