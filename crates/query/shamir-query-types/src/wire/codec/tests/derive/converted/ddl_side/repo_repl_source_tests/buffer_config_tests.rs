//! Numeric wire oracles for `BufferConfigDto` and `BufferConfigPatch`
//! (`src/admin/types/db/buffer_config.rs`; both plain derived serde,
//! `deny_unknown_fields`, verdict `indexed`).
//!
//! Member ids follow declaration order:
//! BufferConfigDto: 0=max_bytes, 1=max_entries, 2=ttl_ms (skip when
//! `None`), 3=flush_interval_ms, 4=flush_batch_size.
//! BufferConfigPatch: same ids, all members skipped when the outer
//! `Option` is `None`; `ttl_ms` is the double option — absent → `None`,
//! `nil` → `Some(None)`, number → `Some(Some(v))` (the custom
//! `deserialize_double_option` wraps whatever the value decoder yields in
//! `Some`; `nil` decodes the inner `Option<u64>` to `None`).
//!
//! Integer widths (rmp): 0..127 pos-fixint (1 byte), 128..255 `cc`
//! (2), 256..65535 `cd` (3), 65536..4294967295 `ce` (5),
//! 4294967296..u64::MAX `cf` (9).

use crate::admin::{BufferConfigDto, BufferConfigPatch};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn sample_dto() -> BufferConfigDto {
    BufferConfigDto {
        max_bytes: 0,
        max_entries: 0,
        ttl_ms: None,
        flush_interval_ms: 0,
        flush_batch_size: 0,
    }
}

// 9 bytes; recount 1: 1 header (fixmap4 — the actual serialized entry
// count; rmp-serde patches the declared 5 down for the skipped ttl id 2)
// + 2+2+2+2 entries; recount 2: 1+8=9.
const DTO_MINIMAL: &[u8] = &[0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x04, 0x00];

// 33 bytes; recount 1: 1 header + 10 (id0: cf+8) + 6 (id1: ce+4) + 3
// (id2: cc+1) + 10 (id3: cf+8) + 3 (id4: cc+1); recount 2: 1+10+6+3+10+3=33.
const DTO_FULL: &[u8] = &[
    0x85, //
    0x00, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, // max_bytes: 4294967296 (u64)
    0x01, 0xce, 0x00, 0x01, 0x00, 0x00, // max_entries: 65536 (u32)
    0x02, 0xcc, 0x80, // ttl_ms: Some(128) (u8)
    0x03, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, // flush_interval_ms: u64::MAX
    0x04, 0xcc, 0xff, // flush_batch_size: 255 (u8)
];

// 11 bytes; recount 1: 1 header + 5 entries of (id, pos-fixint) = 2 bytes
// each → 1+10=11; recount 2: 1+5*2=11.
const DTO_TTL_SOME_ZERO: &[u8] = &[
    0x85, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00,
];

#[test]
fn buffer_config_dto_has_exact_numeric_bytes() {
    let full = BufferConfigDto {
        max_bytes: 4294967296,
        max_entries: 65536,
        ttl_ms: Some(128),
        flush_interval_ms: u64::MAX,
        flush_batch_size: 255,
    };
    let ttl_zero = BufferConfigDto {
        ttl_ms: Some(0),
        ..sample_dto()
    };
    let cases = [
        (sample_dto(), DTO_MINIMAL),
        (full, DTO_FULL),
        (ttl_zero, DTO_TTL_SOME_ZERO),
    ];
    assert_eq!(cases.len(), 3);
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{golden:02x?}");
        assert_eq!(wire_decode::<BufferConfigDto>(golden).unwrap(), value);
    }
}

