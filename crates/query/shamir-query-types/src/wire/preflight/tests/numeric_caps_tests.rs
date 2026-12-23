//! Acceptance tests for the numeric-alias preflight walker (brief #217,
//! item 3): hand-built MessagePack byte streams from design
//! `docs/dev-artifacts/design/wire-dict-2-operands-preflight.md` section 2.
//!
//! No serde/rmp encoder is used: every stream is assembled byte-by-byte, but
//! every protocol identifier byte comes from the single [`IDS`] table through
//! the checked [`id`] helper (all fixture ids are < 128 and encode as
//! positive fixint). Map/string/bin/array marker bytes remain byte literals.
//! Each test aggregates all sample failures into a single assertion message.

use super::super::numeric_caps::{
    alias_walk_with_cursor_position, count_return_only_at, validate_numeric_request_caps,
    AliasCollection, AliasWalkError, NumericPreflightError, IDS,
};
use crate::wire::preflight::raw_cursor::RawCursor;

/// Encode one protocol id from the [`IDS`] table as a positive-fixint byte.
fn id(id: u64) -> u8 {
    u8::try_from(id).expect("fixture protocol id fits fixint")
}

/// Root `Execute` request through the `queries` map header:
/// `{2: {1: "x", 2: {0: nil, 7: <queries>}}}`. 11 bytes; the queries map
/// header and entries follow.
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
    ]
}

/// Root `TxExecute` request: `{5: {1: "x", 3: {0: nil, 7: <queries>}}}`
/// through the queries map header. 11 bytes.
fn root_tx_execute_queries() -> Vec<u8> {
    vec![
        0x81,
        id(IDS.db_request_tx_execute),
        0x82,
        id(IDS.tx_execute_db_field),
        0xa1,
        0x78,
        id(IDS.tx_execute_batch_field),
        0x82,
        id(IDS.batch_request_id),
        0xc0,
        id(IDS.batch_request_queries),
    ]
}

/// Root prefix with `batch` field 11 (`interner_epochs`) instead of 7:
/// `{2: {1: "x", 2: {0: nil, 11: <epochs>}}}`. 11 bytes.
fn root_execute_epochs() -> Vec<u8> {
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
        id(IDS.batch_request_interner_epochs),
    ]
}

/// Root prefix with `batch` as a one-entry map `{9: <return_only>}`. 9 bytes.
fn root_execute_return_only() -> Vec<u8> {
    vec![
        0x81,
        id(IDS.db_request_execute),
        0x82,
        id(IDS.execute_db_field),
        0xa1,
        0x78,
        id(IDS.execute_batch_field),
        0x81,
        id(IDS.batch_request_return_only),
    ]
}

/// One numeric `QueryEntry`: `{0: {89: 7}, 1: true}` — field 0 is BatchOp's
/// `CancelTx` external enum `{89: 7}` (unknown variant, structurally skipped),
/// field 1 is `return_result=true`. 7 bytes.
fn q() -> Vec<u8> {
    vec![
        0x82,
        id(IDS.query_entry_op),
        0x81,
        id(IDS.batch_op_cancel_tx),
        0x07,
        id(IDS.query_entry_return_result),
        0xc3,
    ]
}

/// Encode one numeric operation-slot key: fixint below 128, uint8 (`cc`)
/// for 128..=255, uint16 big-endian (`cd`) for 256..=65535.
fn slot_bytes(slot: usize) -> Vec<u8> {
    let slot = u16::try_from(slot).expect("fixture slot fits uint16");
    if slot < 0x80 {
        vec![slot as u8]
    } else if slot <= 0xff {
        vec![0xcc, slot as u8]
    } else {
        vec![0xcd, (slot >> 8) as u8, slot as u8]
    }
}

/// One whole queries-map entry for numeric operation slot `slot` followed by
/// [`q`]: the slot key comes from [`slot_bytes`] (fixint / `cc` uint8 /
/// `cd` uint16be). Flood slots are DISTINCT so the raw cap — not a typed
/// duplicate-key collapse — is what fires.
fn slot_entry(slot: usize) -> Vec<u8> {
    let mut bytes = slot_bytes(slot);
    bytes.extend_from_slice(&q());
    bytes
}

