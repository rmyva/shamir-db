use crate::admin::{ConstraintsDto, FieldRuleDto};
use crate::read::receipts::{
    DescribeTableReceipt, ListIndexesReceipt, SchemaGetReceipt, SchemaIndexEntry,
    SchemaMutationReceipt, SchemaReceiptDto,
};
use crate::read::{FieldId, IdPath, QueryRecord, TypedReplyDto};
use crate::wire::codec::{wire_decode, wire_encode};

fn path(id: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap()
}

fn rule() -> FieldRuleDto {
    FieldRuleDto {
        path: path(17),
        r#type: "string".into(),
        constraints: ConstraintsDto::default(),
        keyset_safe: false,
    }
}

#[test]
fn schema_receipt_types_refuse_named_input_and_round_trip_numeric() {
    fn named_form() -> Vec<u8> {
        // MessagePack map { "table": "users" }, encoded explicitly so this
        // exercises a real named-key frame without mpack! interpolation.
        vec![
            0x81, 0xa5, b't', b'a', b'b', b'l', b'e', 0xa5, b'u', b's', b'e', b'r', b's',
        ]
    }

    let index = SchemaIndexEntry {
        name: "idx_email".into(),
        unique: true,
        kind: Some("btree".into()),
    };
    let get = SchemaGetReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![],
        schema_version: 3,
    };
    let mutation = SchemaMutationReceipt {
        table: Some(Some("users".into())),
        repo: Some(Some("main".into())),
        ok: Some(Some(true)),
        schema_version: 3,
        removed: None,
    };
    let describe = DescribeTableReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![],
        schema_version: 3,
        indexes: vec![index.clone()],
        validators: vec![crate::read::receipts::ValidatorBindingDto {
            validator_id: "validator".into(),
            priority: 1,
        }],
        retention: None,
        buffer: None,
        owner: None,
        group: None,
        mode: None,
    };
    let list = ListIndexesReceipt {
        target: 3,
        indexes: vec![index],
    };
    let receipt = SchemaReceiptDto::Get(get.clone());

    macro_rules! refuses_named {
        ($value:expr, $ty:ty) => {{
            let value = $value;
            let encoded = wire_encode(&value).expect("numeric encode");
            let decoded: $ty = wire_decode(&encoded).expect("numeric decode");
            assert_eq!(decoded, value);
            assert!(rmp_serde::from_slice::<$ty>(&named_form()).is_err());
        }};
    }

    refuses_named!(get, SchemaGetReceipt);
    refuses_named!(mutation, SchemaMutationReceipt);
    refuses_named!(describe.indexes[0].clone(), SchemaIndexEntry);
    refuses_named!(
        describe.validators[0].clone(),
        crate::read::receipts::ValidatorBindingDto
    );
    refuses_named!(describe, DescribeTableReceipt);
    refuses_named!(list, ListIndexesReceipt);
    refuses_named!(receipt, SchemaReceiptDto);
}

#[test]
fn schema_receipts_preserve_payload_operation_and_presence() {
    let get = SchemaGetReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![rule()],
        schema_version: 9,
    };
    let get_bytes = wire_encode(&get).unwrap();
    assert_eq!(wire_decode::<SchemaGetReceipt>(&get_bytes).unwrap(), get);

    let remove = SchemaMutationReceipt {
        table: Some(Some("users".into())),
        repo: Some(Some("main".into())),
        ok: Some(Some(true)),
        schema_version: 10,
        removed: Some(Some(false)),
    };
    let bytes = wire_encode(&remove).unwrap();
    let decoded: SchemaMutationReceipt = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, remove);
    assert_eq!(decoded.removed, Some(Some(false)));

    let miss = SchemaMutationReceipt {
        table: Some(Some("users".into())),
        repo: Some(None),
        ok: Some(Some(false)),
        schema_version: 10,
        removed: Some(Some(false)),
    };
    let miss_bytes = wire_encode(&miss).unwrap();
    assert_eq!(
        wire_decode::<SchemaMutationReceipt>(&miss_bytes)
            .unwrap()
            .repo,
        Some(None)
    );
}

