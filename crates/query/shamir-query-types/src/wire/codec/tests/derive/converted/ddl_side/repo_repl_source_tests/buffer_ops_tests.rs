//! Numeric wire oracles for `SetBufferConfigOp` and `AlterBufferConfigOp`
//! (`src/admin/types/db/buffer_config.rs`; both plain derived serde,
//! `deny_unknown_fields`, verdict `indexed`).
//!
//! Member ids follow declaration order. Both ops carry `repo` with
//! `default = "main"` but NO `skip_serializing_if`, so the encoder ALWAYS
//! emits id 1; the decoder accepts a frame without it and fills `"main"`.
//! SetBufferConfigOp: 0=set_buffer_config, 1=repo, 2=config
//! (nested `BufferConfigDto`, itself indexed — see
//! `buffer_config_tests.rs`). AlterBufferConfigOp: 0=alter_buffer_config,
//! 1=repo, 2=patch (nested `BufferConfigPatch`, indexed). The nested
//! shapes declare ids 0..=2 only: the retired flush members sat at 3 and 4
//! (dictionary `reserved`) and are refused as unknown members.

use crate::admin::{AlterBufferConfigOp, BufferConfigDto, BufferConfigPatch, SetBufferConfigOp};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn dto() -> BufferConfigDto {
    BufferConfigDto {
        max_bytes: 0,
        max_entries: 0,
        ttl_ms: None,
    }
}

// 15 bytes; recount 1: 1 header + 3 (id0: a1+1) + 6 (id1: a4+4) + 5
// (id2 = key + nested fixmap2 of 5, ttl skipped); recount 2: 1+3+6+5=15.
const SET_MINIMAL: &[u8] = &[
    0x83, //
    0x00, 0xa1, b't', // set_buffer_config: "t"
    0x01, 0xa4, b'm', b'a', b'i', b'n', // repo: "main"
    0x02, 0x82, 0x00, 0x00, 0x01, 0x00, // config (nested indexed, ttl skipped)
];

// 18 bytes; recount 1: 1 header + 3 + 6 + 8 (id2 = key + nested fixmap2
// with max_entries cd+2); recount 2: 1+3+6+8=18.
const SET_WIDE: &[u8] = &[
    0x83, //
    0x00, 0xa1, b't', //
    0x01, 0xa4, b'm', b'a', b'i', b'n', //
    0x02, 0x82, 0x00, 0x00, 0x01, 0xcd, 0xff, 0xff,
];

// 12 bytes; recount 1: 1 header + 3 (id0) + 6 (id1) + 2 (id2: fixmap0
// patch); recount 2: 1+3+6+2=12.
const ALTER_MINIMAL: &[u8] = &[
    0x83, //
    0x00, 0xa1, b't', //
    0x01, 0xa4, b'm', b'a', b'i', b'n', //
    0x02, 0x80,
];

// 14 bytes; recount 1: 1 header + 3 + 6 + 4 (id2: {2: nil} double-option
// explicit null); recount 2: 1+3+6+4=14.
const ALTER_TTL_NULL: &[u8] = &[
    0x83, //
    0x00, 0xa1, b't', //
    0x01, 0xa4, b'm', b'a', b'i', b'n', //
    0x02, 0x81, 0x02, 0xc0,
];

#[test]
fn set_and_alter_buffer_config_ops_have_exact_numeric_bytes() {
    let set = SetBufferConfigOp {
        set_buffer_config: "t".into(),
        repo: "main".into(),
        config: dto(),
    };
    assert_eq!(wire_encode(&set).unwrap(), SET_MINIMAL);
    assert_eq!(wire_decode::<SetBufferConfigOp>(SET_MINIMAL).unwrap(), set);

    let wide = SetBufferConfigOp {
        config: BufferConfigDto {
            max_entries: 65535,
            ..dto()
        },
        ..set.clone()
    };
    assert_eq!(wire_encode(&wide).unwrap(), SET_WIDE);
    assert_eq!(wire_decode::<SetBufferConfigOp>(SET_WIDE).unwrap(), wide);

    let alter = AlterBufferConfigOp {
        alter_buffer_config: "t".into(),
        repo: "main".into(),
        patch: BufferConfigPatch::default(),
    };
    assert_eq!(wire_encode(&alter).unwrap(), ALTER_MINIMAL);
    assert_eq!(
        wire_decode::<AlterBufferConfigOp>(ALTER_MINIMAL).unwrap(),
        alter
    );

    let alter_ttl = AlterBufferConfigOp {
        patch: BufferConfigPatch {
            ttl_ms: Some(None),
            ..BufferConfigPatch::default()
        },
        ..alter.clone()
    };
    assert_eq!(wire_encode(&alter_ttl).unwrap(), ALTER_TTL_NULL);
    assert_eq!(
        wire_decode::<AlterBufferConfigOp>(ALTER_TTL_NULL).unwrap(),
        alter_ttl
    );
}

