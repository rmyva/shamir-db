//! Numeric wire oracles for `BufferConfigDto` and `BufferConfigPatch`
//! (`src/admin/types/db/buffer_config.rs`; both plain derived serde,
//! `deny_unknown_fields`, verdict `indexed`).
//!
//! Member ids follow declaration order:
//! BufferConfigDto: 0=max_bytes, 1=max_entries, 2=ttl_ms (skip when
//! `None`). The retired flush members sat at 3 and 4; those numbers are
//! `reserved` in the dictionary and refused as unknown members (both
//! numeric and named forms — see the regression tests below).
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
    }
}

// 5 bytes; recount 1: 1 header (fixmap2 — the actual serialized entry
// count; rmp-serde patches the declared 3 down for the skipped ttl id 2)
// + 2+2 entries; recount 2: 1+4=5.
const DTO_MINIMAL: &[u8] = &[0x82, 0x00, 0x00, 0x01, 0x00];

// 20 bytes; recount 1: 1 header + 10 (id0: cf+8) + 6 (id1: ce+4) + 3
// (id2: cc+1); recount 2: 1+10+6+3=20.
const DTO_FULL: &[u8] = &[
    0x83, //
    0x00, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, // max_bytes: 4294967296 (u64)
    0x01, 0xce, 0x00, 0x01, 0x00, 0x00, // max_entries: 65536 (u32)
    0x02, 0xcc, 0x80, // ttl_ms: Some(128) (u8)
];

// 7 bytes; recount 1: 1 header + 2+2+2 (ttl present, zero) entries of
// (id, pos-fixint) = 2 bytes each → 1+6=7; recount 2: 1+3*2=7.
const DTO_TTL_SOME_ZERO: &[u8] = &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00];

#[test]
fn buffer_config_dto_has_exact_numeric_bytes() {
    let full = BufferConfigDto {
        max_bytes: 4294967296,
        max_entries: 65536,
        ttl_ms: Some(128),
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

/// u64 width ladder on `ttl_ms` (id 2, `Option<u64>`, `Some` case): each
/// value with its exact MessagePack width. Byte counts asserted per
/// literal. (`usize`/`u64` note: on every supported 64-bit target
/// `usize` == `u64`, so the widths below are exact for both.)
#[test]
fn buffer_config_dto_ttl_width_ladder() {
    let ladder: [(u64, &[u8]); 10] = [
        // 7 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
        // + 2 (id2: pos-fixint 0) = 7; recount 2 (token-by-token):
        // 1 fixmap3 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
        // + 1 key 2 + 1 value 0 (pos-fixint) = 7.
        (0, &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00]), // 7
        // 7 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
        // + 2 (id2: pos-fixint 127) = 7; recount 2 (token-by-token):
        // 1 fixmap3 header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
        // + 1 key 2 + 1 value 7f (pos-fixint) = 7.
        (127, &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0x7f]), // 7
        (
            // 8 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 3 (id2: cc marker + 1 value byte) = 8; recount 2
            // (token-by-token): 1 fixmap3 header + 1 key 0 + 1 value 0
            // + 1 key 1 + 1 value 0 + 1 key 2 + 1 cc marker + 1
            // payload 80 = 8.
            128,
            &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xcc, 0x80],
        ), // 8
        (
            // 8 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 3 (id2: cc+1) = 8; recount 2 (token-by-token): 1 fixmap3
            // header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0
            // + 1 key 2 + 1 cc marker + 1 payload ff = 8.
            255,
            &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xcc, 0xff],
        ), // 8
        (
            // 9 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 4 (id2: cd marker + 2 value bytes) = 9; recount 2
            // (token-by-token): 1 fixmap3 header + 1 key 0 + 1 value 0
            // + 1 key 1 + 1 value 0 + 1 key 2 + 1 cd marker + 2 payload
            // bytes (01 00) = 9.
            256,
            &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xcd, 0x01, 0x00],
        ), // 9
        (
            // 9 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 4 (id2: cd+2) = 9; recount 2 (token-by-token): 1 fixmap3
            // header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0 + 1 key 2
            // + 1 cd marker + 2 payload bytes (ff ff) = 9.
            65535,
            &[0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xcd, 0xff, 0xff],
        ), // 9
        (
            // 11 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 6 (id2: ce marker + 4 value bytes) = 11; recount 2
            // (token-by-token): 1 fixmap3 header + 1 key 0 + 1 value 0
            // + 1 key 1 + 1 value 0 + 1 key 2 + 1 ce marker + 4 payload
            // bytes (00 01 00 00) = 11.
            65536,
            &[
                0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xce, 0x00, 0x01, 0x00, 0x00,
            ],
        ), // 11
        (
            // 11 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 6 (id2: ce+4) = 11; recount 2 (token-by-token): 1 fixmap3
            // header + 1 key 0 + 1 value 0 + 1 key 1 + 1 value 0 + 1 key 2
            // + 1 ce marker + 4 payload bytes (ff ff ff ff) = 11.
            4294967295,
            &[
                0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xce, 0xff, 0xff, 0xff, 0xff,
            ],
        ), // 11
        (
            // 15 bytes; recount 1: 1 fixmap3 header + 2 (id0) + 2 (id1)
            // + 10 (id2: cf marker + 8 value bytes) = 15; recount 2
            // (token-by-token): 1 fixmap3 header + 1 key 0 + 1 value 0
            // + 1 key 1 + 1 value 0 + 1 key 2 + 1 cf marker + 8 payload
            // bytes (00 00 00 01 00 00 00 00) = 15.
            4294967296,
            &[
                0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
                0x00,
            ],
        ), // 15
        (
            // 15 bytes; recount 1: 1+2+2+10; recount 2: same as 4294967296
            // (cf+8, all-ff payload) = 15.
            u64::MAX,
            &[
                0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff,
            ],
        ), // 15
    ];
    assert_eq!(ladder.len(), 10);
    for (value, golden) in ladder {
        let dto = BufferConfigDto {
            ttl_ms: Some(value),
            ..sample_dto()
        };
        assert_eq!(wire_encode(&dto).unwrap(), golden, "value {value}");
        assert_eq!(wire_decode::<BufferConfigDto>(golden).unwrap(), dto);
    }
    // The full boundary set is pinned; DTO_FULL pins Some(128) inside the
    // complete three-member frame.
}

