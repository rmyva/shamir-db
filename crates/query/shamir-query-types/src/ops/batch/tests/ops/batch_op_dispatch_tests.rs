//! `BatchOp` dispatch invariants (RV-QUERY-TYPES-77BFC767): ambiguous
//! discriminator sets are decode errors; `update` + `set` stays legal
//! because `set` is a payload field of `UpdateOp`. Non-discriminator
//! payload keys (`where`, `count_total`, `request_id`, …) are the typed
//! op's business and are NOT rejected at the `BatchOp` layer.

use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::batch::batch_op::BatchOp;
use crate::subscribe::DeliverMode;
use crate::wire::codec::wire_decode;

// Wire-format regression tests use raw input because a builder would bypass the decoding boundary.
#[test]
fn large_typed_unsigned_values_survive_batch_dispatch() {
    // Hand-derived numeric ops: Update = variant 2 with members 0 (table),
    // 2 (set) and 4 (expected_version); Delete = variant 4 with members 0
    // (table), 1 (where) and 3 (expected_version).
    let set_empty = [0x80u8];
    let filter = [
        0x81, 0x00, 0x81, 0x02, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'x',
    ];
    for version in [i64::MAX as u64 + 1, u64::MAX] {
        let mut version_bytes = vec![0xcf];
        version_bytes.extend_from_slice(&version.to_be_bytes());
        let mut update = vec![
            0x81, 0x02, 0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02,
        ];
        update.extend_from_slice(&set_empty);
        update.extend_from_slice(&[0x04]);
        update.extend_from_slice(&version_bytes);
        let mut delete = vec![
            0x81, 0x04, 0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01,
        ];
        delete.extend_from_slice(&filter);
        delete.extend_from_slice(&[0x03]);
        delete.extend_from_slice(&version_bytes);
        for (bytes, expected) in [(update, "update"), (delete, "delete")] {
            let op: BatchOp =
                wire_decode(&bytes).unwrap_or_else(|error| panic!("{expected} {version}: {error}"));
            let actual = match op {
                BatchOp::Update(op) => op.expected_version,
                BatchOp::Delete(op) => op.expected_version,
                other => panic!("unexpected operation: {other:?}"),
            };
            assert_eq!(actual, Some(version));
        }
    }
}

#[test]
fn nested_batch_preserves_large_work_limit() {
    // Hand-derived numeric BatchOp::Batch (variant 66), whose SubBatchOp
    // payload has member 0 (BatchRequest) and member 1 (bind); the request
    // carries members 0 (id), 2 (transactional), 7 (queries), 8 (return_all),
    // 10 (limits) and 12 (result_encoding). Limits member 7 is max_total_work.
    let mut bytes = vec![
        0x81, 0x42, 0x81, 0x00, 0x82, 0x00, 0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc3,
        0x0a, 0x81, 0x07, 0xcf,
    ];
    bytes.extend_from_slice(&u64::MAX.to_be_bytes());
    bytes.extend_from_slice(&[0x0c, 0x00, 0x01, 0xc0]);
    let op: BatchOp = wire_decode(&bytes).unwrap();
    match op {
        BatchOp::Batch(op) => assert_eq!(op.batch.limits.max_total_work, u64::MAX),
        other => panic!("unexpected operation: {other:?}"),
    }
}

#[test]
fn duplicate_discriminator_last_value_wins() {
    let input = r#"{
        "from": "first",
        "from": "last"
    }"#;
    match serde_json::from_str::<BatchOp>(input).unwrap() {
        BatchOp::Read(op) => assert_eq!(op.from.table, "last"),
        other => panic!("unexpected operation: {other:?}"),
    }
}

#[test]
fn missing_op_kind_is_rejected() {
    let error = serde_json::from_str::<BatchOp>("{}").unwrap_err();
    assert!(error.to_string().contains("Unknown operation type"));
}

/// Nested operations are buffered into `QueryValue::Map`; a repeated key is
/// ambiguous (first versus last value), so it is a typed decode refusal, not
/// a silent last-value-wins.
#[test]
fn nested_duplicate_discriminator_is_refused() {
    let input = r#"{
        "batch": {
            "id": null,
            "queries": {
                "1": {
                    "from": "first",
                    "from": "last"
                }
            }
        }
    }"#;
    let error = serde_json::from_str::<BatchOp>(input).unwrap_err();
    assert!(
        error.to_string().contains("duplicate map key"),
        "unexpected error: {error}"
    );
}

