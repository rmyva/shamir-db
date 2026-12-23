//! Drift-proof oracles for `ChangeOpKind` (plain unit enum, PascalCase names).
//!
//! Numeric form: the bare declaration index, 0-1. Named form: the PascalCase
//! variant string, unchanged.

use crate::admin::types::changes_since_response::record_change::ChangeOpKind;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const PUT_NAMED: &[u8] = &[0xa3, b'P', b'u', b't'];
const DELETE_NAMED: &[u8] = &[0xa6, b'D', b'e', b'l', b'e', b't', b'e'];

#[test]
fn change_op_kind_bare_ids_are_the_declaration_indexes_and_round_trip() {
    let variants = [
        (ChangeOpKind::Put, 0x00u8, PUT_NAMED),
        (ChangeOpKind::Delete, 0x01, DELETE_NAMED),
    ];
    let mut failures = Vec::new();
    for (index, (variant, bare, named)) in variants.iter().enumerate() {
        let numeric = [*bare];
        match wire_encode(variant) {
            Ok(bytes) if bytes == numeric => {}
            Ok(bytes) => failures.push(format!(
                "variant {index}: numeric bytes drifted (got {bytes:?})"
            )),
            Err(err) => failures.push(format!("variant {index}: wire_encode failed: {err:?}")),
        }
        match wire_decode::<ChangeOpKind>(&numeric) {
            Ok(decoded) if decoded == *variant => {}
            Ok(decoded) => failures.push(format!(
                "variant {index}: wire_decode round trip mismatch (got {decoded:?})"
            )),
            Err(err) => failures.push(format!("variant {index}: wire_decode failed: {err:?}")),
        }
        match rmp_serde::to_vec_named(variant) {
            Ok(bytes) if bytes == *named => {}
            Ok(bytes) => failures.push(format!(
                "variant {index}: named bytes drifted (got {bytes:?})"
            )),
            Err(err) => failures.push(format!("variant {index}: to_vec_named failed: {err}")),
        }
        match rmp_serde::from_slice::<ChangeOpKind>(named) {
            Ok(decoded) if decoded == *variant => {}
            Ok(decoded) => failures.push(format!(
                "variant {index}: named decode mismatch (got {decoded:?})"
            )),
            Err(err) => failures.push(format!("variant {index}: named decode failed: {err}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

#[test]
fn change_op_kind_nil_id_map_form_is_decodable_per_the_root_grammar() {
    assert_eq!(
        wire_decode::<ChangeOpKind>(&[0x81, 0x00, 0xc0]).unwrap(),
        ChangeOpKind::Put
    );
    assert_eq!(
        wire_decode::<ChangeOpKind>(&[0x81, 0x01, 0xc0]).unwrap(),
        ChangeOpKind::Delete
    );
    assert!(matches!(
        wire_decode::<ChangeOpKind>(&[0x81, 0x02, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn change_op_kind_strict_decoder_rejects_bad_identifiers_and_trailing_bytes() {
    let unknown_id = [0x02];
    let signed_marker = [0xff];
    let string_identifier = [0xa3, b'P', b'u', b't'];
    let trailing = [0x01, 0x01];
    assert!(matches!(
        wire_decode::<ChangeOpKind>(&unknown_id),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ChangeOpKind>(&signed_marker),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ChangeOpKind>(&string_identifier),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ChangeOpKind>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
}
