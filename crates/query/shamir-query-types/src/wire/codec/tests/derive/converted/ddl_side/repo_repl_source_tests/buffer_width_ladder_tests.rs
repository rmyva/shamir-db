//! Integer-width ladders for the buffer-config op family (R-O1 part c):
//! SetBufferConfigOp through the NESTED `BufferConfigDto.max_bytes` and
//! AlterBufferConfigOp through the patch u64 `ttl_ms` inner value
//! (`Option<Option<u64>>`, patch id 2, `Some(Some(v))`). The full boundary
//! set 0/127/128/255/256/65535/65536/4294967295/4294967296/u64::MAX is
//! pinned with exact MessagePack widths (pos-fixint 1 byte; `cc` 2; `cd` 3;
//! `ce` 5; `cf` 9). `usize` fields are exact on every supported 64-bit
//! target where `usize` == `u64`. Derive rules: declaration-order ids via
//! `wire/codec/indexed_keys.rs`; `repo` (no `skip_serializing_if`) is
//! always emitted at id 1. The nested shapes declare ids 0..=2 only: the
//! retired flush members sat at 3 and 4 (dictionary `reserved`).

use crate::admin::{AlterBufferConfigOp, BufferConfigDto, BufferConfigPatch, SetBufferConfigOp};
use crate::wire::codec::{wire_decode, wire_encode};

fn dto() -> BufferConfigDto {
    BufferConfigDto {
        max_bytes: 0,
        max_entries: 0,
        ttl_ms: None,
    }
}

/// Integer-width ladder through SetBufferConfigOp on the NESTED
/// `BufferConfigDto.max_bytes` (id 0; on 64-bit targets `usize` == `u64`).
/// Frame shape `{0:"t", 1:"main", 2:{0:v, 1:0}}`. Every literal carries its
/// byte count and two independent recounts.
#[test]
fn set_buffer_config_op_nested_max_bytes_width_ladder() {
    let ladder: [(usize, &[u8]); 10] = [
        // 16 bytes; recount 1: 1 outer header + 3 (id0) + 6 (id1) + 6 (id2
        // = key + nested fixmap2 with max_bytes pos-fixint); recount 2:
        // 1+3+6+ (1+5) = 16.
        (
            0,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0x00,
                0x01, 0x00,
            ],
        ),
        // 16 bytes; recount 1: 1+3+6+ (1+5); recount 2: 1+3+6+6 = 16.
        (
            127,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0x7f,
                0x01, 0x00,
            ],
        ),
        // 17 bytes; recount 1: 1+3+6+ (1 + 5+1); recount 2: 1+3+6+7 = 17
        // (nested value width cc+1).
        (
            128,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xcc,
                0x80, 0x01, 0x00,
            ],
        ),
        // 17 bytes; recount 1: 1+3+6+7; recount 2: same as 128 (cc+1).
        (
            255,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xcc,
                0xff, 0x01, 0x00,
            ],
        ),
        // 18 bytes; recount 1: 1+3+6+ (1 + 5+2); recount 2: 1+3+6+8 = 18
        // (nested value width cd+2).
        (
            256,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xcd,
                0x01, 0x00, 0x01, 0x00,
            ],
        ),
        // 18 bytes; recount 1: 1+3+6+8; recount 2: same as 256 (cd+2).
        (
            65535,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xcd,
                0xff, 0xff, 0x01, 0x00,
            ],
        ),
        // 20 bytes; recount 1: 1+3+6+ (1 + 5+4); recount 2: 1+3+6+10 = 20
        // (nested value width ce+4).
        (
            65536,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xce,
                0x00, 0x01, 0x00, 0x00, 0x01, 0x00,
            ],
        ),
        // 20 bytes; recount 1: 1+3+6+10; recount 2: same as 65536 (ce+4).
        (
            4294967295,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xce,
                0xff, 0xff, 0xff, 0xff, 0x01, 0x00,
            ],
        ),
        // 24 bytes; recount 1: 1+3+6+ (1 + 5+8); recount 2: 1+3+6+14 = 24
        // (nested value width cf+8).
        (
            4294967296,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xcf,
                0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
            ],
        ),
        // 24 bytes; recount 1: 1+3+6+14; recount 2: same as 4294967296 (cf+8).
        (
            u64::MAX as usize,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x82, 0x00, 0xcf,
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00,
            ],
        ),
    ];
    assert_eq!(ladder.len(), 10);
    for (value, golden) in ladder {
        let op = SetBufferConfigOp {
            set_buffer_config: "t".into(),
            repo: "main".into(),
            config: BufferConfigDto {
                max_bytes: value,
                ..dto()
            },
        };
        assert_eq!(wire_encode(&op).unwrap(), golden, "value {value}");
        assert_eq!(wire_decode::<SetBufferConfigOp>(golden).unwrap(), op);
    }
}