/// The `repo` default is a DECODE hole (no `skip_serializing_if`): a frame
/// without id 1 decodes to `repo == "main"`, and the canonical re-encode
/// re-inserts it (so the byte equality holds against SET_MINIMAL).
#[test]
fn repo_default_fills_main_on_decode_and_canonical_reencode() {
    let without_repo: &[u8] = &[
        0x82, //
        0x00, 0xa1, b't', //
        0x02, 0x82, 0x00, 0x00, 0x01, 0x00,
    ];
    let decoded = wire_decode::<SetBufferConfigOp>(without_repo).unwrap();
    assert_eq!(decoded.repo, "main");
    assert_eq!(wire_encode(&decoded).unwrap(), SET_MINIMAL);
}

/// The SAME decode hole on `AlterBufferConfigOp` (source default is
/// `buffer_config.rs:92-94`): a frame without id 1 decodes to
/// `repo == "main"`, and the canonical re-encode re-inserts it (byte
/// equality against ALTER_MINIMAL, which includes repo).
#[test]
fn alter_buffer_config_repo_default_fills_main_on_decode_and_canonical_reencode() {
    // 6 bytes; recount 1: 1 header (fixmap2) + 3 (id0: a1+1 "t") + 2 (id2:
    // fixmap0 patch); recount 2: 1+3+2=6.
    let without_repo: &[u8] = &[
        0x82, //
        0x00, 0xa1, b't', //
        0x02, 0x80,
    ];
    assert_eq!(without_repo.len(), 6);
    let decoded = wire_decode::<AlterBufferConfigOp>(without_repo).unwrap();
    assert_eq!(decoded.repo, "main");
    assert_eq!(wire_encode(&decoded).unwrap(), ALTER_MINIMAL);
}

/// Named (`rmp_serde` named-mode) behavior of BOTH ops is untouched: the
/// named bytes decode back to an equal value and re-encode stably.
#[test]
fn set_and_alter_ops_named_forms_round_trip_unchanged() {
    let set = SetBufferConfigOp {
        set_buffer_config: "t".into(),
        repo: "main".into(),
        config: dto(),
    };
    let named = rmp_serde::to_vec_named(&set).unwrap();
    let back: SetBufferConfigOp = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, set);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);

    let alter = AlterBufferConfigOp {
        alter_buffer_config: "t".into(),
        repo: "main".into(),
        patch: BufferConfigPatch {
            ttl_ms: Some(Some(9)),
            max_entries: Some(3),
            ..BufferConfigPatch::default()
        },
    };
    let named = rmp_serde::to_vec_named(&alter).unwrap();
    let back: AlterBufferConfigOp = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, alter);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);
}

/// REGRESSION (retired flush wire numbers): the nested `config` map
/// carrying member id 3 or 4 — the removed `flush_interval_ms` /
/// `flush_batch_size` positions, now `reserved` in the dictionary — is
/// refused. Each frame is otherwise COMPLETE (all declared members
/// present, map header counting every entry), so the rejection exercises
/// ONLY plain derived serde `deny_unknown_fields` (→ Decode via
/// `entry.rs:47-59`). On the pre-removal code ids 3/4 named real members
/// and both frames decoded.
#[test]
fn retired_flush_member_ids_are_unknown_in_the_nested_config() {
    // id3; recount 1: 1 header + 3 (id0) + 6 (id1) + 9 (id2 = key + nested
    // fixmap3 {0:0, 1:0, 3:nil}); recount 2: 1+3+6+9=19.
    assert_rejected(
        &[
            0x83, //
            0x00, 0xa1, b't', //
            0x01, 0xa4, b'm', b'a', b'i', b'n', //
            0x02, 0x83, 0x00, 0x00, 0x01, 0x00, 0x03, 0xc0,
        ],
        Expected::Decode,
    );
    // id4, same shape; recount 1: 1+3+6+9; recount 2: 19.
    assert_rejected(
        &[
            0x83, //
            0x00, 0xa1, b't', //
            0x01, 0xa4, b'm', b'a', b'i', b'n', //
            0x02, 0x83, 0x00, 0x00, 0x01, 0x00, 0x04, 0xc0,
        ],
        Expected::Decode,
    );
}