/// u64 width ladder on `flush_interval_ms` (id 3): each value with its
/// exact MessagePack width. Byte counts asserted per literal.
/// (`usize`/`u64` note: on every supported 64-bit target `usize` == `u64`,
/// so the widths below are exact for both.)
#[test]
fn buffer_config_dto_flush_interval_width_ladder() {
    let ladder: [(u64, &[u8]); 9] = [
        // 9 bytes; recount 1: 1 fixmap4 header + 2 (id0 key+value) + 2 (id1)
        // + 2 (id3: pos-fixint 0) + 2 (id4) = 9; recount 2 (token-by-token):
        // 1 fixmap4 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
        // + 1 key 3 + 1 value 0 (pos-fixint) + 1 key 4 + 1 value 0 = 9.
        (0, &[0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x04, 0x00]), // 9
        // 9 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
        // + 2 (id3: pos-fixint 127) + 2 (id4) = 9; recount 2 (token-by-token):
        // 1 fixmap4 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
        // + 1 key 3 + 1 value 7f (pos-fixint) + 1 key 4 + 1 value 0 = 9.
        (127, &[0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0x7f, 0x04, 0x00]), // 9
        (
            // 10 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 3 (id3: cc marker + 1 value byte) + 2 (id4) = 10;
            // recount 2 (token-by-token): 1 fixmap4 header + 1 key 0 + 1
            // value 0 + 1 key 1 + 1 value 0 + 1 key 3 + 1 cc marker + 1
            // payload 80 + 1 key 4 + 1 value 0 = 10.
            128,
            &[0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xcc, 0x80, 0x04, 0x00],
        ), // 10
        (
            // 10 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 3 (id3: cc+1) + 2 (id4) = 10; recount 2 (token-by-token):
            // 1 fixmap4 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
            // + 1 key 3 + 1 cc marker + 1 payload ff + 1 key 4 + 1 value 0
            // = 10.
            255,
            &[0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xcc, 0xff, 0x04, 0x00],
        ), // 10
        (
            // 11 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 4 (id3: cd marker + 2 value bytes) + 2 (id4) = 11;
            // recount 2 (token-by-token): 1 fixmap4 header + 1 key 0 + 1
            // value 0 + 1 key 1 + 1 value 0 + 1 key 3 + 1 cd marker + 2
            // payload bytes (01 00) + 1 key 4 + 1 value 0 = 11.
            256,
            &[
                0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xcd, 0x01, 0x00, 0x04, 0x00,
            ],
        ), // 11
        (
            // 11 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 4 (id3: cd+2) + 2 (id4) = 11; recount 2 (token-by-token):
            // 1 fixmap4 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
            // + 1 key 3 + 1 cd marker + 2 payload bytes (ff ff) + 1 key 4
            // + 1 value 0 = 11.
            65535,
            &[
                0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xcd, 0xff, 0xff, 0x04, 0x00,
            ],
        ), // 11
        (
            // 13 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 6 (id3: ce marker + 4 value bytes) + 2 (id4) = 13;
            // recount 2 (token-by-token): 1 fixmap4 header + 1 key 0 + 1
            // value 0 + 1 key 1 + 1 value 0 + 1 key 3 + 1 ce marker + 4
            // payload bytes (00 01 00 00) + 1 key 4 + 1 value 0 = 13.
            65536,
            &[
                0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xce, 0x00, 0x01, 0x00, 0x00, 0x04, 0x00,
            ],
        ), // 13
        (
            // 13 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 6 (id3: ce+4) + 2 (id4) = 13; recount 2 (token-by-token):
            // 1 fixmap4 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
            // + 1 key 3 + 1 ce marker + 4 payload bytes (ff ff ff ff)
            // + 1 key 4 + 1 value 0 = 13.
            4294967295,
            &[
                0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xce, 0xff, 0xff, 0xff, 0xff, 0x04, 0x00,
            ],
        ), // 13
        (
            // 17 bytes; recount 1: 1 fixmap4 header + 2 (id0) + 2 (id1)
            // + 10 (id3: cf marker + 8 value bytes) + 2 (id4) = 17;
            // recount 2 (token-by-token): 1 fixmap4 header + 1 key 0 + 1
            // value 0 + 1 key 1 + 1 value 0 + 1 key 3 + 1 cf marker + 8
            // payload bytes (00 00 00 01 00 00 00 00) + 1 key 4 + 1 value 0
            // = 17.
            4294967296,
            &[
                0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
                0x00, 0x04, 0x00,
            ],
        ), // 17
    ];
    for (value, golden) in ladder {
        let dto = BufferConfigDto {
            flush_interval_ms: value,
            ..sample_dto()
        };
        assert_eq!(wire_encode(&dto).unwrap(), golden, "value {value}");
        assert_eq!(wire_decode::<BufferConfigDto>(golden).unwrap(), dto);
    }
    // u64::MAX already pinned at id 3 by DTO_FULL.
}

