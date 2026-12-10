use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use shamir_types::mpack;

use crate::filter::{FilterValue, FnCall};
use crate::ops::write::operand::{OperandCodec, OperandCodecError};
use crate::wire::codec::wire_encode;
use crate::write::{InsertOp, SetOp, UpdateOp};
use crate::TableRef;

fn ref_function() -> FilterValue {
    FilterValue::FnCall {
        call: FnCall::complex(
            "strings/lower",
            vec![FilterValue::FieldRef {
                path: vec!["email".to_owned()],
            }],
        ),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename = "_ExtStruct")]
struct ExtensionValue((i8, ByteBuf));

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
fn operand_extension_roundtrips_typed_function_and_nested_ref() {
    let operand = ref_function();
    let bytes = OperandCodec::encode(&operand).unwrap();
    assert_eq!(OperandCodec::decode(&bytes).unwrap(), operand);
}

#[test]
fn operand_extension_rejects_unknown_tag_and_wrong_position() {
    assert!(matches!(
        OperandCodec::encode(&FilterValue::FieldRef {
            path: vec!["email".to_owned()],
        }),
        Err(OperandCodecError::WrongPosition)
    ));
    let payload = wire_encode(&ref_function()).unwrap();
    let bytes = rmp_serde::to_vec(&ExtensionValue((2, payload.into()))).unwrap();
    assert!(matches!(
        OperandCodec::decode(&bytes),
        Err(OperandCodecError::WrongTag(2))
    ));
}

#[test]
fn set_write_slots_roundtrip_operand_and_preserve_literal_data() {
    let op = SetOp {
        set: TableRef::new("users"),
        key: mpack!({ "id": 1 }),
        value: mpack!({
            "normalized": { "$fn": { "name": "strings/lower", "args": [ { "$ref": [ "email" ] } ] } }
        }),
    };
    let bytes = rmp_serde::to_vec_named(&op).unwrap();
    let decoded: SetOp = rmp_serde::from_slice(&bytes).unwrap();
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
