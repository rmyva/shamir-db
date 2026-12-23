//! Drift-proof oracles for `ExportFailure` (plain unit enum, snake_case names).
//!
//! Numeric form: the bare declaration index, 0-4. Named form: the snake_case
//! variant string, unchanged.

use crate::admin::types::migration_ops::ExportFailure;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

const TIMED_OUT_NAMED: &[u8] = &[0xa9, b't', b'i', b'm', b'e', b'd', b'_', b'o', b'u', b't'];
const UNSUPPORTED_CONTENT_NAMED: &[u8] = &[
    0xb3, b'u', b'n', b's', b'u', b'p', b'p', b'o', b'r', b't', b'e', b'd', b'_', b'c', b'o', b'n',
    b't', b'e', b'n', b't',
];
const IO_NAMED: &[u8] = &[0xa2, b'i', b'o'];
const VERIFICATION_NAMED: &[u8] = &[
    0xac, b'v', b'e', b'r', b'i', b'f', b'i', b'c', b'a', b't', b'i', b'o', b'n',
];
const INTERNAL_NAMED: &[u8] = &[0xa8, b'i', b'n', b't', b'e', b'r', b'n', b'a', b'l'];

#[test]
fn export_failure_bare_ids_are_the_declaration_indexes_and_round_trip() {
    let variants = [
        (ExportFailure::TimedOut, 0x00u8, TIMED_OUT_NAMED),
        (
            ExportFailure::UnsupportedContent,
            0x01,
            UNSUPPORTED_CONTENT_NAMED,
        ),
        (ExportFailure::Io, 0x02, IO_NAMED),
        (ExportFailure::Verification, 0x03, VERIFICATION_NAMED),
        (ExportFailure::Internal, 0x04, INTERNAL_NAMED),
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
        match wire_decode::<ExportFailure>(&numeric) {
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
        match rmp_serde::from_slice::<ExportFailure>(named) {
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
fn export_failure_nil_id_map_form_is_decodable_per_the_root_grammar() {
    assert_eq!(
        wire_decode::<ExportFailure>(&[0x81, 0x00, 0xc0]).unwrap(),
        ExportFailure::TimedOut
    );
    assert!(matches!(
        wire_decode::<ExportFailure>(&[0x81, 0x05, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn export_failure_strict_decoder_rejects_bad_identifiers_and_trailing_bytes() {
    let unknown_id = [0x05];
    let signed_marker = [0xfe];
    let string_identifier = [0xa2, b'i', b'o'];
    let trailing = [0x02, 0x00];
    assert!(matches!(
        wire_decode::<ExportFailure>(&unknown_id),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<ExportFailure>(&signed_marker),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportFailure>(&string_identifier),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ExportFailure>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
}