/// Nested repeated cancel discriminators are refused the same way before the
/// typed wire struct.
#[test]
fn nested_duplicate_cancel_discriminator_is_refused() {
    let input = r#"{
        "batch": {
            "id": null,
            "queries": {
                "1": {
                    "cancel_tx": 7,
                    "cancel_tx": 8
                }
            }
        }
    }"#;
    let error = serde_json::from_str::<BatchOp>(input).unwrap_err();
    assert!(
        error.to_string().contains("duplicate map key"),
        "unexpected error: {error}"
    );
}

#[test]
fn ambiguous_discriminator_error_is_preserved() {
    let op = mpack!({
        "from": "users",
        "insert_into": "orders"
    });
    assert!(decode(&op)
        .unwrap_err()
        .to_string()
        .contains("ambiguous BatchOp discriminators"));
}

fn decode(qv: &QueryValue) -> Result<BatchOp, Box<dyn std::error::Error>> {
    let bytes = rmp_serde::to_vec_named(qv)?;
    rmp_serde::from_slice(&bytes).map_err(Into::into)
}

#[test]
fn numeric_wire_refuses_named_operation_fields() {
    // These malformed named-operation forms were accepted by the old named
    // BatchOp decoder. They are not numeric wire forms, so the numeric entrance
    // must refuse each raw MessagePack stimulus.
    let cases = [
        r#"{
            "from": "t",
            "wehre": {
                "op": "is_null",
                "field": ["x"]
            }
        }"#,
        r#"{
            "update": "t",
            "set": {},
            "expected_verison": 1
        }"#,
        r#"{
            "from": "t",
            "return_results": true
        }"#,
        r#"{
            "from": "t",
            "pagination": {
                "mode": "LimitOffset",
                "limt": 1
            }
        }"#,
        r#"{
            "create_table": "t",
            "if_not_exist": true
        }"#,
        r#"{
            "create_user": "u",
            "password": "p",
            "rolez": []
        }"#,
        r#"{
            "subscribe": [],
            "intial": true
        }"#,
        r#"{
            "call": "f",
            "paramz": []
        }"#,
        r#"{
            "batch": {
                "id": 1,
                "queries": {}
            },
            "stray": true
        }"#,
    ];
    for json in cases {
        let value: QueryValue = serde_json::from_str(json).unwrap();
        let bytes = rmp_serde::to_vec_named(&value).unwrap();
        assert!(
            wire_decode::<BatchOp>(&bytes).is_err(),
            "named operation was accepted by numeric wire decoder: {json}"
        );
    }
}

#[test]
fn table_ref_map_is_validated() {
    let default_repo: crate::TableRef = serde_json::from_str(
        r#"{
            "table": "t"
        }"#,
    )
    .unwrap();
    assert_eq!(default_repo, crate::TableRef::new("t"));
    let qualified: crate::TableRef = serde_json::from_str(
        r#"{
            "repo": "other",
            "table": "t"
        }"#,
    )
    .unwrap();
    assert_eq!(qualified, crate::TableRef::with_repo("other", "t"));
    let value: QueryValue = serde_json::from_str(
        r#"{
            "from": {
                "repo": "other",
                "table": "t",
                "tabble": true
            }
        }"#,
    )
    .unwrap();
    assert!(decode(&value).unwrap_err().to_string().contains("tabble"));
}

