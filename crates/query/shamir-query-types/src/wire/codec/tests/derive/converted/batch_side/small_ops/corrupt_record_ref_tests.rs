use shamir_types::types::record_id::RecordId;

use crate::read::CorruptRecordRef;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

// Field ids: 0 table, 1 id (custom `with` adapter: base58 STRING on the wire
// via `RecordId::to_string`, NOT the 16-byte bin form — see
// read/core/query_result.rs:89-110 `id_as_base58_string`).
// The all-zero id encodes as one '1' per leading zero byte (base58btc).
// 26 bytes; recount 1: 1 header + 1 key + 6 (a5 users) + 1 key + 17 (b0 + 16 chars);
// recount 2: 26 tokens counted from the literal.
const ZERO_ID: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1',
    b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1',
];
// The 4-zero-prefix id 00000000 616263 00*9. Its base58 text is
// "11112qb7QVGhe5DExwxrj" (21 chars: one '1' per leading zero byte, then the
// base-58 digits of 0x616263 * 256^9). Computed twice independently: (1)
// long division of the big integer by 58 collecting remainders low to high —
// digits reversed read "2qb7QVGhe5DExwxrj"; (2) Horner evaluation
// n = n*256 + b then repeated n % 58 / n / 58 — the same digit string. The
// final digit is 'j' (N % 58 = 42 = 'j' in the base58btc alphabet at
// shamir-types/src/types/basic/base.rs:6), reached through the Display path
// RecordId::fmt -> base::encode (record_id.rs Display impl, called by
// serializer.collect_str in the adapter at query_result.rs:109-113).
// 31 bytes; recount 1: 1 header + 1 key + 6 (a5 users) + 1 key + 22 (b5 +
// 21 chars); recount 2: 31 tokens counted from the literal below.
const PREFIXED_ID: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xb5, b'1', b'1', b'1', b'1', b'2', b'q',
    b'b', b'7', b'Q', b'V', b'G', b'h', b'e', b'5', b'D', b'E', b'x', b'w', b'x', b'r', b'j',
];

#[test]
fn corrupt_record_ref_exact_bytes_round_trip_and_plain_serde() {
    let zero = CorruptRecordRef {
        table: "users".into(),
        id: RecordId([0u8; 16]),
    };
    let prefixed = CorruptRecordRef {
        table: "users".into(),
        id: RecordId([0, 0, 0, 0, b'a', b'b', b'c', 0, 0, 0, 0, 0, 0, 0, 0, 0]),
    };
    for (value, golden) in [(&zero, ZERO_ID), (&prefixed, PREFIXED_ID)] {
        assert_eq!(wire_encode(value).unwrap(), golden);
        assert_eq!(wire_decode::<CorruptRecordRef>(golden).unwrap(), *value);
        let named = rmp_serde::to_vec_named(value).unwrap();
        // Same named shape: the custom adapter applies to both forms.
        assert_eq!(
            rmp_serde::from_slice::<CorruptRecordRef>(&named).unwrap(),
            *value
        );
        assert_eq!(
            rmp_serde::to_vec_named(&rmp_serde::from_slice::<CorruptRecordRef>(&named).unwrap())
                .unwrap(),
            named
        );
    }
    // No deny_unknown_fields: an unknown member is IGNORED on decode.
    // 28 bytes; recount 1: 10 (map header + key0 + a5 users + key1 + b0
    // length marker) + 16 chars + 1 unknown key + 1 value = 28; recount 2:
    // 28 tokens counted from the literal.
    let unknown_member = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xb0, b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0x05, 0x00,
    ][..];
    assert_eq!(
        wire_decode::<CorruptRecordRef>(unknown_member).unwrap(),
        zero
    );
}

#[test]
fn corrupt_record_ref_reject_frames_derive_their_classes_from_the_real_paths() {
    fn reject(bytes: &[u8], expected: Expected) {
        let error = wire_decode::<CorruptRecordRef>(bytes).expect_err("invalid frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    // Wrong member type: 16-byte bin where the base58 string is expected
    // (the adapter deserializes a String first) -> Decode.
    reject(
        &[
            0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xc4, 0x10, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        Expected::Decode,
    );
    // A base58 string that does not decode back to 16 bytes -> Decode
    // (RecordId::from_str -> decode16 InvalidLength).
    reject(
        &[
            0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa1, b'z',
        ],
        Expected::Decode,
    );
    // Trailing bytes after the full frame -> Decode.
    reject(&[ZERO_ID, &[0xff][..]].concat(), Expected::Decode);
    // Scalar where a struct map is expected -> Decode.
    reject(&[0x01], Expected::Decode);
    // Positional array -> PositionalStruct.
    let error = wire_decode::<CorruptRecordRef>(&[0x92, 0xa1, b'u', 0xa1, b'1'])
        .expect_err("positional decoded");
    assert!(matches!(error, StrictIdsError::PositionalStruct));
}

// Derive anchors: CorruptRecordRef declaration and the id_as_base58_string
// adapter are read/core/query_result.rs:81-110; indexed struct keys via
// wire/codec/indexed_keys.rs:74-97; base58btc alphabet is
// shamir-types/src/types/basic/base.rs:6.
