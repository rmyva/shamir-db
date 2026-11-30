use serde::{Deserialize, Serialize};

use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::ReplRequest;

#[derive(Serialize, Deserialize)]
#[serde(tag = "repl_op", rename_all = "snake_case")]
enum ReplRequestTwin {
    Hello {
        proto_ver: u32,
        node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<Vec<String>>,
    },
    Pull {
        db: String,
        repo: String,
        from_version: u64,
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_ms: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capabilities: Option<Vec<String>>,
    },
}

fn assert_case(value: ReplRequest, twin: ReplRequestTwin, numeric: &[u8]) {
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<ReplRequest>(&named).unwrap(), value);
    assert_eq!(wire_encode(&value).unwrap(), numeric);
    assert_eq!(wire_decode::<ReplRequest>(numeric).unwrap(), value);
}

#[test]
fn repl_request_has_exact_numeric_and_named_bytes() {
    // Both variants are covered; no variant is skipped. Their only nested values are
    // integers, strings, and Option<Vec<String>>, so no unconverted nested enum/type is crossed.
    let hello_without_capabilities = ReplRequest::Hello {
        proto_ver: 1,
        node_id: "n".into(),
        capabilities: None,
    };
    let hello_without_capabilities_twin = ReplRequestTwin::Hello {
        proto_ver: 1,
        node_id: "n".into(),
        capabilities: None,
    };
    // Manually encoded named map: {repl_op: hello, proto_ver: 1, node_id: n}.
    const NAMED_HELLO: &[u8] = &[
        0x83, 0xa7, b'r', b'e', b'p', b'l', b'_', b'o', b'p', 0xa5, b'h', b'e', b'l', b'l', b'o',
        0xa9, b'p', b'r', b'o', b't', b'o', b'_', b'v', b'e', b'r', 0x01, 0xa7, b'n', b'o', b'd',
        b'e', b'_', b'i', b'd', 0xa1, b'n',
    ];
    let named = rmp_serde::to_vec_named(&hello_without_capabilities).unwrap();
    assert_eq!(named, NAMED_HELLO);
    assert_eq!(
        named,
        rmp_serde::to_vec_named(&hello_without_capabilities_twin).unwrap()
    );
    assert_eq!(
        rmp_serde::from_slice::<ReplRequest>(&named).unwrap(),
        hello_without_capabilities
    );
    assert_case(
        hello_without_capabilities,
        hello_without_capabilities_twin,
        &[0x81, 0x00, 0x82, 0x00, 0x01, 0x01, 0xa1, b'n'],
    );

    assert_case(
        ReplRequest::Hello {
            proto_ver: 1,
            node_id: "n".into(),
            capabilities: Some(vec!["x".into()]),
        },
        ReplRequestTwin::Hello {
            proto_ver: 1,
            node_id: "n".into(),
            capabilities: Some(vec!["x".into()]),
        },
        &[
            0x81, 0x00, 0x83, 0x00, 0x01, 0x01, 0xa1, b'n', 0x02, 0x91, 0xa1, b'x',
        ],
    );
    // u32::MAX is the integer boundary for Hello.proto_ver.
    assert_case(
        ReplRequest::Hello {
            proto_ver: u32::MAX,
            node_id: "n".into(),
            capabilities: None,
        },
        ReplRequestTwin::Hello {
            proto_ver: u32::MAX,
            node_id: "n".into(),
            capabilities: None,
        },
        &[
            0x81, 0x00, 0x82, 0x00, 0xce, 0xff, 0xff, 0xff, 0xff, 0x01, 0xa1, b'n',
        ],
    );

    // Optional fields absent: the following field IDs remain declaration indices 4 and 5.
    assert_case(
        ReplRequest::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: None,
            capabilities: None,
        },
        ReplRequestTwin::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: None,
            capabilities: None,
        },
        &[
            0x81, 0x01, 0x84, 0x00, 0xa1, b'd', 0x01, 0xa1, b'r', 0x02, 0x02, 0x03, 0x03,
        ],
    );
    // wait_ms present and capabilities absent.
    assert_case(
        ReplRequest::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: Some(4),
            capabilities: None,
        },
        ReplRequestTwin::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: Some(4),
            capabilities: None,
        },
        &[
            0x81, 0x01, 0x85, 0x00, 0xa1, b'd', 0x01, 0xa1, b'r', 0x02, 0x02, 0x03, 0x03, 0x04,
            0x04,
        ],
    );
    // capabilities present and wait_ms absent.
    assert_case(
        ReplRequest::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: None,
            capabilities: Some(vec!["x".into()]),
        },
        ReplRequestTwin::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: None,
            capabilities: Some(vec!["x".into()]),
        },
        &[
            0x81, 0x01, 0x85, 0x00, 0xa1, b'd', 0x01, 0xa1, b'r', 0x02, 0x02, 0x03, 0x03, 0x05,
            0x91, 0xa1, b'x',
        ],
    );
    // Both optional fields present; this is the most complex manually derived numeric oracle.
    assert_case(
        ReplRequest::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: Some(4),
            capabilities: Some(vec!["x".into()]),
        },
        ReplRequestTwin::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: 2,
            limit: 3,
            wait_ms: Some(4),
            capabilities: Some(vec!["x".into()]),
        },
        &[
            0x81, 0x01, 0x86, 0x00, 0xa1, b'd', 0x01, 0xa1, b'r', 0x02, 0x02, 0x03, 0x03, 0x04,
            0x04, 0x05, 0x91, 0xa1, b'x',
        ],
    );
    // Integer boundaries for Pull.from_version, Pull.limit, and Pull.wait_ms.
    assert_case(
        ReplRequest::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: u64::MAX,
            limit: u32::MAX,
            wait_ms: Some(u32::MAX),
            capabilities: None,
        },
        ReplRequestTwin::Pull {
            db: "d".into(),
            repo: "r".into(),
            from_version: u64::MAX,
            limit: u32::MAX,
            wait_ms: Some(u32::MAX),
            capabilities: None,
        },
        &[
            0x81, 0x01, 0x85, 0x00, 0xa1, b'd', 0x01, 0xa1, b'r', 0x02, 0xcf, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0x03, 0xce, 0xff, 0xff, 0xff, 0xff, 0x04, 0xce, 0xff,
            0xff, 0xff, 0xff,
        ],
    );
}

