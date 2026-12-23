use crate::read::At;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AtTwin {
    Version(u64),
    Timestamp(u64),
}

// At's declaration-indexed newtype variants are one-entry maps: {0: u64} and {1: u64}.
// Each literal has its byte count and independent structural and token-by-token recounts.
// 3 bytes; recount 1: map/id prefix (2) + fixint (1); recount 2: 1 map header + 1 id + 1 value.
const VERSION_0: &[u8] = &[0x81, 0x00, 0x00];
// 3 bytes; recount 1: map/id prefix (2) + fixint (1); recount 2: 1 map header + 1 id + 1 value.
const VERSION_127: &[u8] = &[0x81, 0x00, 0x7f];
// 4 bytes; recount 1: map/id prefix (2) + uint8 (2); recount 2: 1 map header + 1 id + 2 value bytes.
const VERSION_128: &[u8] = &[0x81, 0x00, 0xcc, 0x80];
// 4 bytes; recount 1: map/id prefix (2) + uint8 (2); recount 2: 1 map header + 1 id + 2 value bytes.
const VERSION_255: &[u8] = &[0x81, 0x00, 0xcc, 0xff];
// 5 bytes; recount 1: map/id prefix (2) + uint16 (3); recount 2: 1 map header + 1 id + 3 value bytes.
const VERSION_256: &[u8] = &[0x81, 0x00, 0xcd, 0x01, 0x00];
// 5 bytes; recount 1: map/id prefix (2) + uint16 (3); recount 2: 1 map header + 1 id + 3 value bytes.
const VERSION_65535: &[u8] = &[0x81, 0x00, 0xcd, 0xff, 0xff];
// 7 bytes; recount 1: map/id prefix (2) + uint32 (5); recount 2: 1 map header + 1 id + 5 value bytes.
const VERSION_65536: &[u8] = &[0x81, 0x00, 0xce, 0x00, 0x01, 0x00, 0x00];
// 7 bytes; recount 1: map/id prefix (2) + uint32 (5); recount 2: 1 map header + 1 id + 5 value bytes.
const VERSION_U32_MAX: &[u8] = &[0x81, 0x00, 0xce, 0xff, 0xff, 0xff, 0xff];
// 11 bytes; recount 1: map/id prefix (2) + uint64 (9); recount 2: 1 map header + 1 id + 9 value bytes.
const VERSION_U32_PLUS_ONE: &[u8] = &[
    0x81, 0x00, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
];
// 11 bytes; recount 1: map/id prefix (2) + uint64 (9); recount 2: 1 map header + 1 id + 9 value bytes.
const VERSION_U64_MAX: &[u8] = &[
    0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

// 3 bytes; recount 1: map/id prefix (2) + fixint (1); recount 2: 1 map header + 1 id + 1 value.
const TIMESTAMP_0: &[u8] = &[0x81, 0x01, 0x00];
// 3 bytes; recount 1: map/id prefix (2) + fixint (1); recount 2: 1 map header + 1 id + 1 value.
const TIMESTAMP_127: &[u8] = &[0x81, 0x01, 0x7f];
// 4 bytes; recount 1: map/id prefix (2) + uint8 (2); recount 2: 1 map header + 1 id + 2 value bytes.
const TIMESTAMP_128: &[u8] = &[0x81, 0x01, 0xcc, 0x80];
// 4 bytes; recount 1: map/id prefix (2) + uint8 (2); recount 2: 1 map header + 1 id + 2 value bytes.
const TIMESTAMP_255: &[u8] = &[0x81, 0x01, 0xcc, 0xff];
// 5 bytes; recount 1: map/id prefix (2) + uint16 (3); recount 2: 1 map header + 1 id + 3 value bytes.
const TIMESTAMP_256: &[u8] = &[0x81, 0x01, 0xcd, 0x01, 0x00];
// 5 bytes; recount 1: map/id prefix (2) + uint16 (3); recount 2: 1 map header + 1 id + 3 value bytes.
const TIMESTAMP_65535: &[u8] = &[0x81, 0x01, 0xcd, 0xff, 0xff];
// 7 bytes; recount 1: map/id prefix (2) + uint32 (5); recount 2: 1 map header + 1 id + 5 value bytes.
const TIMESTAMP_65536: &[u8] = &[0x81, 0x01, 0xce, 0x00, 0x01, 0x00, 0x00];
// 7 bytes; recount 1: map/id prefix (2) + uint32 (5); recount 2: 1 map header + 1 id + 5 value bytes.
const TIMESTAMP_U32_MAX: &[u8] = &[0x81, 0x01, 0xce, 0xff, 0xff, 0xff, 0xff];
// 11 bytes; recount 1: map/id prefix (2) + uint64 (9); recount 2: 1 map header + 1 id + 9 value bytes.
const TIMESTAMP_U32_PLUS_ONE: &[u8] = &[
    0x81, 0x01, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
];
// 11 bytes; recount 1: map/id prefix (2) + uint64 (9); recount 2: 1 map header + 1 id + 9 value bytes.
const TIMESTAMP_U64_MAX: &[u8] = &[
    0x81, 0x01, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

fn assert_oracle(value: At, twin: AtTwin, golden: &[u8]) {
    assert_eq!(wire_encode(&value).unwrap(), golden);
    assert_eq!(wire_decode::<At>(golden).unwrap(), value);

    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<At>(&named).unwrap(), value);
    let twin_decoded = rmp_serde::from_slice::<AtTwin>(&named).unwrap();
    assert_eq!(twin_decoded, twin);
    assert_eq!(rmp_serde::to_vec_named(&twin_decoded).unwrap(), named);
}

#[test]
fn both_at_variants_have_exact_u64_boundary_bytes_and_unchanged_named_serde() {
    let boundaries = [
        0,
        127,
        128,
        255,
        256,
        65_535,
        65_536,
        4_294_967_295,
        4_294_967_296,
        u64::MAX,
    ];
    let version_bytes = [
        VERSION_0,
        VERSION_127,
        VERSION_128,
        VERSION_255,
        VERSION_256,
        VERSION_65535,
        VERSION_65536,
        VERSION_U32_MAX,
        VERSION_U32_PLUS_ONE,
        VERSION_U64_MAX,
    ];
    let timestamp_bytes = [
        TIMESTAMP_0,
        TIMESTAMP_127,
        TIMESTAMP_128,
        TIMESTAMP_255,
        TIMESTAMP_256,
        TIMESTAMP_65535,
        TIMESTAMP_65536,
        TIMESTAMP_U32_MAX,
        TIMESTAMP_U32_PLUS_ONE,
        TIMESTAMP_U64_MAX,
    ];
    for (value, golden) in boundaries.into_iter().zip(version_bytes) {
        assert_oracle(At::Version(value), AtTwin::Version(value), golden);
    }
    let timestamp_boundaries = [
        0,
        127,
        128,
        255,
        256,
        65_535,
        65_536,
        4_294_967_295,
        4_294_967_296,
        u64::MAX,
    ];
    for (value, golden) in timestamp_boundaries.into_iter().zip(timestamp_bytes) {
        assert_oracle(At::Timestamp(value), AtTwin::Timestamp(value), golden);
    }
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<At>(bytes).expect_err("invalid At frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn at_rejects_plain_serde_indexed_decode_failures() {
    // StrictIds rejects non-unsigned variant identifiers at the enum identifier boundary.
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    // Plain Serde reports unknown unsigned indices and invalid payload members as decode failures.
    assert_error(&[0x81, 0x02, 0xc0], Expected::Decode);
    assert_error(&[0x81, 0x00, 0xa1, b'x'], Expected::Decode);
}

// Derive anchors: At's declaration/rename is read/clause/temporal.rs:12-18;
// numeric serde variant encoding is implemented by wire/codec/indexed_keys.rs:289-306.
