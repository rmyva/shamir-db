use crate::admin::ListOp;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

fn default_repo() -> String {
    "main".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "list", deny_unknown_fields)]
enum ListOpTwin {
    #[serde(rename = "databases")]
    Databases,
    #[serde(rename = "repos")]
    Repos,
    #[serde(rename = "tables")]
    Tables {
        #[serde(default = "default_repo")]
        repo: String,
    },
    #[serde(rename = "indexes")]
    Indexes {
        table: String,
        #[serde(default = "default_repo")]
        repo: String,
    },
    #[serde(rename = "users")]
    Users,
    #[serde(rename = "functions")]
    Functions {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    #[serde(rename = "validators")]
    Validators,
    #[serde(rename = "function_folders")]
    FunctionFolders {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
    },
}

#[test]
fn list_op_variants_have_exact_numeric_and_named_bytes() {
    let cases = [
        (ListOp::Databases, ListOpTwin::Databases, vec![0x00]),
        (ListOp::Repos, ListOpTwin::Repos, vec![0x01]),
        (
            ListOp::Tables {
                repo: "tables-repo".to_string(),
            },
            ListOpTwin::Tables {
                repo: "tables-repo".to_string(),
            },
            vec![
                0x81, 0x02, 0x81, 0x00, 0xab, b't', b'a', b'b', b'l', b'e', b's', b'-', b'r', b'e',
                b'p', b'o',
            ],
        ),
        (
            ListOp::Indexes {
                table: "orders-table".to_string(),
                repo: "indexes-repo".to_string(),
            },
            ListOpTwin::Indexes {
                table: "orders-table".to_string(),
                repo: "indexes-repo".to_string(),
            },
            vec![
                0x81, 0x03, 0x82, 0x00, 0xac, b'o', b'r', b'd', b'e', b'r', b's', b'-', b't', b'a',
                b'b', b'l', b'e', 0x01, 0xac, b'i', b'n', b'd', b'e', b'x', b'e', b's', b'-', b'r',
                b'e', b'p', b'o',
            ],
        ),
        (ListOp::Users, ListOpTwin::Users, vec![0x04]),
        (
            ListOp::Functions { folder: None },
            ListOpTwin::Functions { folder: None },
            vec![0x81, 0x05, 0x80],
        ),
        (
            ListOp::Functions {
                folder: Some("analytics-folder".to_string()),
            },
            ListOpTwin::Functions {
                folder: Some("analytics-folder".to_string()),
            },
            vec![
                0x81, 0x05, 0x81, 0x00, 0xb0, b'a', b'n', b'a', b'l', b'y', b't', b'i', b'c', b's',
                b'-', b'f', b'o', b'l', b'd', b'e', b'r',
            ],
        ),
        (ListOp::Validators, ListOpTwin::Validators, vec![0x06]),
        (
            ListOp::FunctionFolders { parent: None },
            ListOpTwin::FunctionFolders { parent: None },
            vec![0x81, 0x07, 0x80],
        ),
        (
            ListOp::FunctionFolders {
                parent: Some("parent-folder".to_string()),
            },
            ListOpTwin::FunctionFolders {
                parent: Some("parent-folder".to_string()),
            },
            vec![
                0x81, 0x07, 0x81, 0x00, 0xad, b'p', b'a', b'r', b'e', b'n', b't', b'-', b'f', b'o',
                b'l', b'd', b'e', b'r',
            ],
        ),
    ];

    for (value, twin, golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<ListOp>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<ListOp>(&golden).unwrap(), value);
    }

    // Literal named string-key map: {"list":"tables","repo":"tables-repo"}.
    assert_eq!(
        rmp_serde::to_vec_named(&ListOp::Tables {
            repo: "tables-repo".to_string(),
        })
        .unwrap(),
        [
            0x82, 0xa4, b'l', b'i', b's', b't', 0xa6, b't', b'a', b'b', b'l', b'e', b's', 0xa4,
            b'r', b'e', b'p', b'o', 0xab, b't', b'a', b'b', b'l', b'e', b's', b'-', b'r', b'e',
            b'p', b'o',
        ]
    );

    // Tables.repo's named serde default applies when the field is absent.
    let tables_without_repo = [
        0x81, 0xa4, b'l', b'i', b's', b't', 0xa6, b't', b'a', b'b', b'l', b'e', b's',
    ];
    assert_eq!(
        rmp_serde::from_slice::<ListOp>(&tables_without_repo).unwrap(),
        ListOp::Tables {
            repo: "main".to_string(),
        }
    );
    assert_eq!(
        wire_decode::<ListOp>(&[0x81, 0x02, 0x80]).unwrap(),
        ListOp::Tables {
            repo: "main".to_string(),
        }
    );
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<ListOp>(bytes).expect_err("invalid bytes unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn list_op_has_handwritten_typed_error_cases() {
    // The shared helper requires unit variant id 0 and payload variant id 1; ListOp has unit
    // variants at both ids 0 and 1, so these equivalent cases state the expected wire errors.
    assert_error(&[0x81, 0x63, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x80], Expected::InvalidShape);
    assert_error(&[0xc0], Expected::InvalidShape);
    assert_error(&[0x90], Expected::InvalidShape);
    assert_error(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::MultipleEntries);
    // A signed marker carrying the valid id 0, a string map key and a bare payload id (Tables).
    assert_error(&[0xd0, 0x00], Expected::InvalidIdentifier);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x02], Expected::InvalidShape);
    // Tables.repo has to be a string; nil at field id 0 is a payload decode failure.
    assert_error(&[0x81, 0x02, 0x81, 0x00, 0xc0], Expected::Decode);
}

#[test]
fn list_op_rejects_unknown_fields_and_positional_payloads() {
    // Indexes declares field ids 0 (table) and 1 (repo); id 2 is unknown.
    assert_error(
        &[
            0x81, 0x03, 0x83, 0x00, 0xa5, b't', b'a', b'b', b'l', b'e', 0x01, 0xa4, b'r', b'e',
            b'p', b'o', 0x02, 0xc0,
        ],
        Expected::Decode,
    );

    // An array payload is rejected in place of the numeric-key struct map.
    assert!(matches!(
        wire_decode::<ListOp>(&[0x81, 0x02, 0x91, 0xa1, b'x']),
        Err(StrictIdsError::PositionalStruct)
    ));
}