/// REGRESSION (retired flush wire numbers): the same refusal for the
/// nested `patch` map of `AlterBufferConfigOp`. Omitting the defaulted
/// repo id1 is a legitimate decode hole, so `{0:"t", 2:{<id>: nil}}` is
/// otherwise valid and only the retired member id is refused.
#[test]
fn retired_flush_member_ids_are_unknown_in_the_nested_patch() {
    for id in [3u8, 4] {
        // 8 bytes; recount 1: 1 header + 3 (id0) + 4 (id2 = key + inner
        // fixmap1 with the retired id = nil); recount 2: 1+3+4=8.
        let error = wire_decode::<AlterBufferConfigOp>(&[
            0x83, //
            0x00, 0xa1, b't', //
            0x02, 0x81, id, 0xc0,
        ])
        .expect_err("the retired flush member id must refuse");
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?}"
        );
    }
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SetBufferConfigOp>(bytes).expect_err("unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn set_buffer_config_op_rejects_plain_serde_decode_classes() {
    // Undeclared member id 3 (declared ids are 0..=2): a COMPLETE
    // otherwise-valid SET_MINIMAL frame (all declared members present) plus
    // the next undeclared key id3 = nil, so the rejection exercises ONLY
    // plain derived serde `deny_unknown_fields` (→ Decode via
    // `entry.rs:47-59`). Map header counts all 4 present entries.
    assert_rejected(
        &[
            0x84, //
            0x00, 0xa1, b't', //
            0x01, 0xa4, b'm', b'a', b'i', b'n', //
            0x02, 0x82, 0x00, 0x00, 0x01, 0x00, //
            0x03, 0xc0, // undeclared id3 (declared ids are 0..=2)
        ],
        Expected::Decode,
    );
    // Wrong member type: config is a scalar string.
    assert_rejected(
        &[0x82, 0x00, 0xa1, b't', 0x02, 0xa1, b'x'],
        Expected::Decode,
    );
    // Wrong member type: config missing (config is required, no default).
    assert_rejected(
        &[0x82, 0x00, 0xa1, b't', 0x01, 0xa1, b'm'],
        Expected::Decode,
    );
    // Trailing bytes after a valid frame.
    let mut trailing = SET_MINIMAL.to_vec();
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // Scalar where a struct map is expected.
    assert_rejected(&[0x00], Expected::Decode);
    // Positional array where a struct map is expected.
    let error = wire_decode::<SetBufferConfigOp>(&[0x90]).unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    // Signed / string member identifiers.
    assert_rejected(&[0x81, 0xd0, 0x00, 0x00], Expected::InvalidIdentifier);
    assert_rejected(&[0x81, 0xa1, b'x', 0x00], Expected::InvalidIdentifier);
}

#[test]
fn alter_buffer_config_op_rejects_plain_serde_decode_classes() {
    let decode = |bytes: &[u8]| {
        let error = wire_decode::<AlterBufferConfigOp>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?}"
        );
    };
    // Undeclared member id 3: required id0 + id2 patch (empty) + undeclared
    // id3 = nil; omitting the defaulted repo id1 is a legitimate decode
    // hole (buffer_config.rs:92-94), so the frame is otherwise valid and
    // the rejection exercises only `deny_unknown_fields`. Map header counts
    // all 3 present entries.
    decode(&[0x83, 0x00, 0xa1, b't', 0x02, 0x80, 0x03, 0xc0]);
    // Wrong member type: patch is a scalar integer.
    decode(&[0x82, 0x00, 0xa1, b't', 0x02, 0x00]);
    // Trailing bytes.
    let mut trailing = ALTER_MINIMAL.to_vec();
    trailing.push(0xff);
    decode(&trailing);
    // Scalar where a struct map is expected.
    decode(&[0x00]);
    // String member identifier.
    let error = wire_decode::<AlterBufferConfigOp>(&[0x81, 0xa1, b'x', 0x00]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
}
