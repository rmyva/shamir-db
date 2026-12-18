//! Raw-marker preflight acceptance tests (FW-3a): hand-built MessagePack
//! byte streams proving that scope incarnations, `InsertOp` record rows and
//! `SubscriptionPush.data` are checked as raw BIN markers *before* the typed
//! decoder runs. No serde/rmp encoder is used; protocol id bytes come from
//! the [`IDS`] table via the checked [`id`] helper, marker bytes stay
//! literals.

use crate::wire::preflight::numeric_caps::{
    validate_numeric_request_caps, validate_subscription_push_raw_data, NumericPreflightError, IDS,
};

/// Encode one protocol id from the [`IDS`] table as a positive-fixint byte.
fn id(id: u64) -> u8 {
    u8::try_from(id).expect("fixture protocol id fits fixint")
}

/// 16 payload bytes for an exact BIN16 fixture; the trailing `0xff` byte
/// makes the same content invalid UTF-8, so the negative STR incarnation is
/// specifically an invalid-UTF-8 STR rather than merely a non-BIN marker.
const SIXTEEN: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0xff,
];

/// Root `GetRecord` prefix through the payload map header, ready for two
/// fields: `{22: {...}}` with payload map2 `{3: <key>, 4: <scopes>}`.
fn root_get_record() -> Vec<u8> {
    vec![
        0x81,
        id(IDS.db_request_get_record),
        0x82,
        id(IDS.get_record_key_field),
    ]
}

/// Root `Execute` prefix through the queries map header, ready for one
/// whole queries entry: `{2: {1: "x", 2: {0: nil, 7: <queries>}}}`.
fn root_execute_queries() -> Vec<u8> {
    vec![
        0x81,
        id(IDS.db_request_execute),
        0x82,
        id(IDS.execute_db_field),
        0xa1,
        0x78,
        id(IDS.execute_batch_field),
        0x82,
        id(IDS.batch_request_id),
        0xc0,
        id(IDS.batch_request_queries),
        0x81, // queries: fixmap1
        0x00, // operation slot 0
    ]
}

/// One whole queries-map entry whose `QueryEntry.op` is `BatchOp::Insert`
/// with the given `InsertOp` payload bytes.
fn insert_query_entry(insert_op: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x81,                   // QueryEntry map1: op only
        id(IDS.query_entry_op), // field 0: op
        0x81,
        id(IDS.batch_op_insert), // BatchOp map1 {Insert: InsertOp}
    ];
    bytes.extend_from_slice(insert_op);
    bytes
}

#[test]
fn scope_incarnations_are_exact_raw_bin16() {
    // Positive: GetRecord with an exact-BIN16 key and one scope incarnation
    // as an exact BIN16 tuple `[repo: str, incarnation: BIN16]`.
    let mut positive = root_get_record();
    positive.extend_from_slice(&[
        0xc4, 0x10, // key: bin8 of 16 bytes
    ]);
    positive.extend_from_slice(&SIXTEEN);
    positive.push(id(IDS.get_record_scopes_field));
    positive.extend_from_slice(&[
        0x91, // scopes: fixarray1
        0x92, // entry: fixarray2
        0xa1, 0x72, // repo = "r"
        0xc4, 0x10, // incarnation: exact BIN16
    ]);
    positive.extend_from_slice(&SIXTEEN);
    assert_eq!(
        validate_numeric_request_caps(&positive),
        Ok(()),
        "exact BIN16 scope incarnation accepted"
    );

    // Negative: the incarnation is an invalid-UTF-8 STR of the same 16
    // bytes (str8, `d9 10`); the typed decoder cannot distinguish it from
    // BIN — only the raw preflight can refuse it.
    let mut str_scope = root_get_record();
    str_scope.extend_from_slice(&[0xc4, 0x10]);
    str_scope.extend_from_slice(&SIXTEEN);
    str_scope.push(id(IDS.get_record_scopes_field));
    str_scope.extend_from_slice(&[
        0x91, 0x92, 0xa1, 0x72, 0xd9, 0x10, // incarnation: str8 of 16 bytes — refused
    ]);
    str_scope.extend_from_slice(&SIXTEEN);
    assert_eq!(
        validate_numeric_request_caps(&str_scope),
        Err(NumericPreflightError::Malformed),
        "STR incarnation with 16-byte (invalid-UTF-8) content refused"
    );

    // Negative: bin8 of 15 bytes is not an exact BIN16.
    let mut bin15_scope = root_get_record();
    bin15_scope.extend_from_slice(&[0xc4, 0x10]);
    bin15_scope.extend_from_slice(&SIXTEEN);
    bin15_scope.push(id(IDS.get_record_scopes_field));
    bin15_scope.extend_from_slice(&[
        0x91, 0x92, 0xa1, 0x72, 0xc4, 0x0f, // incarnation: 15 bytes — refused
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    ]);
    assert_eq!(
        validate_numeric_request_caps(&bin15_scope),
        Err(NumericPreflightError::Malformed),
        "BIN15 scope incarnation refused"
    );
}

