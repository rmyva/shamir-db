//! Alias-cap cursor-stop test (relocated from `numeric_caps_tests.rs` in
//! FW-3b): proves the alias walk stops immediately after the 1001st DISTINCT
//! numeric operation-slot key and returns [`NumericPreflightError::
//! AliasCapExceeded`] without reading the value or any trailing suffix.
//!
//! Helpers are duplicated locally (kept minimal per the FW-3b brief) rather
//! than exported from `numeric_caps_tests.rs`.

use crate::wire::preflight::numeric_caps::{
    alias_walk_with_cursor_position, validate_numeric_request_caps, AliasCollection,
    NumericPreflightError, IDS,
};

/// Encode one protocol id from the [`IDS`] table as a positive-fixint byte.
fn id(id: u64) -> u8 {
    u8::try_from(id).expect("fixture protocol id fits fixint")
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

/// Root `Execute` request through the `queries` map header:
/// `{2: {1: "x", 2: {0: nil, 7: <queries>}}}`. 11 bytes.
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

/// The smallest valid numeric `QueryEntry`: `{0: {89: 0}}`. 5 bytes.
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

/// Map16 header for 1001 entries: `de 03 e9`.
const MAP16_1001: [u8; 3] = [0xde, 0x03, 0xe9];

/// Repeat `fragment` exactly `count` times.
fn repeated(fragment: &[u8], count: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(fragment.len() * count);
    for _ in 0..count {
        bytes.extend_from_slice(fragment);
    }
    bytes
}

/// Short label for a preflight outcome in failure messages.
fn outcome(result: &Result<(), NumericPreflightError>) -> String {
    match result {
        Ok(()) => "Ok".to_string(),
        Err(error) => format!("{error:?}"),
    }
}

#[test]
fn alias_cap_stops_cursor_before_1001st_value() {
    let mut failures = Vec::new();

    // 1001 physically present DISTINCT numeric operation-slot keys with
    // 1000 valid entries, then the 1001st key followed by a malformed
    // `0xc1` marker and a huge trailing suffix. The alias pass must stop
    // immediately after the 1001st key and return AliasCapExceeded(Queries)
    // without reading the value or suffix.
    let mut stream = root_execute_queries();
    stream.extend_from_slice(&MAP16_1001);
    stream.extend(distinct_minimal_slot_entries(1000));
    assert_eq!(stream.len(), 7630);
    stream.extend_from_slice(&slot_bytes(1001)); // 1001st key: cd 03 e9
    let key_end = stream.len(); // 7633
    stream.push(0xc1); // malformed value marker after the key
    stream.extend(repeated(&[0xcb; 8], 64)); // huge suffix never read

    let (result, position) = alias_walk_with_cursor_position(&stream);
    let expected = Err(NumericPreflightError::AliasCapExceeded(
        AliasCollection::Queries,
    ));
    if result != expected {
        failures.push(format!(
            "alias walk helper result: expected {}, got {}",
            outcome(&expected),
            outcome(&result)
        ));
    }
    if position != key_end {
        failures.push(format!(
            "alias walk cursor stopped at {position}, expected {key_end}"
        ));
    }

    // The public composed validator must agree: the same malformed suffix
    // must yield the aggregated AliasCapExceeded(Queries) at exactly the
    // position where the 1001st alias key ends (7633).
    let composed = validate_numeric_request_caps(&stream);
    if composed != expected {
        failures.push(format!(
            "alias cap composed validator: expected {}, got {}",
            outcome(&expected),
            outcome(&composed)
        ));
    }
    if key_end != 7633 {
        failures.push(format!("1001st key end: got {key_end}, expected 7633"));
    }
    if stream.len() != 7630 + 3 + 1 + 64 * 8 {
        failures.push(format!(
            "stream length: got {}, expected {}",
            stream.len(),
            7630 + 3 + 1 + 64 * 8
        ));
    }

    assert!(
        failures.is_empty(),
        "alias cap composed failures:\n{}",
        failures.join("\n")
    );
}
