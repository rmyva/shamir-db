use serde::{Deserialize, Serialize};

use crate::admin::ResourceRef;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

// This plain Serde twin is the pre-conversion contract for the named path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ResourceRefTwin {
    Database { database: String },
    Store { store: [String; 2] },
    Table { table: [String; 3] },
    Function { function: String },
    FunctionFolder { function_folder: Vec<String> },
    FunctionNamespace { function_namespace: bool },
}

const VARIANT_INDEX_NAME: [(u8, &str); 6] = [
    (0, "Database"),
    (1, "Store"),
    (2, "Table"),
    (3, "Function"),
    (4, "FunctionFolder"),
    (5, "FunctionNamespace"),
];

#[test]
fn resource_ref_has_exact_numeric_and_named_bytes() {
    let cases = [
        (
            "Database",
            ResourceRef::Database {
                database: "db".into(),
            },
            ResourceRefTwin::Database {
                database: "db".into(),
            },
            &[0x81, 0x00, 0x81, 0x00, 0xa2, b'd', b'b'][..],
        ),
        (
            "Store",
            ResourceRef::Store {
                store: ["db".into(), "main".into()],
            },
            ResourceRefTwin::Store {
                store: ["db".into(), "main".into()],
            },
            &[
                0x81, 0x01, 0x81, 0x00, 0x92, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n',
            ][..],
        ),
        (
            "Table",
            ResourceRef::Table {
                table: ["db".into(), "main".into(), "users".into()],
            },
            ResourceRefTwin::Table {
                table: ["db".into(), "main".into(), "users".into()],
            },
            &[
                0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n', 0xa5,
                b'u', b's', b'e', b'r', b's',
            ][..],
        ),
        (
            "Function",
            ResourceRef::Function {
                function: "fn".into(),
            },
            ResourceRefTwin::Function {
                function: "fn".into(),
            },
            &[0x81, 0x03, 0x81, 0x00, 0xa2, b'f', b'n'][..],
        ),
        (
            "FunctionFolder",
            ResourceRef::FunctionFolder {
                function_folder: vec!["team".into(), "fn".into()],
            },
            ResourceRefTwin::FunctionFolder {
                function_folder: vec!["team".into(), "fn".into()],
            },
            &[
                0x81, 0x04, 0x81, 0x00, 0x92, 0xa4, b't', b'e', b'a', b'm', 0xa2, b'f', b'n',
            ][..],
        ),
        (
            "FunctionNamespace",
            ResourceRef::FunctionNamespace {
                function_namespace: true,
            },
            ResourceRefTwin::FunctionNamespace {
                function_namespace: true,
            },
            &[0x81, 0x05, 0x81, 0x00, 0xc3][..],
        ),
    ];

    assert_eq!(VARIANT_INDEX_NAME.len(), cases.len());
    for ((name, value, twin, golden), (index, indexed_name)) in
        cases.into_iter().zip(VARIANT_INDEX_NAME)
    {
        assert_eq!(indexed_name, name);
        assert_eq!(golden[1], index);

        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap(), "{name}");
        assert_eq!(rmp_serde::from_slice::<ResourceRef>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), golden, "{name}");
        assert_eq!(wire_decode::<ResourceRef>(golden).unwrap(), value, "{name}");
    }
}

#[test]
fn resource_ref_rejects_invalid_wire_shapes_with_typed_errors() {
    let unknown_variant_id = [0x81, 0x06, 0xc0];
    assert!(matches!(
        wire_decode::<ResourceRef>(&unknown_variant_id),
        Err(StrictIdsError::InvalidIdentifier)
    ));

    // Shared-contract shapes: a signed marker carrying the valid id 0, a string map key, a bare
    // id of a payload variant, the empty map and a nil value.
    assert!(matches!(
        wire_decode::<ResourceRef>(&[0xd0, 0x00]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ResourceRef>(&[0x81, 0xa1, b'x', 0xc0]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<ResourceRef>(&[0x00]),
        Err(StrictIdsError::InvalidShape)
    ));
    assert!(matches!(
        wire_decode::<ResourceRef>(&[0x80]),
        Err(StrictIdsError::InvalidShape)
    ));
    assert!(matches!(
        wire_decode::<ResourceRef>(&[0xc0]),
        Err(StrictIdsError::InvalidShape)
    ));

    let wrong_payload_type = [0x81, 0x00, 0x81, 0x00, 0xc0];
    assert!(matches!(
        wire_decode::<ResourceRef>(&wrong_payload_type),
        Err(StrictIdsError::Decode(_))
    ));

    let two_entries = [0x82, 0x00, 0x81, 0x00, 0xa2, b'd', b'b', 0x01, 0xc0];
    assert!(matches!(
        wire_decode::<ResourceRef>(&two_entries),
        Err(StrictIdsError::MultipleEntries)
    ));

    let trailing_bytes = [0x81, 0x00, 0x81, 0x00, 0xa2, b'd', b'b', 0xff];
    assert!(matches!(
        wire_decode::<ResourceRef>(&trailing_bytes),
        Err(StrictIdsError::Decode(_))
    ));

    let positional_payload = [0x81, 0x00, 0x91, 0xa2, b'd', b'b'];
    assert!(matches!(
        wire_decode::<ResourceRef>(&positional_payload),
        Err(StrictIdsError::PositionalStruct)
    ));
}