// 1 byte; recount 1: fixmap0, every member `None`-skipped; recount 2: 1.
const PATCH_EMPTY: &[u8] = &[0x80];
// 3 bytes; recount 1: 1 header + id2 (nil) — explicit null → Some(None);
// recount 2: 1+2=3.
const PATCH_TTL_NULL: &[u8] = &[0x81, 0x02, 0xc0];
// 3 bytes; recount 1: 1 header + id2 (pos-fixint 127) → Some(Some(127));
// recount 2: 1+2=3.
const PATCH_TTL_127: &[u8] = &[0x81, 0x02, 0x7f];
// 24 bytes; recount 1: 1 header + 3 (id0: cc+1) + 4 (id1: cd+2) + 2 (id2)
// + 4 (id3: cd+2) + 10 (id4: cf+8); recount 2: 1+3+4+2+4+10=24.
const PATCH_FULL: &[u8] = &[
    0x85, //
    0x00, 0xcc, 0xff, // max_bytes: Some(255) (u8)
    0x01, 0xcd, 0x01, 0x00, // max_entries: Some(256) (u16)
    0x02, 0x00, // ttl_ms: Some(Some(0))
    0x03, 0xcd, 0xff, 0xff, // flush_interval_ms: Some(65535) (u16)
    0x04, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x00, // flush_batch_size: Some(4294967296)
];

#[test]
fn buffer_config_patch_double_option_has_exact_numeric_bytes() {
    let full = BufferConfigPatch {
        max_bytes: Some(255),
        max_entries: Some(256),
        ttl_ms: Some(Some(0)),
        flush_interval_ms: Some(65535),
        flush_batch_size: Some(4294967296),
    };
    let cases: [(BufferConfigPatch, &[u8]); 4] = [
        (BufferConfigPatch::default(), PATCH_EMPTY),
        (
            BufferConfigPatch {
                ttl_ms: Some(None),
                ..BufferConfigPatch::default()
            },
            PATCH_TTL_NULL,
        ),
        (
            BufferConfigPatch {
                ttl_ms: Some(Some(127)),
                ..BufferConfigPatch::default()
            },
            PATCH_TTL_127,
        ),
        (full, PATCH_FULL),
    ];
    assert_eq!(cases.len(), 4);
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{golden:02x?}");
        assert_eq!(wire_decode::<BufferConfigPatch>(golden).unwrap(), value);
    }
    // All three double-option cases: absent (PATCH_EMPTY), explicit null
    // (PATCH_TTL_NULL → Some(None)), value (PATCH_TTL_127 → Some(Some(127))).
    assert_eq!(
        wire_decode::<BufferConfigPatch>(PATCH_TTL_NULL)
            .unwrap()
            .ttl_ms,
        Some(None)
    );
    assert_eq!(
        wire_decode::<BufferConfigPatch>(PATCH_TTL_127)
            .unwrap()
            .ttl_ms,
        Some(Some(127))
    );
    assert_eq!(
        wire_decode::<BufferConfigPatch>(PATCH_EMPTY)
            .unwrap()
            .ttl_ms,
        None
    );
}