/// Distinct-slot whole queries-map entries for slots `0..count`.
fn distinct_slot_entries(count: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for slot in 0..count {
        bytes.extend_from_slice(&slot_entry(slot));
    }
    bytes
}

/// The smallest valid numeric `QueryEntry`: `{0: {89: 0}}` — a one-entry
/// QueryEntry map (`op` field only) whose BatchOp external enum holds
/// `CancelTx` with a scalar payload. 5 bytes.
fn minimal_query_entry() -> Vec<u8> {
    vec![
        0x81,
        id(IDS.query_entry_op),
        0x81,
        id(IDS.batch_op_cancel_tx),
        0x00,
    ]
}

/// Distinct-slot minimal whole queries-map entries for slots `0..count`:
/// each entry is the [`slot_bytes`] key followed by [`minimal_query_entry`].
fn distinct_minimal_slot_entries(count: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for slot in 0..count {
        bytes.extend_from_slice(&slot_bytes(slot));
        bytes.extend_from_slice(&minimal_query_entry());
    }
    bytes
}

/// Empty numeric batch control: root `Execute` prefix + empty queries map
/// `80`. 12 bytes.
fn empty_control() -> Vec<u8> {
    let mut bytes = root_execute_queries();
    bytes.push(0x80);
    bytes
}

/// Map16 header for 1000 entries: `de 03 e8`.
const MAP16_1000: [u8; 3] = [0xde, 0x03, 0xe8];

/// Map16 header for 1001 entries: `de 03 e9`.
const MAP16_1001: [u8; 3] = [0xde, 0x03, 0xe9];

/// Array16 header for 1000 elements: `dc 03 e8`.
const ARRAY16_1000: [u8; 3] = [0xdc, 0x03, 0xe8];

/// Array16 header for 1001 elements: `dc 03 e9`.
const ARRAY16_1001: [u8; 3] = [0xdc, 0x03, 0xe9];

/// Repeat `fragment` exactly `count` times.
fn repeated(fragment: &[u8], count: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(fragment.len() * count);
    for _ in 0..count {
        bytes.extend_from_slice(fragment);
    }
    bytes
}

/// Root prefix + queries map header + alias key, ready for one `QueryEntry`
/// value.
fn root_queries_one(root: &[u8], alias: &[u8]) -> Vec<u8> {
    let mut bytes = root.to_vec();
    bytes.push(0x81); // fixmap1: one queries entry
    bytes.extend_from_slice(alias);
    bytes
}

/// Outer `QueryEntry` for the nested `SubBatch` case: `{0: {66: {0: batch}}}`
/// + nested batch bytes + `{1: true}`.
fn subbatch_query_entry(nested_batch: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x82,                   // QueryEntry map2
        id(IDS.query_entry_op), // field 0: op
        0x81,
        id(IDS.batch_op_batch), // BatchOp map1 {Batch: SubBatchOp}
        0x81,
        id(IDS.sub_batch_op_batch), // SubBatchOp map1 {batch: nested}
    ];
    bytes.extend_from_slice(nested_batch);
    bytes.extend_from_slice(&[
        id(IDS.query_entry_return_result),
        0xc3, // field 1: true
    ]);
    bytes
}

/// Outer `QueryEntry` for the nested `ForEach` case:
/// `{0: {67: {0: {2: 0}, 1: 0, 2: batch}}}` + nested batch bytes + `{1: true}`.
fn foreach_query_entry(nested_batch: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x82,                   // QueryEntry map2
        id(IDS.query_entry_op), // field 0: op
        0x81,
        id(IDS.batch_op_for_each), // BatchOp map1 {ForEach: ForEachOp}
        0x83,                      // ForEachOp map3
        id(IDS.foreach_over),      // field 0: over = {Int: 0} (skipped)
        0x81,
        id(IDS.filter_value_int),
        0x00,
        id(IDS.foreach_bind_row), // field 1: bind_row = 0
        0x00,
        id(IDS.foreach_op_batch), // field 2: batch
    ];
    bytes.extend_from_slice(nested_batch);
    bytes.extend_from_slice(&[
        id(IDS.query_entry_return_result),
        0xc3, // field 1: true
    ]);
    bytes
}

