//! Duplicate field-id checking across the small linear-scan and the large
//! hash-set path of both storage walkers.

use crate::wire::preflight::raw_cursor::{
    reset_seen_linear_scans, seen_linear_scans, walk_storage_value, walk_template_storage_value,
    RawCursorError,
};

/// Far above what the small-path scans of one map can cost (528 with the
/// current threshold) and far below the quadratic cost of 200,000 fields
/// (about 2·10^10): independent of the threshold in the production code.
const LINEAR_SCAN_CEILING: u64 = 10_000;

/// The counted scans of a walk over many distinct fields: the counter must
/// have run, and must stay far from the quadratic cost.
fn assert_scans_stay_linear() {
    let scans = seen_linear_scans();
    assert!(scans > 0, "the scan counter did not run");
    assert!(
        scans < LINEAR_SCAN_CEILING,
        "duplicate check scanned {scans} entries, ceiling is {LINEAR_SCAN_CEILING}"
    );
}

/// Canonical BIN storage key `K(F)` at the shortest supported width.
fn push_key(field_id: u64, out: &mut Vec<u8>) {
    let width: usize = if field_id <= u64::from(u8::MAX) {
        1
    } else if field_id <= u64::from(u16::MAX) {
        2
    } else if field_id <= u64::from(u32::MAX) {
        4
    } else {
        8
    };
    out.push(0xc4);
    out.push(u8::try_from(width).expect("key width"));
    out.extend_from_slice(&field_id.to_le_bytes()[..width]);
}

/// One map whose fields carry the given ids, each with a nil value.
fn record_with_fields(fields: &[u64]) -> Vec<u8> {
    let mut body = Vec::with_capacity(5 + fields.len() * 12);
    if fields.len() <= 15 {
        body.push(0x80 | u8::try_from(fields.len()).expect("fixmap count"));
    } else if let Ok(count) = u16::try_from(fields.len()) {
        body.push(0xde);
        body.extend_from_slice(&count.to_be_bytes());
    } else {
        body.push(0xdf);
        body.extend_from_slice(
            &u32::try_from(fields.len())
                .expect("map32 count")
                .to_be_bytes(),
        );
    }
    for &field_id in fields {
        push_key(field_id, &mut body);
        body.push(0xc0);
    }
    body
}

fn distinct_fields(count: u64) -> Vec<u64> {
    (1..=count).collect()
}

#[test]
fn storage_walk_of_many_fields_does_not_scan_seen_ids_quadratically() {
    let body = record_with_fields(&distinct_fields(200_000));
    reset_seen_linear_scans();
    assert_eq!(walk_storage_value(&body), Ok(()));
    assert_scans_stay_linear();
}

#[test]
fn template_walk_of_many_fields_does_not_scan_seen_ids_quadratically() {
    let body = record_with_fields(&distinct_fields(200_000));
    reset_seen_linear_scans();
    assert_eq!(walk_template_storage_value(&body), Ok(()));
    assert_scans_stay_linear();
}

#[test]
fn both_walks_reject_a_duplicate_in_a_small_map() {
    let body = record_with_fields(&[7, 9, 7]);
    assert_eq!(walk_storage_value(&body), Err(RawCursorError::Malformed));
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn both_walks_reject_a_duplicate_of_a_transferred_small_key() {
    let mut fields = distinct_fields(40);
    fields.push(1);
    let body = record_with_fields(&fields);
    assert_eq!(walk_storage_value(&body), Err(RawCursorError::Malformed));
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn both_walks_reject_a_duplicate_in_the_hash_set_path() {
    let mut fields = distinct_fields(40);
    fields.push(40);
    let body = record_with_fields(&fields);
    assert_eq!(walk_storage_value(&body), Err(RawCursorError::Malformed));
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}
