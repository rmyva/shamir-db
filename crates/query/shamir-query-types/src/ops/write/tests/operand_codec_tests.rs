use shamir_types::mpack;

use crate::batch::BatchOp;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::{InsertOp, SetOp, UpdateOp};
use crate::TableRef;

#[test]
fn ordinary_data_and_unknown_nodes_stay_on_the_named_contract() {
    let literal = mpack!({ "$ref": [ "email" ] });
    let op = SetOp {
        set: TableRef::new("users"),
        key: literal.clone(),
        value: literal.clone(),
    };
    let bytes = rmp_serde::to_vec_named(&op).unwrap();
    let decoded: SetOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(decoded, op);
}

#[test]
fn numeric_write_slots_roundtrip_contextual_refs_and_literal_ref_maps() {
    let op = BatchOp::Set(SetOp {
        set: TableRef::new("users"),
        key: mpack!({ "id": 1 }),
        value: mpack!({
            "normalized": { "$fn": { "name": "strings/lower", "args": [ { "$ref": [ "email" ] } ] } }
        }),
    });
    let bytes = wire_encode(&op).unwrap();
    let decoded: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, op);
}

#[test]
fn standalone_ref_in_literal_slot_is_not_mistaken_for_operand() {
    let op = BatchOp::Insert(InsertOp {
        insert_into: TableRef::new("users"),
        values: vec![mpack!({ "$ref": [ "email" ] })],
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: None,
    });
    let bytes = wire_encode(&op).unwrap();
    let decoded: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, op);
}

#[test]
fn insert_update_slots_preserve_literal_ref_maps() {
    let row = mpack!({ "literal": { "$ref": [ "email" ] }, "number": 42 });
    let insert = InsertOp {
        insert_into: TableRef::new("users"),
        values: vec![row.clone()],
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: None,
    };
    let bytes = rmp_serde::to_vec_named(&insert).unwrap();
    let decoded: InsertOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(decoded.values, vec![row.clone()]);

    let update = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: row.clone(),
        select: None,
        expected_version: None,
    };
    let bytes = rmp_serde::to_vec_named(&update).unwrap();
    let decoded: UpdateOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(decoded.set, row);
}