/// Nested `BatchRequest` `{0: nil, 7: <queries map>}` + queries bytes.
fn nested_batch(queries_header: &[u8], entries: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x82,
        id(IDS.batch_request_id),
        0xc0,
        id(IDS.batch_request_queries),
    ];
    bytes.extend_from_slice(queries_header);
    bytes.extend_from_slice(entries);
    bytes
}

/// Outer `QueryEntry` for the record-data negative control: the `InsertOp`
/// carries one `records_idmsgpack` row (raw BIN, contents opaque to the raw
/// preflight) holding the 1001-key record data map.
fn insert_record_query_entry(data_map: &[u8]) -> Vec<u8> {
    let mut bytes = vec![
        0x82,                   // QueryEntry map2
        id(IDS.query_entry_op), // field 0: op
        0x81,
        id(IDS.batch_op_insert), // BatchOp map1 {Insert: InsertOp}
        0x82,                    // InsertOp map2
        id(IDS.insert_op_insert_into),
        0xa1,
        0x74, // insert_into = "t"
        id(IDS.insert_op_records_idmsgpack),
        0x91, // records: fixarray1
        0xc5, // row: bin16
        0x00, // length high byte
        0x00, // length low byte placeholder
    ];
    // Patch the bin16 length with the data map length (big-endian, as
    // MessagePack bin16 requires); bind the length before indexing.
    let len = bytes.len() - 2;
    bytes[len] = ((data_map.len() >> 8) & 0xff) as u8;
    bytes[len + 1] = (data_map.len() & 0xff) as u8;
    bytes.extend_from_slice(data_map);
    bytes.extend_from_slice(&[
        id(IDS.query_entry_return_result),
        0xc3, // field 1: true
    ]);
    bytes
}

/// Short label for a preflight outcome in failure messages.
fn outcome(result: &Result<(), NumericPreflightError>) -> String {
    match result {
        Ok(()) => "Ok".to_string(),
        Err(error) => format!("{error:?}"),
    }
}

/// Append a failure line when `actual` does not match `expected`.
fn expect(
    failures: &mut Vec<String>,
    name: &str,
    actual: &Result<(), NumericPreflightError>,
    expected: &Result<(), NumericPreflightError>,
) {
    if actual != expected {
        failures.push(format!(
            "{name}: expected {}, got {}",
            outcome(expected),
            outcome(actual)
        ));
    }
}

/// Append a failure line when `actual` is not the given alias-cap error.
fn expect_cap(
    failures: &mut Vec<String>,
    name: &str,
    actual: &Result<(), NumericPreflightError>,
    collection: AliasCollection,
) {
    let expected = Err(NumericPreflightError::AliasCapExceeded(collection));
    expect(failures, name, actual, &expected);
}

/// Append a failure line when `actual` is not the given non-cap error.
fn expect_error(
    failures: &mut Vec<String>,
    name: &str,
    actual: &Result<(), NumericPreflightError>,
    expected: NumericPreflightError,
) {
    expect(failures, name, actual, &Err(expected));
}