/// u64 width ladder through AlterBufferConfigOp on the patch's `ttl_ms`
/// inner value (`Option<Option<u64>>`, patch id 2, encoded
/// `Some(Some(v))`). Frame shape `{0:"t", 1:"main", 2:{2:v}}`. Every
/// literal carries its byte count and two independent recounts.
#[test]
fn alter_buffer_config_op_patch_ttl_width_ladder() {
    let ladder: [(u64, &[u8]); 10] = [
        // 14 bytes; recount 1: 1 outer header + 3 (id0) + 6 (id1) + 4 (id2
        // = key + inner fixmap1 + patch id 2 + pos-fixint); recount 2:
        // 1+3+6+ (1+1+1+1) = 14.
        (
            0,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0x00,
            ],
        ),
        // 14 bytes; recount 1: 1+3+6+4; recount 2: 1+3+6+4 = 14.
        (
            127,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0x7f,
            ],
        ),
        // 15 bytes; recount 1: 1+3+6+ (1+1+1+2); recount 2: 1+3+6+5 = 15.
        (
            128,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xcc,
                0x80,
            ],
        ),
        // 15 bytes; recount 1: 1+3+6+5; recount 2: same as 128 (cc+1).
        (
            255,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xcc,
                0xff,
            ],
        ),
        // 16 bytes; recount 1: 1+3+6+ (1+1+1+3); recount 2: 1+3+6+6 = 16.
        (
            256,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xcd,
                0x01, 0x00,
            ],
        ),
        // 16 bytes; recount 1: 1+3+6+6; recount 2: same as 256 (cd+2).
        (
            65535,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xcd,
                0xff, 0xff,
            ],
        ),
        // 18 bytes; recount 1: 1+3+6+ (1+1+1+5); recount 2: 1+3+6+8 = 18.
        (
            65536,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xce,
                0x00, 0x01, 0x00, 0x00,
            ],
        ),
        // 18 bytes; recount 1: 1+3+6+8; recount 2: same as 65536 (ce+4).
        (
            4294967295,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xce,
                0xff, 0xff, 0xff, 0xff,
            ],
        ),
        // 22 bytes; recount 1: 1+3+6+ (1+1+1+9); recount 2: 1+3+6+12 = 22.
        (
            4294967296,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xcf,
                0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        // 22 bytes; recount 1: 1+3+6+12; recount 2: same as 4294967296 (cf+8).
        (
            u64::MAX,
            &[
                0x83, 0x00, 0xa1, b't', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81, 0x02, 0xcf,
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ],
        ),
    ];
    assert_eq!(ladder.len(), 10);
    for (value, golden) in ladder {
        let op = AlterBufferConfigOp {
            alter_buffer_config: "t".into(),
            repo: "main".into(),
            patch: BufferConfigPatch {
                ttl_ms: Some(Some(value)),
                ..BufferConfigPatch::default()
            },
        };
        assert_eq!(wire_encode(&op).unwrap(), golden, "value {value}");
        assert_eq!(wire_decode::<AlterBufferConfigOp>(golden).unwrap(), op);
    }
}
