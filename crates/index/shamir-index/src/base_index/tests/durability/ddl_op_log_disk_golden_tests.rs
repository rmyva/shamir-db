//! Disk-mirror golden test for the DDL op-status log (RU6, item 4):
//! `DdlOpStatus` keeps its OWN disk shape — the wire change (base58 string
//! `op_id`) must not leak into `ddl_op_log` storage.
//!
//! BOTH directions go through the production fns
//! (`base_index::infra::ddl_op_log::{encode_disk_status, decode_op_status}`),
//! i.e. the exact `write_op_status` / `read_op_status` persistence path — no
//! direct encoding of `DdlOpStatus`, which after the wire change would encode
//! the base58-string wire form instead of the disk form.
//!
//! Oracle derivation: the disk record is `[0x02 version byte][postcard]`, and
//! the postcard payload is the declared disk field order
//! `{ op_id: RecordId, kind: DdlOpKind, state: DdlOpState }`. The expected
//! payload is produced by the REAL encoder (a local shadow struct with that
//! exact field order), never hand-typed hex, and the frame's version byte is
//! checked against the documented constant.
//!
//! The retired `0x01` (bincode) records are an unsupported old format: the
//! decoder refuses them by name instead of decoding them as the current shape.

use bytes::Bytes;

use crate::base_index::infra::ddl_op_log::{decode_op_status, encode_disk_status};

use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::DbError;
use shamir_types::codecs::basic::postcard;
use shamir_types::types::record_id::RecordId;

/// The disk field order of one status record. Deliberately its OWN struct: if
/// anyone reorders/changes `DiskDdlOpStatus`, this shadow stops matching and the
/// golden fails.
#[derive(serde::Serialize)]
struct DiskStatusShadow {
    op_id: RecordId,
    kind: DdlOpKind,
    state: DdlOpState,
}

#[test]
fn rv_query_types_a984dfed_ddl_op_log_disk_bytes_unchanged() {
    let op_id = RecordId::try_from_bytes(&(0x01u8..=0x10).collect::<Vec<u8>>()).unwrap();
    let status = DdlOpStatus {
        op_id,
        kind: DdlOpKind::Other,
        state: DdlOpState::InProgress,
    };

    // Production encode path — [VERSION_BYTE | postcard(DiskDdlOpStatus)].
    let bytes = encode_disk_status(&status).expect("encode_disk_status");

    let payload = postcard::to_bytes(&DiskStatusShadow {
        op_id,
        kind: status.kind.clone(),
        state: status.state.clone(),
    })
    .expect("real encoder for the expected payload");
    let mut expected = Vec::with_capacity(1 + payload.len());
    expected.push(0x02); // DDL_OP_LOG_VERSION (postcard payload)
    expected.extend_from_slice(&payload);
    assert_eq!(
        bytes.len(),
        expected.len(),
        "disk record length drifted: actual {} bytes ({:02x?}), expected {} bytes ({:02x?}), \
         first differing offset {}",
        bytes.len(),
        &bytes[..bytes.len().min(32)],
        expected.len(),
        &expected[..expected.len().min(32)],
        bytes
            .iter()
            .zip(expected.iter())
            .position(|(a, b)| a != b)
            .unwrap_or(0)
    );
    assert_eq!(
        bytes,
        expected,
        "disk bytes must be [0x02][postcard payload]; actual {:02x?}, expected {:02x?}, \
         first differing offset {}",
        bytes,
        expected,
        bytes
            .iter()
            .zip(expected.iter())
            .position(|(a, b)| a != b)
            .unwrap_or(0)
    );
    // Structural fact: the payload starts with the op_id's 16-byte length
    // varint, i.e. the disk form leads with `RecordId` (bytes), not with the
    // base58 wire string.
    assert_eq!(
        bytes[1], 16,
        "payload must lead with the 16-byte op_id length, actual {}",
        bytes[1]
    );
    assert_eq!(&bytes[2..18], op_id.as_bytes());

    // Production decode path round-trips the same bytes.
    let back = decode_op_status(&Bytes::from(bytes))
        .expect("decode_op_status")
        .expect("record present");
    assert_eq!(back.op_id, op_id);
    assert_eq!(back.kind, status.kind);
    assert!(matches!(back.state, DdlOpState::InProgress));
}

/// A record written by the previous release (the retired `0x01` version byte)
/// is an unsupported old format: the decoder refuses it with a typed
/// `DbError::Codec` naming the old format instead of mis-decoding it.
///
/// The payload is the REAL encoder's, so the case isolates the version-byte
/// dispatch: the only thing that makes these bytes an old record is the retired
/// version byte in front of them.
#[test]
fn ddl_op_log_old_bincode_record_is_refused() {
    let op_id = RecordId::try_from_bytes(&(0x01u8..=0x10).collect::<Vec<u8>>()).unwrap();
    let status = DdlOpStatus {
        op_id,
        kind: DdlOpKind::Other,
        state: DdlOpState::InProgress,
    };
    let payload = postcard::to_bytes(&DiskStatusShadow {
        op_id,
        kind: status.kind.clone(),
        state: status.state.clone(),
    })
    .expect("real encoder for the retired record's payload");
    let mut old_bytes = Vec::with_capacity(1 + payload.len());
    old_bytes.push(0x01); // DDL_OP_LOG_VERSION_BINCODE
    old_bytes.extend_from_slice(&payload);

    let err = decode_op_status(&Bytes::from(old_bytes))
        .expect_err("an old-format record must be refused");
    match err {
        DbError::Codec(message) => {
            assert!(
                message.contains("unsupported old format"),
                "refusal must name the old format, got {message}"
            );
            assert!(
                message.contains("export"),
                "refusal must tell the operator to export/import, got {message}"
            );
        }
        other => panic!("expected DbError::Codec, got {other}"),
    }
}