// 1 byte; recount 1: fixmap0, every member `None`-skipped; recount 2: 1.
const PATCH_EMPTY: &[u8] = &[0x80];
// 3 bytes; recount 1: 1 header + id2 (nil) — explicit null → Some(None);
// recount 2: 1+2=3.
const PATCH_TTL_NULL: &[u8] = &[0x81, 0x02, 0xc0];
// 3 bytes; recount 1: 1 header + id2 (pos-fixint 127) → Some(Some(127));
// recount 2: 1+2=3.
const PATCH_TTL_127: &[u8] = &[0x81, 0x02, 0x7f];
// 10 bytes; recount 1: 1 header + 3 (id0: cc+1) + 4 (id1: cd+2) + 2 (id2);
// recount 2: 1+3+4+2=10.
const PATCH_FULL: &[u8] = &[
    0x83, //
    0x00, 0xcc, 0xff, // max_bytes: Some(255) (u8)
    0x01, 0xcd, 0x01, 0x00, // max_entries: Some(256) (u16)
    0x02, 0x00, // ttl_ms: Some(Some(0))
];

#[test]
fn buffer_config_patch_double_option_has_exact_numeric_bytes() {
    let full = BufferConfigPatch {
        max_bytes: Some(255),
        max_entries: Some(256),
        ttl_ms: Some(Some(0)),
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

/// REGRESSION (retired flush members, named form): a JSON payload carrying
/// `flush_interval_ms` or `flush_batch_size` is refused with serde's
/// unknown-field error NAMING the key (`deny_unknown_fields`). On the
/// pre-removal code both keys decoded.
#[test]
fn retired_flush_members_are_unknown_in_the_named_form() {
    let error = serde_json::from_str::<BufferConfigDto>(
        r#"{
            "max_bytes": 1,
            "max_entries": 1,
            "flush_interval_ms": 1
        }"#,
    )
    .expect_err("flush_interval_ms was removed from BufferConfigDto");
    assert!(
        error.to_string().contains("flush_interval_ms"),
        "the refusal must name the member, got {error}"
    );

    let error = serde_json::from_str::<BufferConfigDto>(
        r#"{
            "max_bytes": 1,
            "max_entries": 1,
            "flush_batch_size": 1
        }"#,
    )
    .expect_err("flush_batch_size was removed from BufferConfigDto");
    assert!(
        error.to_string().contains("flush_batch_size"),
        "the refusal must name the member, got {error}"
    );

    let error = serde_json::from_str::<BufferConfigPatch>(
        r#"{
            "flush_interval_ms": 1
        }"#,
    )
    .expect_err("flush_interval_ms was removed from BufferConfigPatch");
    assert!(
        error.to_string().contains("flush_interval_ms"),
        "the refusal must name the member, got {error}"
    );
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
    // Undeclared member id 3 (declared ids are 0..=2; the retired flush
    // members sat at 3 and 4): a COMPLETE otherwise-valid DTO_MINIMAL frame
    // (id0=0, id1=0; ttl skipped) plus the next undeclared key id3 = nil,
    // so the rejection exercises ONLY plain derived serde
    // `deny_unknown_fields` (→ Decode, rmp-serde through
    // `entry.rs:47-59`). Map header counts all 3 present entries (fixmap3).
    assert_rejected(
        &[
            0x83, //
            0x00, 0x00, //
            0x01, 0x00, //
            0x03, 0xc0, // undeclared id3 (declared ids are 0..=2)
        ],
        Expected::Decode,
    );
    // Wrong member type: max_bytes nil.
    assert_rejected(&[0x81, 0x00, 0xc0], Expected::Decode);
    // Trailing bytes after a valid minimal frame.
    assert_rejected(&[0x82, 0x00, 0x00, 0x01, 0x00, 0xff], Expected::Decode);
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
    // Undeclared member id 3 (declared ids are 0..=2; the retired flush
    // members sat at 3 and 4): BufferConfigPatch's members are ALL
    // optional, so the empty map is already a complete, otherwise-valid
    // baseline frame; appending id3 = nil means the rejection exercises
    // ONLY plain derived serde `deny_unknown_fields` (→ Decode). 3 bytes:
    // 1 fixmap1 header + 2 (id3 key + nil value).
    let error = wire_decode::<BufferConfigPatch>(&[0x81, 0x03, 0xc0]).unwrap_err();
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
