//! Drift-proof oracles for `ExportCancelReceipt` (plain struct, field id 0).

use crate::admin::types::migration_ops::ExportCancelReceipt;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const TRUE_NUMERIC: &[u8] = &[0x81, 0x00, 0xc3];
const FALSE_NUMERIC: &[u8] = &[0x81, 0x00, 0xc2];
const TRUE_NAMED: &[u8] = &[
    0x81, 0xa9, b'c', b'a', b'n', b'c', b'e', b'l', b'l', b'e', b'd', 0xc3,
];
const FALSE_NAMED: &[u8] = &[
    0x81, 0xa9, b'c', b'a', b'n', b'c', b'e', b'l', b'l', b'e', b'd', 0xc2,
];

#[test]
fn export_cancel_receipt_numeric_bytes_are_the_field_declaration_order() {
    let cancelled = ExportCancelReceipt { cancelled: true };
    let not_cancelled = ExportCancelReceipt { cancelled: false };
    let mut failures = Vec::new();
    for (value, numeric, named) in [
        (&cancelled, TRUE_NUMERIC, TRUE_NAMED),
        (&not_cancelled, FALSE_NUMERIC, FALSE_NAMED),
    ] {
        match wire_encode(value) {
            Ok(bytes) if bytes == numeric => {}
            Ok(bytes) => failures.push(format!("numeric bytes drifted (got {bytes:?})")),
            Err(err) => failures.push(format!("wire_encode failed: {err:?}")),
        }
        match wire_decode::<ExportCancelReceipt>(numeric) {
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
        match rmp_serde::from_slice::<ExportCancelReceipt>(named) {
            Ok(decoded) if decoded == *value => {}
            Ok(decoded) => failures.push(format!("named decode mismatch (got {decoded:?})")),
            Err(err) => failures.push(format!("named decode failed: {err}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

#[test]
fn export_cancel_receipt_strict_decoder_rejects_bad_keys_and_values() {
    let unknown_field_id = [0x82, 0x00, 0xc3, 0x01, 0xc3];
    let signed_marker = [0x81, 0xff, 0xc3];
    let string_key = [0x81, 0xa1, b'x', 0xc3];
    let nil_bool_value = [0x81, 0x00, 0xc0];
    let trailing = [0x81, 0x00, 0xc3, 0xff];
    assert!(matches!(
        wire_decode::<ExportCancelReceipt>(&unknown_field_id),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ExportCancelReceipt>(&signed_marker),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportCancelReceipt>(&string_key),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportCancelReceipt>(&nil_bool_value),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ExportCancelReceipt>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
}
