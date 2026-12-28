//! Drift-proof oracles for `ExportStatusReceipt` (plain struct, field ids
//! 0-6; the `skip_serializing_if` optionals keep ids 5 and 6 when absent).

use crate::admin::types::migration_ops::{ExportFailure, ExportPhase, ExportStatusReceipt};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

// Ids 0-4 present, ids 5 and 6 skipped (None): map len 5.
const ABSENT_NUMERIC: &[u8] = &[
    0x85, 0x00, 0xa4, b'i', b'd', b'-', b'1', 0x01, 0x01, 0x02, 0x03, 0x03, 0x04, 0x04, 0x05,
];
const ABSENT_NAMED: &[u8] = &[
    0x85, 0xa9, b'e', b'x', b'p', b'o', b'r', b't', b'_', b'i', b'd', 0xa4, b'i', b'd', b'-', b'1',
    0xa5, b'p', b'h', b'a', b's', b'e', 0xa9, b'e', b'x', b'p', b'o', b'r', b't', b'i', b'n', b'g',
    0xa8, b's', b'e', b'c', b't', b'i', b'o', b'n', b's', 0x03, 0xa5, b'i', b't', b'e', b'm', b's',
    0x04, 0xa5, b'b', b'y', b't', b'e', b's', 0x05,
];
// All seven ids present: map len 7, ids 5 and 6 pinned.
const PRESENT_NUMERIC: &[u8] = &[
    0x87, 0x00, 0xa4, b'i', b'd', b'-', b'2', 0x01, 0x04, 0x02, 0x01, 0x03, 0x00, 0x04, 0x02, 0x05,
    0xa5, b'a', b'.', b'b', b'i', b'n', 0x06, 0x04,
];
const PRESENT_NAMED: &[u8] = &[
    0x87, 0xa9, b'e', b'x', b'p', b'o', b'r', b't', b'_', b'i', b'd', 0xa4, b'i', b'd', b'-', b'2',
    0xa5, b'p', b'h', b'a', b's', b'e', 0xa6, b'f', b'a', b'i', b'l', b'e', b'd', 0xa8, b's', b'e',
    b'c', b't', b'i', b'o', b'n', b's', 0x01, 0xa5, b'i', b't', b'e', b'm', b's', 0x00, 0xa5, b'b',
    b'y', b't', b'e', b's', 0x02, 0xad, b'a', b'r', b't', b'i', b'f', b'a', b'c', b't', b'_', b'n',
    b'a', b'm', b'e', 0xa5, b'a', b'.', b'b', b'i', b'n', 0xa7, b'f', b'a', b'i', b'l', b'u', b'r',
    b'e', 0xa8, b'i', b'n', b't', b'e', b'r', b'n', b'a', b'l',
];

fn absent() -> ExportStatusReceipt {
    ExportStatusReceipt {
        export_id: "id-1".into(),
        phase: ExportPhase::Exporting,
        sections: 3,
        items: 4,
        bytes: 5,
        artifact_name: None,
        failure: None,
    }
}

fn present() -> ExportStatusReceipt {
    ExportStatusReceipt {
        export_id: "id-2".into(),
        phase: ExportPhase::Failed,
        sections: 1,
        items: 0,
        bytes: 2,
        artifact_name: Some("a.bin".into()),
        failure: Some(ExportFailure::Internal),
    }
}

#[test]
fn export_status_receipt_skipped_optionals_keep_ids_five_and_six() {
    let mut failures = Vec::new();
    for (value, numeric, named) in [
        (&absent(), ABSENT_NUMERIC, ABSENT_NAMED),
        (&present(), PRESENT_NUMERIC, PRESENT_NAMED),
    ] {
        match wire_encode(value) {
            Ok(bytes) if bytes == numeric => {}
            Ok(bytes) => failures.push(format!("numeric bytes drifted (got {bytes:?})")),
            Err(err) => failures.push(format!("wire_encode failed: {err:?}")),
        }
        match wire_decode::<ExportStatusReceipt>(numeric) {
            Ok(decoded) if decoded == *value => {}
            Ok(decoded) => {
                failures.push(format!("wire_decode round trip mismatch (got {decoded:?})"))
            }
            Err(err) => failures.push(format!("wire_decode failed: {err:?}")),
        }
        match rmp_serde::to_vec_named(value) {
            Ok(bytes) if bytes == named => {}
            Ok(bytes) => failures.push(format!("named bytes drifted (got {bytes:?})")),
            Err(err) => failures.push(format!("to_vec_named failed: {err}")),
        }
        match rmp_serde::from_slice::<ExportStatusReceipt>(named) {
            Ok(decoded) if decoded == *value => {}
            Ok(decoded) => failures.push(format!("named decode mismatch (got {decoded:?})")),
            Err(err) => failures.push(format!("named decode failed: {err}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

#[test]
fn export_status_receipt_nil_optionals_decode_to_none_on_ids_five_and_six() {
    // Ids 0-4 plus {5: nil} and {6: nil}: both optionals explicitly nil.
    let nil_optionals = [
        0x87, 0x00, 0xa4, b'i', b'd', b'-', b'1', 0x01, 0x01, 0x02, 0x03, 0x03, 0x04, 0x04, 0x05,
        0x05, 0xc0, 0x06, 0xc0,
    ];
    assert_eq!(
        wire_decode::<ExportStatusReceipt>(&nil_optionals).unwrap(),
        absent()
    );
}

#[test]
fn export_status_receipt_strict_decoder_rejects_bad_keys_and_values() {
    // #2618: an unknown numeric member id (id 7; declared ids are 0-6)
    // carrying a nested array value is SKIPPED — the old
    // `deny_unknown_fields` mirror decoded `Decode` here, so this accept
    // assertion is red on the old code. Known ids 0-4 still decode; ids
    // 5/6 stay absent (None).
    let unknown_field_id_with_nested_array = [
        0x86, 0x00, 0xa4, b'i', b'd', b'-', b'1', 0x01, 0x01, 0x02, 0x03, 0x03, 0x04, 0x04, 0x05,
        0x07, 0x92, 0x01, 0x02,
    ];
    assert_eq!(
        wire_decode::<ExportStatusReceipt>(&unknown_field_id_with_nested_array).unwrap(),
        absent()
    );
    // A duplicate of the UNKNOWN member id is still refused: the seen-set
    // makes a repeated id an error even though the value is skippable —
    // red on the old code, which refused only via `deny_unknown_fields`.
    let duplicate_unknown_field_id = [
        0x87, 0x00, 0xa4, b'i', b'd', b'-', b'1', 0x01, 0x01, 0x02, 0x03, 0x03, 0x04, 0x04, 0x05,
        0x07, 0xc2, 0x07, 0xc3,
    ];
    assert!(matches!(
        wire_decode::<ExportStatusReceipt>(&duplicate_unknown_field_id),
        Err(StrictIdsError::Decode(_))
    ));
    let signed_marker = [0x81, 0xff, 0xa4, b'i', b'd', b'-', b'1'];
    let string_key = [0x81, 0xa1, b'x', 0xa4, b'i', b'd', b'-', b'1'];
    let nil_string_value = [0x81, 0x00, 0xc0];
    let mut trailing = ABSENT_NUMERIC.to_vec();
    trailing.push(0xff);
    assert!(matches!(
        wire_decode::<ExportStatusReceipt>(&signed_marker),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportStatusReceipt>(&string_key),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportStatusReceipt>(&nil_string_value),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ExportStatusReceipt>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
}
