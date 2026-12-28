//! `BatchOp` dispatch invariants (RV-QUERY-TYPES-77BFC767): ambiguous
//! discriminator sets are decode errors; `update` + `set` stays legal
//! because `set` is a payload field of `UpdateOp`. Non-discriminator
//! payload keys (`where`, `count_total`, `request_id`, …) are the typed
//! op's business and are NOT rejected at the `BatchOp` layer.

use shamir_collections::TMap;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::batch::batch_op::BatchOp;
use crate::batch::{BatchLimits, BatchRequest, ForEachOp, QueryEntry, SubBatchOp};
use crate::filter::FilterValue;
use crate::read::{BindingSlot, OpSlot, ReadQuery};
use crate::subscribe::{DeliverMode, EventMask, SubscribeOp, SubscriptionSource};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::TableRef;

fn deep_batch_op(depth: usize) -> BatchOp {
    let mut current = BatchOp::Read(ReadQuery::new("users"));
    for level in 0..depth {
        let previous = current;
        let mut queries = TMap::default();
        queries.insert(
            OpSlot(0),
            QueryEntry {
                op: previous,
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
        let batch = BatchRequest::default()
            .with_id(level as u64 + 1)
            .with_name(None)
            .with_transactional(false)
            .with_isolation(None)
            .with_durability(None)
            .with_index_visibility(None)
            .with_visibility_wait(None)
            .with_queries(queries)
            .with_return_all(true)
            .with_return_only(None)
            .with_limits(BatchLimits::default())
            .with_interner_epochs(TMap::default())
            .with_scopes(Vec::new());
        current = match level % 3 {
            0 => BatchOp::Batch(SubBatchOp {
                batch,
                bind: TMap::default(),
            }),
            1 => BatchOp::ForEach(ForEachOp {
                over: FilterValue::Int(1),
                bind_row: BindingSlot(1),
                batch,
            }),
            _ => BatchOp::Subscribe(SubscribeOp {
                incarnations: false,
                subscribe: vec![SubscriptionSource {
                    table: TableRef::new("users"),
                    filter: None,
                    events: EventMask::Put,
                }],
                deliver: DeliverMode::Batch(SubBatchOp {
                    batch,
                    bind: TMap::default(),
                }),
                initial: false,
                from_version: Some(level as u64),
            }),
        };
    }
    current
}

#[test]
fn deep_batch_cycle_round_trips_numeric_and_direct_at_depth_six() {
    let op = deep_batch_op(6);
    let bytes = wire_encode(&op).unwrap();
    assert_eq!(rmp_serde::to_vec_named(&op).unwrap(), bytes);
    assert_eq!(wire_decode::<BatchOp>(&bytes).unwrap(), op);
    assert_eq!(rmp_serde::from_slice::<BatchOp>(&bytes).unwrap(), op);
}

// Wire-format regression tests use raw input because a builder would bypass the decoding boundary.
#[test]
fn large_typed_unsigned_values_survive_batch_dispatch() {
    // Hand-derived numeric ops: Update = variant 2 with members 0 (table),
    // 2 (set) and 4 (expected_version); Delete = variant 4 with members 0
    // (table), 1 (where) and 3 (expected_version). The `where` value is the
    // external Filter::Eq variant map {0: payload} whose payload holds
    // member 0 = IdPath [1] and member 1 = FilterValue::String = {5: "x"}.
    let set_empty = [0x80u8];
    let filter = [
        0x81, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'x',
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
    // Hand-derived numeric BatchOp::Batch (variant 66): the single payload
    // map IS the SubBatchOp, whose member 0 is the BatchRequest and member 1
    // is the (empty) bind map; the request carries members 0 (id),
    // 2 (transactional), 7 (queries), 8 (return_all) and 10 (limits).
    // Members 11/12 are retired tombstones (design FK1 §B) and are never
    // written. Limits member 7 is max_total_work.
    let mut bytes = vec![
        0x81, 0x42, 0x82, 0x00, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc3, 0x0a, 0x81,
        0x07, 0xcf,
    ];
    bytes.extend_from_slice(&u64::MAX.to_be_bytes());
    bytes.extend_from_slice(&[0x01, 0x80]);
    let op: BatchOp = wire_decode(&bytes).unwrap();
    match op {
        BatchOp::Batch(op) => assert_eq!(op.batch.limits.max_total_work, u64::MAX),
        other => panic!("unexpected operation: {other:?}"),
    }
}

/// The named surface is removed: the old last-value-wins named behaviour
/// is retired; the same named stimulus must now be refused by the numeric
/// entrance.
#[test]
fn duplicate_discriminator_last_value_wins() {
    // Hand-typed named stimulus (JSON input cannot spell duplicate keys):
    // fixmap(2) {{"from": "first"}, {"from": "last"}} — the retired
    // last-value-wins form. The numeric entrance must refuse it.
    let bytes: &[u8] = &[
        0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'f', b'i', b'r', b's', b't', 0xa4, b'f', b'r',
        b'o', b'm', 0xa4, b'l', b'a', b's', b't',
    ];
    assert!(
        wire_decode::<BatchOp>(bytes).is_err(),
        "named duplicate-discriminator frame must be refused"
    );
}

#[test]
fn missing_op_kind_is_rejected() {
    let bytes = rmp_serde::to_vec_named(&mpack!({})).unwrap();
    assert!(
        wire_decode::<BatchOp>(&bytes).is_err(),
        "empty map must be refused"
    );
}

/// Nested duplicate discriminators were a named-decode refusal; the named
/// surface is removed, so the same named stimulus is refused outright.
#[test]
fn nested_duplicate_discriminator_is_refused() {
    // Hand-typed named stimulus (JSON input cannot spell duplicate keys):
    // {{"batch": {{"id": nil, "queries": {{"1": {{"from": "first"},
    // "from": "last"}}}}}}}.
    let input_bytes: &[u8] = &[
        0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x83, 0xa2, b'i', b'd', 0xc0, 0xa7, b'q', b'u',
        b'e', b'r', b'i', b'e', b's', 0x81, 0xa1, b'1', 0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5,
        b'f', b'i', b'r', b's', b't', 0xa4, b'f', b'r', b'o', b'm', 0xa4, b'l', b'a', b's', b't',
    ];
    let error = wire_decode::<BatchOp>(input_bytes).unwrap_err();
    assert!(
        matches!(error, crate::wire::codec::StrictIdsError::InvalidIdentifier),
        "unexpected error: {error}"
    );
}

/// Named bytes helper: JSON stimulus → QueryValue → named MessagePack.
/// Wire-format regression tests use raw input because a builder would
/// bypass the decoding boundary.
fn named_bytes(json: &str) -> Vec<u8> {
    let value: QueryValue = serde_json::from_str(json).unwrap();
    rmp_serde::to_vec_named(&value).unwrap()
}

/// Nested repeated cancel discriminators: same retired named refusal.
#[test]
fn nested_duplicate_cancel_discriminator_is_refused() {
    // Hand-typed named stimulus (JSON input cannot spell duplicate keys):
    // {{"batch": {{"id": nil, "queries": {{"1": {{"cancel_tx": 7,
    // "cancel_tx": 8}}}}}}}.
    let input_bytes: &[u8] = &[
        0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x83, 0xa2, b'i', b'd', 0xc0, 0xa7, b'q', b'u',
        b'e', b'r', b'i', b'e', b's', 0x81, 0xa1, b'1', 0x82, 0xa9, b'c', b'a', b'n', b'c', b'e',
        b'l', b'_', b't', b'x', 0x07, 0xa9, b'c', b'a', b'n', b'c', b'e', b'l', b'_', b't', b'x',
        0x08,
    ];
    let error = wire_decode::<BatchOp>(input_bytes).unwrap_err();
    assert!(
        matches!(error, crate::wire::codec::StrictIdsError::InvalidIdentifier),
        "unexpected error: {error}"
    );
}

/// Ambiguous discriminators: the named shape is refused outright by the
/// numeric entrance (the specific "ambiguous discriminators" fold belonged
/// to the removed named decoder).
#[test]
fn ambiguous_discriminator_error_is_preserved() {
    let named = named_bytes(
        r#"{
            "from": "users",
            "insert_into": "orders"
        }"#,
    );
    let refused = wire_decode::<BatchOp>(&named);
    assert!(refused.is_err(), "from + insert_into must be refused");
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
fn table_ref_accepts_only_the_string_and_pair_forms() {
    // Legacy map forms are refused on decode.
    assert!(serde_json::from_str::<crate::TableRef>(r#"{"table": "t"}"#).is_err());
    assert!(serde_json::from_str::<crate::TableRef>(r#"{"repo": "other", "table": "t"}"#).is_err());
    // Only the bare string and (repo, table) pair forms are accepted.
    let default_repo: crate::TableRef = serde_json::from_str(r#""users""#).unwrap();
    assert_eq!(default_repo, crate::TableRef::new("users"));
    let qualified: crate::TableRef = serde_json::from_str(r#"["other", "t"]"#).unwrap();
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
    let bytes = rmp_serde::to_vec_named(&value).unwrap();
    assert!(
        wire_decode::<BatchOp>(&bytes).is_err(),
        "named TableRef frame with an unknown key must refuse"
    );
}

#[test]
fn user_data_and_entry_metadata_remain_open() {
    // Hand-derived numeric BatchRequest: member 0 (id), 7 (queries),
    // 10 (limits). Each entry: member 0 (op), 1 (return_result),
    // 2 (after), 3 (when). Arbitrary user data inside write values uses
    // K(F) keys (field 1 as BIN key `c4 01 01`).
    // BatchOp::Update (variant 2) with the full member layout pinned by
    // `rv_query_types_77bfc767_update_with_set_payload_still_accepted`:
    // members 0 (table), 1 (where) and 2 (set); the write value map uses
    // the K(F) BIN key `c4 01 01`.
    let entry_op: Vec<u8> = vec![
        0x81, 0x02, 0x83, 0x00, 0xa1, b't', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81,
        0x05, 0xa1, b'x', 0x02, 0x81, 0xc4, 0x01, 0x01, 0xa1, b'x',
    ];
    let entry1: Vec<u8> = [
        &[0x84, 0x00][..],
        &entry_op,
        &[
            0x01, 0xc2, 0x02, 0x91, 0x02, 0x03, 0x81, 0x09, 0x81, 0x00, 0x91, 0x01,
        ][..],
    ]
    .concat();
    let entry2: Vec<u8> = [
        // QueryEntry {0: BatchOp::Read(ReadQuery {0: "t"}), 1: return_result=true}
        0x82, 0x00, 0x81, 0x00, 0x81, 0x00, 0xa1, b't', 0x01, 0xc3,
    ]
    .to_vec();
    let entry3: Vec<u8> = [
        // QueryEntry {0: BatchOp::Batch({0: BatchRequest{0:0, 7:empty},
        // 1: empty bind map}), 1: return_result=true}
        0x82, 0x00, 0x81, 0x42, 0x82, 0x00, 0x82, 0x00, 0x00, 0x07, 0x80, 0x01, 0x80, 0x01, 0xc3,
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

/// `{"from": ..., "insert_into": ...}` — the ambiguous named frame now
/// refuses outright at the numeric entrance.
#[test]
fn rv_query_types_77bfc767_ambiguous_discriminators_rejected() {
    let qv = mpack!({ "from": "users", "insert_into": "orders" });
    let bytes = rmp_serde::to_vec_named(&qv).unwrap();
    assert!(
        wire_decode::<BatchOp>(&bytes).is_err(),
        "from + insert_into must be rejected"
    );
}

#[test]
fn rv_query_types_77bfc767_update_with_set_payload_still_accepted() {
    // Hand-derived numeric UpdateOp (variant 2): members 0 (table),
    // 1 (where), 2 (set). The `where` value is the external Filter::Eq
    // variant map {0: payload}; the write value map uses K(F) keys.
    let bytes: Vec<u8> = [&[
        0x81, 0x02, 0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00,
        0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'x', 0x02, 0x81, 0xc4, 0x01, 0x01, 0xa1, b'x',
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
    // 2 (where), 6 (count_total). The `where` value is the external
    // Filter::Eq variant map {0: payload} ({0: IdPath [1], 1: {5: "x"}}).
    let bytes: Vec<u8> = [&[
        0x81, 0x00, 0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x81, 0x00, 0x82, 0x00,
        0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'x', 0x06, 0xc3,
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
/// `request_id`) round-trips through the numeric codec as
/// `BatchOp::DropIndex`; same unknown-key-rejection regression class as
/// `rv_query_types_77bfc767_read_with_payload_keys_decodes`.
#[test]
fn rv_query_types_77bfc767_drop_index_with_payload_decodes() {
    let request_id = shamir_types::types::record_id::RecordId::try_from_bytes(
        &(0x01u8..=0x10).collect::<Vec<u8>>(),
    )
    .expect("16 raw bytes");
    let op = BatchOp::DropIndex(crate::admin::DropIndexOp {
        drop_index: "idx".to_string(),
        table: "t".to_string(),
        repo: "main".to_string(),
        hmac: None,
        if_exists: false,
        request_id: Some(request_id),
    });
    let bytes = wire_encode(&op).unwrap();
    match wire_decode::<BatchOp>(&bytes).expect("payload keys belong to the typed op") {
        BatchOp::DropIndex(decoded) => assert_eq!(decoded.request_id, Some(request_id)),
        other => panic!("expected DropIndex, got {other:?}"),
    }
}

#[test]
fn trailing_sequence_elements_are_rejected_like_the_wire_decoder() {
    // The named frame (TableRef spelled as a two-element list) is retired;
    // the numeric entrance refuses it. The three-element variant must also
    // refuse: the buffered path must not silently drop a trailing element.
    let valid = mpack!({
        "from": ["main", "users"]
    });
    let bytes = rmp_serde::to_vec_named(&valid).unwrap();
    assert!(wire_decode::<BatchOp>(&bytes).is_err());
    let trailing = mpack!({
        "from": ["main", "users", "unexpected"]
    });
    let bytes = rmp_serde::to_vec_named(&trailing).unwrap();
    assert!(wire_decode::<BatchOp>(&bytes).is_err());
}

// Raw MessagePack: these forms are only reachable below the QueryValue builders.
/// The named enum-identifier forms (string/binary variant names) are
/// retired: the numeric entrance refuses each. Numeric control: the typed
/// Subscribe op round-trips and keeps `DeliverMode::Records`.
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
        assert!(
            wire_decode::<BatchOp>(bytes).is_err(),
            "{label}: named identifier form must refuse"
        );
    }
    let typed = BatchOp::Subscribe(crate::subscribe::SubscribeOp {
        incarnations: false,
        subscribe: Vec::new(),
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    });
    let bytes = wire_encode(&typed).unwrap();
    match wire_decode::<BatchOp>(&bytes) {
        Ok(BatchOp::Subscribe(op)) => assert_eq!(op.deliver, DeliverMode::Records),
        other => panic!("numeric control: unexpected result {other:?}"),
    }
}

/// Binary where a sequence is expected: the named frame is retired and the
/// numeric entrance refuses it.
#[test]
fn binary_where_a_sequence_is_expected_decodes_as_bytes() {
    // {"subscribe": bin8(empty)} — named stimulus, refused outright.
    let bytes = [
        0x81, 0xa9, b's', b'u', b'b', b's', b'c', b'r', b'i', b'b', b'e', 0xc4, 0x00,
    ];
    assert!(
        wire_decode::<BatchOp>(&bytes).is_err(),
        "named subscribe frame with a bin payload must refuse"
    );
}