#[test]
fn user_data_and_entry_metadata_remain_open() {
    // Hand-derived numeric BatchRequest: member 0 (id), 7 (queries),
    // 10 (limits). Each entry: member 0 (op), 1 (return_result),
    // 2 (after), 3 (when). Arbitrary user data inside write values uses
    // K(F) keys (field 1 as BIN key `c4 01 01`).
    let entry_op: Vec<u8> = vec![
        0x81, 0x02, // BatchOp::Update (variant 2)
        0x82, 0x00, 0xa1, b't', 0x02, 0x81, 0xc4, 0x01, 0x01, 0x01,
    ];
    let entry1: Vec<u8> = [
        &[0x84, 0x00][..],
        &entry_op,
        &[
            0x01, 0xc2, 0x02, 0x91, 0x02, 0x03, 0x81, 0x09, 0x81, 0x00, 0x91, 0x01,
        ][..],
    ]
    .concat();
    let entry2: Vec<u8> = [0x81, 0x00, 0x81, 0x00, 0x81, 0x00, 0xa1, b't'].to_vec();
    let entry3: Vec<u8> = [
        0x82, 0x00, 0x81, 0x00, 0x81, 0x42, 0x81, 0x00, 0x82, 0x00, 0x82, 0x00, 0x02, 0x07, 0x80,
        0x01, 0x81, 0x02, 0x03,
    ]
    .to_vec();
    let mut bytes: Vec<u8> = vec![0x83, 0x00, 0x01, 0x07, 0x83, 0x01];
    bytes.extend_from_slice(&entry1);
    bytes.extend_from_slice(&[0x02]);
    bytes.extend_from_slice(&entry2);
    bytes.extend_from_slice(&[0x03]);
    bytes.extend_from_slice(&entry3);
    bytes.extend_from_slice(&[0x0a, 0x81, 0x00, 0x0a]);
    let decoded: crate::batch::BatchRequest = wire_decode(&bytes).unwrap();
    assert_eq!(decoded.queries.len(), 3);
    assert_eq!(decoded.limits.max_queries, 10);
    assert_eq!(
        decoded.limits.max_iterations,
        crate::batch::BatchLimits::default().max_iterations
    );
    let entry = &decoded.queries[&crate::read::OpSlot(1)];
    assert!(!entry.return_result);
    assert_eq!(entry.after, [crate::read::OpSlot(2)]);
    assert!(entry.when.is_some());
}

/// `{"from": ..., "insert_into": ...}` used to decode as `Read` (first arm
/// wins) and silently drop the `insert_into` payload — now an error.
#[test]
fn rv_query_types_77bfc767_ambiguous_discriminators_rejected() {
    let qv = mpack!({ "from": "users", "insert_into": "orders" });
    assert!(decode(&qv).is_err(), "from + insert_into must be rejected");
}

#[test]
fn rv_query_types_77bfc767_update_with_set_payload_still_accepted() {
    // Hand-derived numeric UpdateOp (variant 2): members 0 (table),
    // 1 (where), 2 (set). The write value map uses K(F) keys.
    let bytes: Vec<u8> = [&[
        0x81, 0x02, 0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x01,
        0x01, 0x81, 0x05, 0xa1, b'x', 0x02, 0x81, 0xc4, 0x01, 0x01, 0xa1, b'x',
    ][..]]
    .concat();
    match wire_decode::<BatchOp>(&bytes).expect("update + set is a legal UpdateOp") {
        BatchOp::Update(update) => assert_eq!(update.update.table, "users"),
        other => panic!("expected Update, got {other:?}"),
    }
}

#[test]
fn numeric_read_envelope_is_hand_derived() {
    // BatchOp::Read is variant 0; ReadOp members 0 (table) and 1 (select),
    // with Select members 0 (fields) and 1 (include_id).
    let bytes: &[u8] = &[
        0x81, 0x00, 0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00,
        0x01, 0xc2,
    ];
    match wire_decode::<BatchOp>(bytes).expect("numeric Read envelope") {
        BatchOp::Read(read) => assert_eq!(read.from.table, "users"),
        other => panic!("expected Read, got {other:?}"),
    }
}

#[test]
fn rv_query_types_77bfc767_set_alone_still_decodes_as_set() {
    // Hand-derived numeric SetOp (variant 3): members 0 (table), 1 (key),
    // 2 (value); key and value are DVal with K(F) map keys.
    let bytes: Vec<u8> = [&[
        0x81, 0x03, 0x83, 0x00, 0xa1, b'k', 0x01, 0xa6, b'u', b's', b'e', b'r', b'-', b'1', 0x02,
        0x81, 0xc4, 0x01, 0x01, 0xa1, b'x',
    ][..]]
    .concat();
    match wire_decode::<BatchOp>(&bytes).expect("set alone") {
        BatchOp::Set(set) => assert_eq!(set.set.table, "k"),
        other => panic!("expected Set, got {other:?}"),
    }
}