/// u64 width ladder on the patch's `max_bytes` (`Option<usize>`, id 0;
/// on every supported 64-bit target `usize` == `u64`, so these widths are
/// exact). Each frame is the single-entry map `{0: v}`. Every literal
/// carries its byte count and two independent recounts.
#[test]
fn buffer_config_patch_max_bytes_width_ladder() {
    let ladder: [(usize, &[u8]); 10] = [
        // 3 bytes; recount 1: 1 header + 1 id + 1 pos-fixint; recount 2: 1+2=3.
        (0, &[0x81, 0x00, 0x00]),
        // 3 bytes; recount 1: 1 header + 1 id + 1 pos-fixint; recount 2: 1+2=3.
        (127, &[0x81, 0x00, 0x7f]),
        // 4 bytes; recount 1: 1 header + 1 id + 1 cc marker + 1 value;
        // recount 2: 1+3=4.
        (128, &[0x81, 0x00, 0xcc, 0x80]),
        // 4 bytes; recount 1: 1+1+1+1; recount 2: 1+3=4.
        (255, &[0x81, 0x00, 0xcc, 0xff]),
        // 5 bytes; recount 1: 1 header + 1 id + 1 cd marker + 2 value;
        // recount 2: 1+4=5.
        (256, &[0x81, 0x00, 0xcd, 0x01, 0x00]),
        // 5 bytes; recount 1: 1+1+1+2; recount 2: 1+4=5.
        (65535, &[0x81, 0x00, 0xcd, 0xff, 0xff]),
        // 7 bytes; recount 1: 1 header + 1 id + 1 ce marker + 4 value;
        // recount 2: 1+6=7.
        (65536, &[0x81, 0x00, 0xce, 0x00, 0x01, 0x00, 0x00]),
        // 7 bytes; recount 1: 1+1+1+4; recount 2: 1+6=7.
        (4294967295, &[0x81, 0x00, 0xce, 0xff, 0xff, 0xff, 0xff]),
        // 11 bytes; recount 1: 1 header + 1 id + 1 cf marker + 8 value;
        // recount 2: 1+10=11.
        (
            4294967296,
            &[
                0x81, 0x00, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        // 11 bytes; recount 1: 1+1+1+8; recount 2: 1+10=11.
        (
            u64::MAX as usize,
            &[
                0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ],
        ),
    ];
    assert_eq!(ladder.len(), 10);
    for (value, golden) in ladder {
        let patch = BufferConfigPatch {
            max_bytes: Some(value),
            ..BufferConfigPatch::default()
        };
        assert_eq!(wire_encode(&patch).unwrap(), golden, "value {value}");
        assert_eq!(wire_decode::<BufferConfigPatch>(golden).unwrap(), patch);
    }
}

#[test]
fn buffer_config_named_forms_round_trip_unchanged() {
    let dto = sample_dto();
    let named = rmp_serde::to_vec_named(&dto).unwrap();
    let back: BufferConfigDto = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, dto);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);

    let patch = BufferConfigPatch {
        ttl_ms: Some(None),
        max_bytes: Some(1),
        ..BufferConfigPatch::default()
    };
    let named = rmp_serde::to_vec_named(&patch).unwrap();
    let back: BufferConfigPatch = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, patch);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<BufferConfigDto>(bytes).expect_err("unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn buffer_config_dto_rejects_plain_serde_decode_classes() {
    // Undeclared member id 5 (declared ids are 0..=4): a COMPLETE
    // otherwise-valid DTO_MINIMAL frame (id0=0, id1=0, id3=0, id4=0; ttl
    // skipped) plus the next undeclared key id5 = nil, so the rejection
    // exercises ONLY plain derived serde `deny_unknown_fields` (→ Decode,
    // rmp-serde through `entry.rs:47-59`). Map header counts all 5 present
    // entries (fixmap5).
    assert_rejected(
        &[
            0x85, //
            0x00, 0x00, //
            0x01, 0x00, //
            0x03, 0x00, //
            0x04, 0x00, //
            0x05, 0xc0, // undeclared id5 (declared ids are 0..=4)
        ],
        Expected::Decode,
    );
    // Wrong member type: max_bytes nil.
    assert_rejected(&[0x81, 0x00, 0xc0], Expected::Decode);
    // Trailing bytes after a valid minimal frame.
    assert_rejected(
        &[0x84, 0x00, 0x00, 0x01, 0x00, 0x03, 0x00, 0x04, 0x00, 0xff],
        Expected::Decode,
    );
    // Scalar where a struct map is expected.
    assert_rejected(&[0x00], Expected::Decode);
    // Positional array where a struct map is expected.
    let error = wire_decode::<BufferConfigDto>(&[0x90]).unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    // Signed member identifier.
    assert_rejected(&[0x81, 0xd0, 0x00, 0x00], Expected::InvalidIdentifier);
    // String member identifier.
    assert_rejected(&[0x81, 0xa1, b'x', 0x00], Expected::InvalidIdentifier);
}

#[test]
fn buffer_config_patch_rejects_plain_serde_decode_classes() {
    // Undeclared member id 5 (declared ids are 0..=4): BufferConfigPatch's
    // members are ALL optional, so the empty map is already a complete,
    // otherwise-valid baseline frame; appending id5 = nil means the
    // rejection exercises ONLY plain derived serde `deny_unknown_fields`
    // (→ Decode). 3 bytes: 1 fixmap1 header + 2 (id5 key + nil value).
    let error = wire_decode::<BufferConfigPatch>(&[0x81, 0x05, 0xc0]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    // ttl_ms inner wrong type: a string where u64 is expected.
    let error = wire_decode::<BufferConfigPatch>(&[0x81, 0x02, 0xa1, b'x']).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    let error = wire_decode::<BufferConfigPatch>(&[0x80, 0xff]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    let error = wire_decode::<BufferConfigPatch>(&[0x00]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    let error = wire_decode::<BufferConfigPatch>(&[0x81, 0xa1, b'x', 0x00]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
}