#[test]
fn boundary_counts_and_truncated_flood() {
    let mut failures = Vec::new();

    // Empty numeric batch control.
    expect(
        &mut failures,
        "empty control",
        &validate_numeric_request_caps(&empty_control()),
        &Ok(()),
    );

    // Cap boundary: 1000 DISTINCT numeric operation slots (0..=999; uint8
    // key width past 127) accepted.
    let mut at_cap = root_execute_queries();
    at_cap.extend_from_slice(&MAP16_1000);
    at_cap.extend(distinct_slot_entries(1000));
    expect(
        &mut failures,
        "1000 distinct slots accepted",
        &validate_numeric_request_caps(&at_cap),
        &Ok(()),
    );

    // 1001 distinct numeric operation slots are refused: the occurrence cap
    // fires before the 1001st entry's value is read.
    let mut over_cap = root_execute_queries();
    over_cap.extend_from_slice(&MAP16_1001);
    over_cap.extend(distinct_slot_entries(1001));
    expect_cap(
        &mut failures,
        "1001 distinct slots refused",
        &validate_numeric_request_caps(&over_cap),
        AliasCollection::Queries,
    );

    // Truncated distinct-slot flood: 1000 complete entries, then only the
    // 1001st key (slot 1001, uint16be width `cd 03 e9`). The cap error must
    // dominate truncation.
    let mut flood = root_execute_queries();
    flood.extend_from_slice(&MAP16_1001);
    flood.extend(distinct_slot_entries(1000));
    flood.extend_from_slice(&slot_bytes(1001)); // 1001st key: slot 1001
    expect_cap(
        &mut failures,
        "truncated distinct-slot flood",
        &validate_numeric_request_caps(&flood),
        AliasCollection::Queries,
    );

    assert!(
        failures.is_empty(),
        "boundary/flood failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn nested_subbatch_batch_followed() {
    let mut failures = Vec::new();

    // Nested SubBatch: BatchOp Batch -> SubBatchOp field batch -> nested
    // BatchRequest whose queries map carries 1001 DISTINCT operation slots.
    let nested = nested_batch(&MAP16_1001, &distinct_slot_entries(1001));
    // The queries map key is numeric op slot 0.
    let mut stream = root_queries_one(&root_execute_queries(), &[0x00]);
    stream.extend(subbatch_query_entry(&nested));
    expect_cap(
        &mut failures,
        "nested SubBatch 1001 aliases",
        &validate_numeric_request_caps(&stream),
        AliasCollection::Queries,
    );

    // The same shape with exactly 1000 nested distinct slots is accepted.
    let nested_ok = nested_batch(&MAP16_1000, &distinct_slot_entries(1000));
    let mut stream_ok = root_queries_one(&root_execute_queries(), &[0x00]);
    stream_ok.extend(subbatch_query_entry(&nested_ok));
    expect(
        &mut failures,
        "nested SubBatch 1000 aliases accepted",
        &validate_numeric_request_caps(&stream_ok),
        &Ok(()),
    );

    assert!(
        failures.is_empty(),
        "nested SubBatch failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn nested_for_each_batch_followed() {
    let mut failures = Vec::new();

    // Nested ForEach: BatchOp ForEach -> ForEachOp field batch -> nested
    // BatchRequest; fields over and bind_row are skipped, never descended
    // into.
    let nested = nested_batch(&MAP16_1001, &distinct_slot_entries(1001));
    let mut stream = root_queries_one(&root_execute_queries(), &[0x00]);
    stream.extend(foreach_query_entry(&nested));
    expect_cap(
        &mut failures,
        "nested ForEach 1001 aliases",
        &validate_numeric_request_caps(&stream),
        AliasCollection::Queries,
    );

    // The same shape with exactly 1000 nested distinct slots is accepted.
    let nested_ok = nested_batch(&MAP16_1000, &distinct_slot_entries(1000));
    let mut stream_ok = root_queries_one(&root_execute_queries(), &[0x00]);
    stream_ok.extend(foreach_query_entry(&nested_ok));
    expect(
        &mut failures,
        "nested ForEach 1000 aliases accepted",
        &validate_numeric_request_caps(&stream_ok),
        &Ok(()),
    );

    assert!(
        failures.is_empty(),
        "nested ForEach failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn tx_execute_batch_field3_followed() {
    let mut failures = Vec::new();

    // TxExecute payload `batch` field with 1001 DISTINCT operation slots.
    let mut over = root_tx_execute_queries();
    over.extend_from_slice(&MAP16_1001);
    over.extend(distinct_slot_entries(1001));
    expect_cap(
        &mut failures,
        "TxExecute 1001 operation slots refused",
        &validate_numeric_request_caps(&over),
        AliasCollection::Queries,
    );

    // Exactly 1000 distinct operation slots at the TxExecute boundary
    // accepted.
    let mut at = root_tx_execute_queries();
    at.extend_from_slice(&MAP16_1000);
    at.extend(distinct_slot_entries(1000));
    expect(
        &mut failures,
        "TxExecute 1000 operation slots accepted",
        &validate_numeric_request_caps(&at),
        &Ok(()),
    );

    assert!(
        failures.is_empty(),
        "TxExecute failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn retired_interner_epochs_refused_queries_capped() {
    let mut failures = Vec::new();

    // Retired interner_epochs tombstone (FK1 §B): an Execute frame whose
    // batch map carries member 11 — the IDS-table id — is refused outright
    // as Malformed before its payload (here a minimal one-entry {0: nil}
    // map) is ever read.
    let mut retired = root_execute_epochs();
    retired.extend_from_slice(&[0x81, 0x00, 0xc0]); // {0: nil}
    expect_error(
        &mut failures,
        "retired interner_epochs refused",
        &validate_numeric_request_caps(&retired),
        NumericPreflightError::Malformed,
    );

    // The LIVE queries member: exactly 1000 distinct numeric operation-slot
    // entries accepted at the cap.
    let mut at_cap = root_execute_queries();
    at_cap.extend_from_slice(&MAP16_1000);
    at_cap.extend(distinct_slot_entries(1000));
    expect(
        &mut failures,
        "queries 1000 distinct slots accepted",
        &validate_numeric_request_caps(&at_cap),
        &Ok(()),
    );

    // The 1001st distinct slot is refused with AliasCapExceeded(Queries).
    let mut over_cap = root_execute_queries();
    over_cap.extend_from_slice(&MAP16_1001);
    over_cap.extend(distinct_slot_entries(1001));
    expect_cap(
        &mut failures,
        "queries 1001 distinct slots refused",
        &validate_numeric_request_caps(&over_cap),
        AliasCollection::Queries,
    );

    assert!(
        failures.is_empty(),
        "retired interner epochs / queries cap failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn return_only_arrays_capped() {
    let mut failures = Vec::new();

    // `return_only` carries operation slots in this numeric schema; each
    // repeated slot occurrence is counted toward the cap.
    let mut at_cap = root_execute_return_only();
    at_cap.extend_from_slice(&ARRAY16_1000);
    at_cap.extend(repeated(&[0x00], 1000));
    expect(
        &mut failures,
        "return_only 1000 accepted",
        &validate_numeric_request_caps(&at_cap),
        &Ok(()),
    );

    // Numeric `QueryEntry` operation slots are not aliases. Repeated values
    // still exercise the array occurrence-cap pressure.
    let mut over_cap = root_execute_return_only();
    over_cap.extend_from_slice(&ARRAY16_1001);
    over_cap.extend(repeated(&[0x00], 1001));
    expect_cap(
        &mut failures,
        "return_only 1001 refused",
        &validate_numeric_request_caps(&over_cap),
        AliasCollection::ReturnOnly,
    );

    // nil return_only accepted.
    let mut nil = root_execute_return_only();
    nil.push(0xc0);
    expect(
        &mut failures,
        "return_only nil accepted",
        &validate_numeric_request_caps(&nil),
        &Ok(()),
    );

    // Absent return_only accepted (batch map without field 9: empty control
    // already covers absent queries; here field 9 is simply not declared).
    expect(
        &mut failures,
        "return_only absent accepted",
        &validate_numeric_request_caps(&empty_control()),
        &Ok(()),
    );

    assert!(
        failures.is_empty(),
        "return_only failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn record_data_map_is_not_capped() {
    let mut failures = Vec::new();

    // Record-data negative control: 1001 distinct canonical BIN field keys
    // with minimal scalar values inside an Insert record map pass alias
    // preflight; these storage keys are data, never protocol ids.
    let data_map = {
        let mut bytes = MAP16_1001.to_vec();
        for field_id in 1..=1001u16 {
            if field_id < 256 {
                bytes.extend_from_slice(&[0xc4, 0x01, field_id as u8]);
            } else {
                bytes.extend_from_slice(&[0xc4, 0x02, field_id as u8, (field_id >> 8) as u8]);
            }
            bytes.push(0x00);
        }
        bytes
    };
    let mut stream = root_queries_one(&root_execute_queries(), &[0x00]);
    stream.extend(insert_record_query_entry(&data_map));
    expect(
        &mut failures,
        "1001 record data keys accepted",
        &validate_numeric_request_caps(&stream),
        &Ok(()),
    );

    assert!(
        failures.is_empty(),
        "record data failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn typed_malformed_shapes() {
    let mut failures = Vec::new();

    // String key in a protocol map (root external-enum key is a string).
    let string_root_key = [0x81, 0xa1, 0x61, 0x80];
    expect_error(
        &mut failures,
        "string root key",
        &validate_numeric_request_caps(&string_root_key),
        NumericPreflightError::Malformed,
    );

    // Complete request through BatchRequest's map header fixmap1, with the
    // protocol field key there replaced by a string: root execute map,
    // payload db (alias "x"), batch id, then BatchRequest map1 with string
    // key "z" and nil. Malformed at read_unsigned_id in BatchRequest.
    // 11 bytes, no trailing bytes.
    let string_struct_key = [
        0x81,
        id(IDS.db_request_execute),
        0x82,
        id(IDS.execute_db_field),
        0xa1,
        0x78,
        id(IDS.execute_batch_field),
        0x81,
        0xa1,
        0x7a,
        0xc0,
    ];
    expect_error(
        &mut failures,
        "string struct key",
        &validate_numeric_request_caps(&string_struct_key),
        NumericPreflightError::Malformed,
    );

    // Complete request through BatchRequest's map header fixmap3 with
    // queries declared twice (id = nil, queries = empty map twice):
    // 14 bytes = root prefix 7 + batch map3 marker 1 + three
    // (id, value) pairs 6.
    let duplicate_field = [
        0x81,
        id(IDS.db_request_execute),
        0x82,
        id(IDS.execute_db_field),
        0xa1,
        0x78,
        id(IDS.execute_batch_field),
        0x83,
        id(IDS.batch_request_id),
        0xc0,
        id(IDS.batch_request_queries),
        0x80,
        id(IDS.batch_request_queries),
        0x80,
    ];
    expect_error(
        &mut failures,
        "duplicate known field id",
        &validate_numeric_request_caps(&duplicate_field),
        NumericPreflightError::Malformed,
    );

    // Second entry in the root external-enum map.
    let second_root_entry = [
        0x82,
        id(IDS.db_request_execute),
        0x80,
        id(IDS.db_request_execute),
        0x80,
    ];
    expect_error(
        &mut failures,
        "second root enum entry",
        &validate_numeric_request_caps(&second_root_entry),
        NumericPreflightError::Malformed,
    );

    // Second entry in a BatchOp external-enum map: the parser reaches BatchOp
    // The queries map has numeric operation-slot key 0; then BatchOp
    let second_op_entry = [
        root_execute_queries().as_slice(),
        &[
            0x81,                   // queries fixmap1: one entry
            0x00,                   // operation slot 0
            0x81,                   // QueryEntry fixmap1: op only
            id(IDS.query_entry_op), // field 0: op
            0x82,                   // BatchOp external-enum map2
            id(IDS.batch_op_batch),
            0xc0,
            id(IDS.batch_op_for_each),
            0xc0,
        ],
    ]
    .concat();
    assert_eq!(second_op_entry.len(), 20);
    expect_error(
        &mut failures,
        "second BatchOp enum entry",
        &validate_numeric_request_caps(&second_op_entry),
        NumericPreflightError::Malformed,
    );

    assert!(
        failures.is_empty(),
        "malformed-shape failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn raw_depth_error_is_preserved() {
    let mut failures = Vec::new();

    // A 300-deep map chain nested under an untraversed CancelTx payload
    // (unknown BatchOp variant to the walker, so the payload is structurally
    // skipped): the raw depth walker must reject the whole body and validate
    // must keep DepthExceeded. The nested chain key is the `BatchRequest.id`
    // field id from the IDS table (an id-shaped byte derived from the table,
    // never interpreted by the skip).
    let mut deep = root_queries_one(&root_execute_queries(), &[0x00]);
    deep.extend_from_slice(&[
        0x82,
        id(IDS.query_entry_op),
        0x81,
        id(IDS.batch_op_cancel_tx),
    ]);
    for _ in 0..300 {
        deep.extend_from_slice(&[0x81, id(IDS.batch_request_id)]); // nested fixmap1 {id: next}
    }
    deep.push(0xc0);
    expect_error(
        &mut failures,
        "300-deep chain",
        &validate_numeric_request_caps(&deep),
        NumericPreflightError::DepthExceeded,
    );

    // A bare unsigned unit-id body is accepted (no collection exists).
    expect(
        &mut failures,
        "bare unit id accepted",
        &validate_numeric_request_caps(&[id(IDS.db_request_ping)]),
        &Ok(()),
    );

    assert!(
        failures.is_empty(),
        "depth failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn every_strict_prefix_is_typed_error() {
    let stream = empty_control();
    let mut failures = Vec::new();
    for length in 0..stream.len() {
        let prefix = &stream[..length];
        match validate_numeric_request_caps(prefix) {
            Err(_) => {}
            other => failures.push(format!(
                "prefix of {length} bytes did not error: {}",
                outcome(&other)
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "prefix failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn minimal_empty_key_flood_cap_dominates_truncation() {
    let mut failures = Vec::new();

    // Byte recount: root prefix 11 + map16 header 3 + key bytes (128 single
    // fixint slots 0..=127 + 128 uint8 slots 128..=255 + 744 uint16 slots 256..=999 = 2616) + 1000 * 5 =
    // 7630 at the boundary; the truncated flood adds only the 1001st key
    // (slot 1001 as the uint16be triple cd 03 e9, 3 bytes) for 7633 bytes
    // total.
    let mut at_cap = root_execute_queries();
    at_cap.extend_from_slice(&MAP16_1000);
    at_cap.extend(distinct_minimal_slot_entries(1000));
    assert_eq!(at_cap.len(), 7630);

    // Cap boundary: 1000 minimal entries (distinct slot key + the 5-byte
    // QueryEntry) accepted.
    expect(
        &mut failures,
        "1000 minimal entries accepted",
        &validate_numeric_request_caps(&at_cap),
        &Ok(()),
    );

    // Minimal distinct-slot flood: the queries map declares 1001 entries,
    // 1000 complete entries follow, and only the 1001st key (a DISTINCT
    // slot, so the raw cap — not a typed duplicate-key collapse — is what
    // fires) is physically present with no value. The 1001 keys
    // are physically present, so the alias cap must be reported before the
    // missing 1001st value is requested; the conservative minimum-bytes
    // container check must not preempt it with Truncated.
    let mut flood = root_execute_queries();
    flood.extend_from_slice(&MAP16_1001);
    flood.extend(distinct_minimal_slot_entries(1000));
    flood.extend_from_slice(&slot_bytes(1001)); // 1001st key: slot 1001
    assert_eq!(flood.len(), 7633);
    expect_cap(
        &mut failures,
        "minimal empty-key flood",
        &validate_numeric_request_caps(&flood),
        AliasCollection::Queries,
    );

    assert!(
        failures.is_empty(),
        "minimal flood failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn depth_before_cap_is_enforced_by_alias_walk() {
    let mut failures = Vec::new();

    // Depth is one physical ledger from the body root, enforced by the
    // alias-first walk itself on structural skips. The first queries entry
    // carries a two-field QueryEntry: a known `op` field (BatchOp::CancelTx
    // with a scalar payload) followed by a known `when` field whose value is
    // an opaque 256-deep map chain: each local skip is <= 256 containers, but
    // the chain starts at schema depth 5 (root enum map 1, Execute payload 2,
    // BatchRequest 3, queries map 4, QueryEntry 5), so its 251st container
    // sits at the physical bound 256 and the 252nd would exceed
    // MAX_RAW_WIRE_DEPTH. The queries
    // map declares 1001 entries, so an unpatched walker would return
    // AliasCapExceeded(Queries) at a later key before the whole-body
    // depth pass ever ran; the patched walker must instead report
    // DepthExceeded, and the alias cursor must stop before the remaining
    // alias keys (no full suffix scan).
    let mut stream = root_execute_queries();
    stream.extend_from_slice(&MAP16_1001);
    // Entry 1 key is numeric op slot 0, followed by QueryEntry {op: ...
    // when: <256-deep map chain>} — both fields table-known; the `when`
    // value is skipped opaquely, and op precedes when in field order.
    stream.extend_from_slice(&[0x00]); // numeric operation slot 0
    stream.extend_from_slice(&[
        0x82,                   // QueryEntry map2: two fields
        id(IDS.query_entry_op), // field 0: op
        0x81,                   // BatchOp map1 {CancelTx: scalar 0}
        id(IDS.batch_op_cancel_tx),
        0x00,
        id(IDS.query_entry_when), // field 1: when, value skipped
    ]);
    let entry_start = stream.len();
    for _ in 0..256 {
        stream.extend_from_slice(&[0x81, id(IDS.batch_request_id)]); // fixmap1 {id: next}
    }
    stream.push(0xc0); // chain leaf nil
    let entry_end = stream.len();
    assert_eq!(entry_end - entry_start, 256 * 2 + 1);
    // Entries 2..1002: minimal complete alias entries (alias key + empty
    // QueryEntry) that would trip the cap long after the depth violation.
    stream.extend(repeated(&[0xa0, 0x80], 1000));

    // The composed validator reports DepthExceeded, not AliasCapExceeded:
    // depth is enforced before the cap without reading the suffix.
    expect_error(
        &mut failures,
        "pre-cap depth violation",
        &validate_numeric_request_caps(&stream),
        NumericPreflightError::DepthExceeded,
    );

    // The alias cursor stops mid-chain at exactly the byte after the 252nd
    // chain container header (the first push that would sit at level 257):
    // counting from the chain start (the `when` value), the walker consumed
    // 252 `81` container headers plus 251 preceding `id` keys = 503 bytes.
    // The two-field QueryEntry prefix (op field, then the `when` id) adds 7
    // bytes before `entry_start` and does not affect the offset. It enforced
    // depth there and never scanned the remaining 1000 alias keys.
    let (result, position) = alias_walk_with_cursor_position(&stream);
    if result != Err(NumericPreflightError::DepthExceeded) {
        failures.push(format!(
            "alias walk helper: expected DepthExceeded, got {}",
            outcome(&result)
        ));
    }
    let depth_stop = entry_start + 252 + 251;
    if position != depth_stop {
        failures.push(format!(
            "alias cursor stopped at {position}, expected {depth_stop}"
        ));
    }

    assert!(
        failures.is_empty(),
        "pre-cap depth failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn return_only_nil_takes_no_depth_while_array_charges_one() {
    // `return_only: nil` is a scalar, so at base depth 256 (the last legal
    // container level) it must be accepted.
    let mut nil_at_limit = RawCursor::new(&[0xc0]);
    assert!(matches!(
        count_return_only_at(&mut nil_at_limit, 256),
        Ok(())
    ));
    assert_eq!(nil_at_limit.position(), 1);

    // A `return_only` array occupies one container level: base depth 255
    // places it at level 256 and is accepted; base depth 256 would place it
    // at level 257 and is refused. Element 0 is unsigned operation slot 0.
    let mut array_at_limit = RawCursor::new(&[0x91, 0x00]);
    assert!(matches!(
        count_return_only_at(&mut array_at_limit, 255),
        Ok(())
    ));
    assert_eq!(array_at_limit.position(), 2);

    let mut array_over_limit = RawCursor::new(&[0x91, 0x00]);
    assert!(matches!(
        count_return_only_at(&mut array_over_limit, 256),
        Err(AliasWalkError::Raw(NumericPreflightError::DepthExceeded))
    ));
}