/// Regression for the blanket unknown-key rejection removal (review finding
/// 1): a `Read` op carrying only payload keys (`select`, `where`,
/// `count_total`) must decode. With the deleted
/// `for key in m.keys() { if !is_marker(key) { return Err(unknown
/// BatchOp field) } }` loop restored in
/// `crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs`, this test
/// FAILS (`select`/`where`/`count_total` are not discriminators and were
/// rejected); with the loop removed it passes.
#[test]
fn rv_query_types_77bfc767_read_with_payload_keys_decodes() {
    // Hand-derived numeric ReadOp (variant 0): members 0 (table),
    // 2 (where), 6 (count_total).
    let bytes: Vec<u8> = [&[
        0x81, 0x00, 0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x82, 0x00, 0x91, 0x01,
        0x01, 0x81, 0x05, 0xa1, b'x', 0x06, 0xc3,
    ][..]]
    .concat();
    match wire_decode::<BatchOp>(&bytes).expect("payload keys belong to the typed op") {
        BatchOp::Read(read) => {
            assert_eq!(read.from.table, "users");
            assert!(read.r#where.is_some(), "where filter must decode");
            assert!(read.count_total);
        }
        other => panic!("expected Read, got {other:?}"),
    }
}

/// A `DropIndexOp` carrying its own payload keys (`table`, `repo`,
/// `request_id`) must decode as `BatchOp::DropIndex`; same
/// unknown-key-rejection regression class as
/// `rv_query_types_77bfc767_read_with_payload_keys_decodes`.
#[test]
fn rv_query_types_77bfc767_drop_index_with_payload_decodes() {
    let request_id = shamir_types::types::record_id::RecordId::try_from_bytes(
        &(0x01u8..=0x10).collect::<Vec<u8>>(),
    )
    .expect("16 raw bytes");
    let qv = mpack!({
        "drop_index": "idx",
        "table": "t",
        "repo": "main",
        "request_id": @ QueryValue::Str(request_id.to_string())
    });
    match decode(&qv).expect("payload keys belong to the typed op") {
        BatchOp::DropIndex(op) => assert_eq!(op.request_id, Some(request_id)),
        other => panic!("expected DropIndex, got {other:?}"),
    }
}

#[test]
fn trailing_sequence_elements_are_rejected_like_the_wire_decoder() {
    // TableRef reads exactly two elements; the buffered path must not drop a third.
    let valid = mpack!({
        "from": ["main", "users"]
    });
    assert!(decode(&valid).is_ok());
    let trailing = mpack!({
        "from": ["main", "users", "unexpected"]
    });
    assert!(decode(&trailing).is_err());
}

// Raw MessagePack: these forms are only reachable below the QueryValue builders.
#[test]
fn enum_identifier_forms_accepted_by_the_wire_decoder_stay_accepted() {
    let forms: [(&str, &[u8]); 3] = [
        (
            "variant index",
            &[
                0x82, 0xa9, b's', b'u', b'b', b's', b'c', b'r', b'i', b'b', b'e', 0x90, 0xa7, b'd',
                b'e', b'l', b'i', b'v', b'e', b'r', 0x00,
            ],
        ),
        (
            "string name",
            &[
                0x82, 0xa9, b's', b'u', b'b', b's', b'c', b'r', b'i', b'b', b'e', 0x90, 0xa7, b'd',
                b'e', b'l', b'i', b'v', b'e', b'r', 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's',
            ],
        ),
        (
            "binary name",
            &[
                0x82, 0xa9, b's', b'u', b'b', b's', b'c', b'r', b'i', b'b', b'e', 0x90, 0xa7, b'd',
                b'e', b'l', b'i', b'v', b'e', b'r', 0xc4, 0x07, b'r', b'e', b'c', b'o', b'r', b'd',
                b's',
            ],
        ),
    ];
    for (label, bytes) in forms {
        match rmp_serde::from_slice::<BatchOp>(bytes) {
            Ok(BatchOp::Subscribe(op)) => assert_eq!(op.deliver, DeliverMode::Records, "{label}"),
            other => panic!("{label}: unexpected result {other:?}"),
        }
    }
}

#[test]
fn binary_where_a_sequence_is_expected_decodes_as_bytes() {
    // {"subscribe": bin8(empty)} decoded as an empty Vec before the direct path.
    let bytes = [
        0x81, 0xa9, b's', b'u', b'b', b's', b'c', b'r', b'i', b'b', b'e', 0xc4, 0x00,
    ];
    match rmp_serde::from_slice::<BatchOp>(&bytes) {
        Ok(BatchOp::Subscribe(op)) => assert!(op.subscribe.is_empty()),
        other => panic!("unexpected result {other:?}"),
    }
}
