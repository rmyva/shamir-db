//! Structural-scan hardening tests: truncated headers and crafted
//! containers must be refused as [`SlotScanError::Malformed`] without
//! panicking or indexing past the input.

use crate::client::subscription::{map_member, skip_value, MemberKey, SlotScanError};

#[test]
fn crafted_map_with_truncated_array_refuses_without_panic() {
    let body = [0xde, 0x00, 0x02, 0x05, 0xdc];
    assert_eq!(skip_value(&[0xdc], 1), Err(SlotScanError::Malformed));
    assert_eq!(
        map_member(&body, MemberKey::Id(5)),
        Err(SlotScanError::Malformed)
    );
}

#[test]
fn truncated_headers_are_malformed() {
    let cases: &[&[u8]] = &[
        &[0xdc],
        &[0xdc, 0x00],
        &[0xdd, 0x00, 0x00],
        &[0xdd, 0xff, 0xff, 0xff, 0xff],
        &[0xde],
        &[0xde, 0x00],
        &[0xdf, 0x00, 0x00, 0x00],
        &[0xc4],
        &[0xc5, 0xff],
        &[0xc6, 0xff, 0xff, 0xff, 0xff],
        &[0xc7, 0x05],
        &[0xc8, 0x00, 0x05],
        &[0xc9, 0xff, 0xff, 0xff, 0xff],
        &[0xd9, 0x03, b'a'],
        &[0xda, 0x00, 0x03, b'a'],
        &[0xdb, 0x00, 0x00, 0x00, 0x03, b'a'],
        &[0xd4, 0x01],
        &[0xcc],
        &[0xcd, 0x00],
        &[0xce, 0x00, 0x00],
        &[0xcf, 0x00, 0x00, 0x00],
        &[0x91, 0xdc],
        &[0x81, 0x05],
    ];
    for case in cases {
        assert_eq!(
            skip_value(case, 1),
            Err(SlotScanError::Malformed),
            "{case:?}"
        );
    }
}

#[test]
fn truncated_map_headers_are_refused() {
    let cases: &[&[u8]] = &[&[0xc0], &[0xde], &[0xde, 0x00], &[0xdf, 0x00, 0x00, 0x00]];
    for case in cases {
        assert_eq!(
            map_member(case, MemberKey::Id(0)),
            Err(SlotScanError::Malformed),
            "{case:?}"
        );
    }
}

#[test]
fn valid_control_map_member_and_span() {
    let map = [0x81, 0x05, 0x92, 0xc0, 0xc2];
    assert_eq!(skip_value(&map, 1), Ok(5));
    assert_eq!(
        map_member(&map, MemberKey::Id(5)),
        Ok(Some(&[0x92, 0xc0, 0xc2][..]))
    );
}