#[test]
fn repl_request_has_manual_typed_error_cases() {
    // The shared helper requires a unit variant at id 0 and payload variant at id 1;
    // ReplRequest has payload variants at both IDs, so each equivalent case is specified here.
    let cases: &[(&[u8], typed_error_contract::Expected)] = &[
        (
            &[0x81, 0x63, 0xc0],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0x81, 0xd0, 0x00, 0x80],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0x81, 0xa1, b'x', 0x80],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (&[0x80], typed_error_contract::Expected::InvalidShape),
        (&[0xc0], typed_error_contract::Expected::InvalidShape),
        (&[0xa1, b'x'], typed_error_contract::Expected::InvalidShape),
        (&[0x90], typed_error_contract::Expected::InvalidShape),
        (
            &[0x82, 0x00, 0x82, 0x00, 0x01, 0x01, 0xa1, b'n', 0x01, 0x80],
            typed_error_contract::Expected::MultipleEntries,
        ),
        (
            &[0x81, 0x00, 0xa1, b'x'],
            typed_error_contract::Expected::Decode,
        ),
        (
            &[0x81, 0x00, 0x82, 0x00, 0x01, 0x01, 0xa1, b'n', 0xff],
            typed_error_contract::Expected::Decode,
        ),
    ];
    for &(bytes, expected) in cases {
        let error = wire_decode::<ReplRequest>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
}

#[test]
fn repl_request_rejects_unknown_variant_ids_and_positional_payloads() {
    // An unknown variant identifier is rejected; ReplRequest does not declare deny_unknown_fields,
    // so no stronger unknown-struct-field behavior is asserted.
    let unknown_variant = [0x81, 0x02, 0x80];
    let error = wire_decode::<ReplRequest>(&unknown_variant).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, typed_error_contract::Expected::InvalidIdentifier),
        "{error:?}"
    );

    let positional = [0x81, 0x00, 0x92, 0x01, 0xa1, b'n'];
    assert!(matches!(
        wire_decode::<ReplRequest>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}