#[test]
fn schema_mutation_receipt_operation_tags_roundtrip_as_numeric_typed_replies() {
    let set = SchemaMutationReceipt {
        table: Some(Some("users".into())),
        repo: Some(Some("main".into())),
        ok: Some(Some(true)),
        schema_version: 3,
        removed: None,
    };
    let add = set.clone();
    let remove = SchemaMutationReceipt {
        removed: Some(Some(true)),
        ..set.clone()
    };
    let remove_miss = SchemaMutationReceipt {
        repo: Some(None),
        ok: Some(Some(false)),
        removed: Some(Some(false)),
        ..set.clone()
    };

    for (operation_tag, receipt) in [(52, set), (53, add), (54, remove.clone())] {
        let record = QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaReceipt(
            SchemaReceiptDto::Mutation {
                operation_tag,
                receipt,
            },
        )));
        let bytes = wire_encode(&record).unwrap();
        assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), record);
    }

    let miss_record = QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaReceipt(
        SchemaReceiptDto::Mutation {
            operation_tag: 54,
            receipt: remove_miss.clone(),
        },
    )));
    let miss_bytes = wire_encode(&miss_record).unwrap();
    let miss_decoded = wire_decode::<QueryRecord>(&miss_bytes).unwrap();
    assert_eq!(miss_decoded, miss_record);
    assert_eq!(remove_miss.repo, Some(None));
    assert_eq!(remove_miss.ok, Some(Some(false)));
    assert_eq!(remove_miss.removed, Some(Some(false)));

    let remove_record = QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaReceipt(
        SchemaReceiptDto::Mutation {
            operation_tag: 54,
            receipt: remove,
        },
    )));
    let remove_bytes = wire_encode(&remove_record).unwrap();
    assert_eq!(
        wire_decode::<QueryRecord>(&remove_bytes).unwrap(),
        remove_record
    );
}

#[test]
fn schema_describe_indexes_and_receipt_record_are_typed_numeric_values() {
    let index = SchemaIndexEntry {
        name: "idx_email".into(),
        unique: true,
        kind: Some("btree".into()),
    };
    let describe = DescribeTableReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![rule()],
        schema_version: 3,
        indexes: vec![index.clone()],
        validators: vec![],
        retention: Some(None),
        buffer: Some(None),
        owner: Some(None),
        group: Some(None),
        mode: Some(None),
    };
    let bytes = wire_encode(&describe).unwrap();
    let decoded: DescribeTableReceipt = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, describe);
    assert_eq!(decoded.retention, Some(None));
    assert_eq!(decoded.buffer, Some(None));
    assert_eq!(decoded.owner, Some(None));
    assert_eq!(decoded.group, Some(None));
    assert_eq!(decoded.mode, Some(None));

    let absent = DescribeTableReceipt {
        retention: None,
        buffer: None,
        owner: None,
        group: None,
        mode: None,
        ..describe.clone()
    };
    let absent_bytes = wire_encode(&absent).unwrap();
    let absent_decoded: DescribeTableReceipt = wire_decode(&absent_bytes).unwrap();
    assert_eq!(absent_decoded, absent);
    assert_eq!(absent_decoded.retention, None);
    assert_eq!(absent_decoded.buffer, None);
    assert_eq!(absent_decoded.owner, None);
    assert_eq!(absent_decoded.group, None);
    assert_eq!(absent_decoded.mode, None);

    let list = ListIndexesReceipt {
        target: 3,
        indexes: vec![index],
    };
    assert_eq!(
        wire_decode::<ListIndexesReceipt>(&wire_encode(&list).unwrap()).unwrap(),
        list
    );

    let invalid = ListIndexesReceipt {
        target: 2,
        indexes: vec![],
    };
    assert!(wire_encode(&invalid).is_err());
    assert!(wire_decode::<ListIndexesReceipt>(&[0x82, 0x00, 0x02, 0x01, 0x90]).is_err());

    let receipt = SchemaReceiptDto::Get(SchemaGetReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![rule()],
        schema_version: 9,
    });
    let record = QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaReceipt(receipt)));
    let bytes = wire_encode(&record).unwrap();
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), record);

    let list_record = QueryRecord::TypedReply(Box::new(TypedReplyDto::ListIndexes(list)));
    let bytes = wire_encode(&list_record).unwrap();
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), list_record);

    let describe_record = QueryRecord::TypedReply(Box::new(TypedReplyDto::DescribeTable(describe)));
    let bytes = wire_encode(&describe_record).unwrap();
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), describe_record);
}
