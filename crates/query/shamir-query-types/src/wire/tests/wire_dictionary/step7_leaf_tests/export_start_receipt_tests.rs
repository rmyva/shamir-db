//! Drift-proof oracles for `ExportStartReceipt` (plain struct, field id 0).

use crate::admin::types::migration_ops::ExportStartReceipt;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const NUMERIC: &[u8] = &[0x81, 0x00, 0xa3, b'a', b'b', b'c'];
const NAMED: &[u8] = &[
    0x81, 0xa9, b'e', b'x', b'p', b'o', b'r', b't', b'_', b'i', b'd', 0xa3, b'a', b'b', b'c',
];

fn sample() -> ExportStartReceipt {
    ExportStartReceipt {
        export_id: "abc".into(),
    }
}

#[test]
fn export_start_receipt_numeric_bytes_are_the_field_declaration_order() {
    let value = sample();
    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<ExportStartReceipt>(NUMERIC).unwrap(), value);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), NAMED);
    assert_eq!(
        rmp_serde::from_slice::<ExportStartReceipt>(NAMED).unwrap(),
        value
    );
}

#[test]
fn export_start_receipt_strict_decoder_rejects_bad_keys_and_values() {
    // #2618: an unknown numeric member id carrying a nested map value is
    // SKIPPED — the old `deny_unknown_fields` mirror decoded `Decode` here,
    // so this accept assertion is red on the old code.
    let unknown_field_id_with_nested_map = [
        0x82, 0x00, 0xa3, b'a', b'b', b'c', 0x01, 0x81, 0x05, 0xa1, b'z',
    ];
    assert_eq!(
        wire_decode::<ExportStartReceipt>(&unknown_field_id_with_nested_map).unwrap(),
        sample()
    );
    let signed_marker = [0x81, 0xff, 0xa3, b'a', b'b', b'c'];
    let string_key = [0x81, 0xa1, b'x', 0xa3, b'a', b'b', b'c'];
    let nil_string_value = [0x81, 0x00, 0xc0];
    let trailing = [0x81, 0x00, 0xa3, b'a', b'b', b'c', 0xff];
    assert!(matches!(
        wire_decode::<ExportStartReceipt>(&signed_marker),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportStartReceipt>(&string_key),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportStartReceipt>(&nil_string_value),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ExportStartReceipt>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
}