#[test]
fn insert_record_rows_are_raw_bin_markers() {
    // Positive: one records row as a raw bin8 marker (contents opaque to
    // the raw preflight; the insert template/storage walker validates them).
    let mut positive = root_execute_queries();
    positive.extend_from_slice(&insert_query_entry(&[
        0x82, // InsertOp map2
        id(IDS.insert_op_insert_into),
        0xa1,
        0x74, // insert_into = "t"
        id(IDS.insert_op_records_idmsgpack),
        0x91, // records: fixarray1
        0xc4,
        0x03, // row: bin8 of 3 bytes
        0x01,
        0x02,
        0x03, // row payload (opaque here)
    ]));
    assert_eq!(
        validate_numeric_request_caps(&positive),
        Ok(()),
        "INSERT BIN row accepted"
    );

    // Negative: one records row as an invalid-UTF-8 str8 — refused before
    // typed decode.
    let mut negative = root_execute_queries();
    negative.extend_from_slice(&insert_query_entry(&[
        0x82,
        id(IDS.insert_op_insert_into),
        0xa1,
        0x74,
        id(IDS.insert_op_records_idmsgpack),
        0x91,
        0xd9,
        0x03, // row: str8 of 3 bytes
        0x01,
        0x02,
        0xff, // row payload (invalid UTF-8) — refused
    ]));
    assert_eq!(
        validate_numeric_request_caps(&negative),
        Err(NumericPreflightError::Malformed),
        "INSERT invalid-UTF-8 STR row refused"
    );
}

#[test]
fn subscription_push_data_is_raw_bin() {
    // Positive: kind/sub/seq/data with data as a raw bin8 marker.
    let positive = [
        0x84, // push map4
        id(IDS.subscription_push_kind),
        0x00,
        id(IDS.subscription_push_sub),
        0x01,
        id(IDS.subscription_push_seq),
        0x02,
        id(IDS.subscription_push_data),
        0xc4,
        0x03,
        0x01,
        0x02,
        0x03, // data: bin8 of 3 bytes
    ];
    assert_eq!(
        validate_subscription_push_raw_data(&positive),
        Ok(()),
        "push BIN data accepted"
    );

    // Negative: data as an invalid-UTF-8 str8 — refused before typed decode.
    let negative = [
        0x84,
        id(IDS.subscription_push_kind),
        0x00,
        id(IDS.subscription_push_sub),
        0x01,
        id(IDS.subscription_push_seq),
        0x02,
        id(IDS.subscription_push_data),
        0xd9,
        0x03, // data: str8 of 3 bytes
        0x01,
        0x02,
        0xff, // data payload (invalid UTF-8) — refused
    ];
    assert_eq!(
        validate_subscription_push_raw_data(&negative),
        Err(NumericPreflightError::Malformed),
        "push invalid-UTF-8 STR data refused"
    );
}
