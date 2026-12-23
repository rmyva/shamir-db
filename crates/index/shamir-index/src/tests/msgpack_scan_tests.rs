//! Unit tests for the MessagePack first-value scanner.

use crate::msgpack_scan::{scan_first_value, ScanError};

/// `[1, [2, 3], "xy", -1]` hand-encoded:
/// fixarray(4) 0x01 fixarray(2) 0x02 0x03 fixstr(2) 'x' 'y' 0xFF = 9 bytes.
const NESTED: [u8; 9] = [0x94, 0x01, 0x92, 0x02, 0x03, 0xA2, b'x', b'y', 0xFF];

/// Byte length of the first value in `NESTED` (its full encoding).
const NESTED_FIRST_LEN: usize = 9;

/// (a) A valid nested value scans to exactly its full encoded byte length.
#[test]
fn valid_nested_value_scans_to_full_length() {
    let len = scan_first_value(&NESTED).expect("nested value must scan");
    assert_eq!(len, NESTED_FIRST_LEN);
}

/// (b) A complete value followed by one extra trailing byte: the scanner
/// counts only the first value, not the trailing byte.
#[test]
fn trailing_byte_is_not_counted() {
    let mut buf = NESTED.to_vec();
    buf.push(0xC3); // true, a second complete value
    let len = scan_first_value(&buf).expect("must scan first value");
    assert!(len < buf.len());
    assert_eq!(len, NESTED_FIRST_LEN);
}

/// (c) A complete value followed by a trailing incomplete container header
/// byte `0x92` (fixarray(2) with no children): only the first value is
/// scanned and the trailing bytes are neither counted nor read.
#[test]
fn trailing_incomplete_container_header_is_not_counted() {
    let mut buf = NESTED.to_vec();
    buf.push(0x92); // fixarray(2) header, children missing
    let len = scan_first_value(&buf).expect("first value must scan");
    assert!(len < buf.len());
    assert_eq!(len, NESTED_FIRST_LEN);
}

/// (d) A standalone `0x92` (fixarray(2) with zero children) is a typed
/// truncation refusal, not a success and not a marker scan.
#[test]
fn standalone_incomplete_fixarray_is_truncated() {
    assert_eq!(scan_first_value(&[0x92]), Err(ScanError::Truncated));
}

/// (d) A truncated fixed-length payload (float64 marker, 1 of 8 bytes) is
/// a typed truncation refusal.
#[test]
fn truncated_fixed_length_payload_is_truncated() {
    let buf = [0xCB, 0x3F, 0xF0];
    assert_eq!(scan_first_value(&buf), Err(ScanError::Truncated));
}

/// (e) Nesting beyond the depth limit is a typed DepthLimit refusal.
/// 129 nested fixarray(1) headers, innermost `0x01`.
#[test]
fn nesting_beyond_limit_is_depth_limit() {
    let mut buf = vec![0x91; 129]; // fixarray(1) headers
    buf.push(0x01);
    assert_eq!(scan_first_value(&buf), Err(ScanError::DepthLimit));
}

/// (e) Nesting exactly at the depth limit is still accepted.
#[test]
fn nesting_at_limit_is_accepted() {
    let mut buf = vec![0x91; 128]; // fixarray(1) headers
    buf.push(0x01);
    let len = scan_first_value(&buf).expect("depth at limit must scan");
    assert_eq!(len, buf.len());
}

/// Reserved marker `0xC1` is rejected as an invalid marker even inside a
/// container.
#[test]
fn reserved_marker_is_invalid() {
    assert_eq!(
        scan_first_value(&[0xC1]),
        Err(ScanError::InvalidMarker(0xC1))
    );
    let buf = [0x92, 0x01, 0xC1];
    assert_eq!(scan_first_value(&buf), Err(ScanError::InvalidMarker(0xC1)));
}

/// A structurally valid buffer whose bytes merely look like markers but do
/// not parse (e.g. fixstr(5) with only 2 payload bytes) must be refused —
/// a naive marker search would accept it.
#[test]
fn lying_length_header_is_refused() {
    // fixstr claims 5 bytes, only 2 present, followed by valid `true`.
    let buf = [0xA5, b'a', b'b', 0xC3];
    assert_eq!(scan_first_value(&buf), Err(ScanError::Truncated));
}

/// A map consumes key/value pairs: fixmap(2) with int-keyed entries is
/// fully scanned only after both pairs, not after the first key.
#[test]
fn map_pairs_are_counted_per_key_and_value() {
    // {1: 0xC3, 2: 0xC2} = fixmap(2) 0x01 true 0x02 false = 5 bytes.
    let buf = [0x82, 0x01, 0xC3, 0x02, 0xC2];
    let len = scan_first_value(&buf).expect("map must scan");
    assert_eq!(len, buf.len());

    // Only the first key/value pair present: map is incomplete.
    let truncated = [0x82, 0x01, 0xC3];
    assert_eq!(scan_first_value(&truncated), Err(ScanError::Truncated));
}

/// Empty containers close immediately and count as one child of their
/// parent.
#[test]
fn empty_containers_close_and_count_as_one_child() {
    // [ [], "a" ] = fixarray(2) fixarray(0) fixstr(1) 'a' = 4 bytes.
    let buf = [0x92, 0x90, 0xA1, b'a'];
    let len = scan_first_value(&buf).expect("empty inner array must scan");
    assert_eq!(len, buf.len());

    // { {} : nil } = fixmap(1) fixarray(0) nil = 3 bytes.
    let buf = [0x81, 0x90, 0xC0];
    let len = scan_first_value(&buf).expect("empty map key must scan");
    assert_eq!(len, buf.len());

    // Trailing empty container after a complete value is not counted.
    let buf = [0xC3, 0x90];
    let len = scan_first_value(&buf).expect("first value must scan");
    assert_eq!(len, 1);
}

/// Every numeric scalar marker consumes exactly its marker and payload.
#[test]
fn numeric_scalar_markers_consume_exact_width() {
    let cases: [(&[u8], usize); 10] = [
        (&[0xCA, 0, 0, 0, 0], 5),
        (&[0xCB, 0, 0, 0, 0, 0, 0, 0, 0], 9),
        (&[0xCC, 0], 2),
        (&[0xCD, 0, 0], 3),
        (&[0xCE, 0, 0, 0, 0], 5),
        (&[0xCF, 0, 0, 0, 0, 0, 0, 0, 0], 9),
        (&[0xD0, 0], 2),
        (&[0xD1, 0, 0], 3),
        (&[0xD2, 0, 0, 0, 0], 5),
        (&[0xD3, 0, 0, 0, 0, 0, 0, 0, 0], 9),
    ];

    for (buf, expected_len) in cases {
        assert_eq!(
            scan_first_value(buf),
            Ok(expected_len),
            "marker {:#04x}",
            buf[0]
        );
    }

    assert_eq!(scan_first_value(&[0xCD, 0]), Err(ScanError::Truncated));
}

/// A standalone empty container is a complete first value.
#[test]
fn standalone_empty_container_is_complete_value() {
    assert_eq!(scan_first_value(&[0x90]), Ok(1));
    assert_eq!(scan_first_value(&[0x80]), Ok(1));
}
