//! Drift-proof oracles for `ExportPhase` (plain unit enum, snake_case names).
//!
//! Numeric form: the bare declaration index, 0-5. Named form: the snake_case
//! variant string, unchanged. `{id: nil}` is accepted by the plain-derived
//! enum decode path (the strict decoder forwards the map form to the serde
//! derive; a unit variant reads the nil payload), so that is pinned here.

use crate::admin::types::migration_ops::ExportPhase;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const WAITING_FOR_GATE_NAMED: &[u8] = &[
    0xb0, b'w', b'a', b'i', b't', b'i', b'n', b'g', b'_', b'f', b'o', b'r', b'_', b'g', b'a', b't',
    b'e',
];
const EXPORTING_NAMED: &[u8] = &[0xa9, b'e', b'x', b'p', b'o', b'r', b't', b'i', b'n', b'g'];
const VERIFYING_NAMED: &[u8] = &[0xa9, b'v', b'e', b'r', b'i', b'f', b'y', b'i', b'n', b'g'];
const DONE_NAMED: &[u8] = &[0xa4, b'd', b'o', b'n', b'e'];
const FAILED_NAMED: &[u8] = &[0xa6, b'f', b'a', b'i', b'l', b'e', b'd'];
const CANCELLED_NAMED: &[u8] = &[0xa9, b'c', b'a', b'n', b'c', b'e', b'l', b'l', b'e', b'd'];

#[test]
fn export_phase_bare_ids_are_the_declaration_indexes_and_round_trip() {
    let variants = [
        (ExportPhase::WaitingForGate, 0x00u8, WAITING_FOR_GATE_NAMED),
        (ExportPhase::Exporting, 0x01, EXPORTING_NAMED),
        (ExportPhase::Verifying, 0x02, VERIFYING_NAMED),
        (ExportPhase::Done, 0x03, DONE_NAMED),
        (ExportPhase::Failed, 0x04, FAILED_NAMED),
        (ExportPhase::Cancelled, 0x05, CANCELLED_NAMED),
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
        match wire_decode::<ExportPhase>(&numeric) {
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
        match rmp_serde::from_slice::<ExportPhase>(named) {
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
fn export_phase_nil_id_map_form_is_decodable_per_the_root_grammar() {
    // {0: nil} decodes to variant 0 under the plain-derived enum path.
    assert_eq!(
        wire_decode::<ExportPhase>(&[0x81, 0x00, 0xc0]).unwrap(),
        ExportPhase::WaitingForGate
    );
    // An unknown id inside the map form is still rejected.
    assert!(matches!(
        wire_decode::<ExportPhase>(&[0x81, 0x06, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn export_phase_strict_decoder_rejects_bad_identifiers_and_trailing_bytes() {
    let unknown_id = [0x06];
    let signed_marker = [0xff];
    let string_identifier = [0xa4, b'd', b'o', b'n', b'e'];
    let string_enum_tag = [0xa9, b'e', b'x', b'p', b'o', b'r', b't', b'i', b'n', b'g'];
    let trailing = [0x00, 0x00];
    assert!(matches!(
        wire_decode::<ExportPhase>(&unknown_id),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ExportPhase>(&signed_marker),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportPhase>(&string_identifier),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportPhase>(&string_enum_tag),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportPhase>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
}
