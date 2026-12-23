use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::ReplResponse;

fn assert_case(value: ReplResponse, numeric: &[u8]) {
    assert_eq!(wire_encode(&value).unwrap(), numeric);
    assert_eq!(wire_decode::<ReplResponse>(numeric).unwrap(), value);
}

fn assert_numeric_roundtrip(value: ReplResponse) {
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(wire_decode::<ReplResponse>(&bytes).unwrap(), value);
}

#[test]
fn repl_response_has_exact_numeric_bytes() {
    // Hello is only round-tripped, not pinned to golden bytes: its `repos` payload contains the
    // unconverted ReplRepoInfo, whose `publications` field is Vec<CreatePublicationOp>.
    for leader_epoch in [0, u64::MAX] {
        assert_numeric_roundtrip(ReplResponse::Hello {
            leader_epoch,
            repos: vec![],
        });
    }

    let pull_absent = ReplResponse::Pull {
        leader_epoch: 1,
        events: vec![0x01, 0x02],
        gap_at: None,
        current_version: 3,
        repo_lineage_id: None,
        history_epoch: None,
        gap_first: None,
        gap_through: None,
        schema_digest: None,
    };
    // Numeric field 4 is omitted, but later fields retain their declaration IDs. `events` is
    // MessagePack bin (c4), demonstrating serde_bytes applies to the struct-variant payload.
    assert_case(
        pull_absent,
        &[
            0x81, 0x01, 0x83, 0x00, 0x01, 0x01, 0xc4, 0x02, 0x01, 0x02, 0x03, 0x03,
        ],
    );

    let pull_present = ReplResponse::Pull {
        leader_epoch: 1,
        events: vec![0x01, 0x02],
        gap_at: Some(4),
        current_version: 5,
        repo_lineage_id: None,
        history_epoch: Some(6),
        gap_first: Some(7),
        gap_through: Some(8),
        schema_digest: Some("s".into()),
    };
    // Hand-derived map keys 0,1,2,3,5,6,7,8 preserve declaration indexes across skipped field 4.
    // This is the most complex covered Pull oracle; all included values are scalars, strings or Vec.
    assert_case(
        pull_present,
        &[
            0x81, 0x01, 0x88, 0x00, 0x01, 0x01, 0xc4, 0x02, 0x01, 0x02, 0x02, 0x04, 0x03, 0x05,
            0x05, 0x06, 0x06, 0x07, 0x07, 0x08, 0x08, 0xa1, b's',
        ],
    );

    // The optional fixed-size lineage id, present.
    let lineage_present = ReplResponse::Pull {
        leader_epoch: 1,
        events: vec![0x01],
        gap_at: None,
        current_version: 2,
        repo_lineage_id: Some([0x0a; 16]),
        history_epoch: None,
        gap_first: None,
        gap_through: None,
        schema_digest: None,
    };
    // The 16-byte lineage id is a serde tuple: array16 header `dc 00 10`, then sixteen `0a`.
    // Fields present: 0, 1, 3 and 4 (field 2 is skipped and keeps its index).
    assert_case(
        lineage_present,
        &[
            0x81, 0x01, 0x84, 0x00, 0x01, 0x01, 0xc4, 0x01, 0x01, 0x03, 0x02, 0x04, 0xdc, 0x00,
            0x10, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a, 0x0a,
            0x0a, 0x0a, 0x0a,
        ],
    );

    let error = ReplResponse::Error {
        leader_epoch: 1,
        fault_code: crate::wire::WireFaultCode::Internal,
    };
    assert_case(error, &[0x81, 0x02, 0x82, 0x00, 0x01, 0x01, 0x0a]);
}

#[test]
fn repl_response_roundtrips_integer_boundaries() {
    // Each u64 field is exercised at both boundaries. Hello carries no golden bytes because its
    // nested ReplRepoInfo/CreatePublicationOp boundary is intentionally excluded from them.
    for leader_epoch in [0, u64::MAX] {
        let value = ReplResponse::Hello {
            leader_epoch,
            repos: vec![],
        };
        // Empty repos avoids traversing ReplRepoInfo/CreatePublicationOp; this is a roundtrip only,
        // not a numeric golden-byte oracle for the unconverted nested payload boundary.
        assert_numeric_roundtrip(value);
    }
    for boundary in [0, u64::MAX] {
        assert_numeric_roundtrip(ReplResponse::Pull {
            leader_epoch: boundary,
            events: vec![0x00, 0xff],
            gap_at: Some(boundary),
            current_version: boundary,
            repo_lineage_id: None,
            history_epoch: Some(boundary),
            gap_first: Some(boundary),
            gap_through: Some(boundary),
            schema_digest: Some("s".into()),
        });
        assert_numeric_roundtrip(ReplResponse::Error {
            leader_epoch: boundary,
            fault_code: crate::wire::WireFaultCode::Internal,
        });
    }
}

#[test]
fn repl_response_has_manual_typed_error_cases() {
    // The shared helper requires unit id 0 and payload id 1; every ReplResponse variant is a
    // struct payload, so the equivalent typed-error matrix is enumerated here.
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
            &[
                0x82, 0x02, 0x82, 0x00, 0x01, 0x01, 0x0a, 0x01, 0x82, 0x00, 0x01, 0x01, 0x0a,
            ],
            typed_error_contract::Expected::MultipleEntries,
        ),
        (
            &[0x81, 0x01, 0xa1, b'x'],
            typed_error_contract::Expected::Decode,
        ),
        (
            &[
                0x81, 0x02, 0x83, 0x00, 0x01, 0x01, 0xa1, b'c', 0x02, 0xa1, b'm', 0xff,
            ],
            typed_error_contract::Expected::Decode,
        ),
    ];
    for &(bytes, expected) in cases {
        let error = wire_decode::<ReplResponse>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
}

#[test]
fn repl_error_numeric_path_rejects_string_fields() {
    let named_fields = [
        0x81, 0x02, 0x82, 0x00, 0x01, 0x01, 0x81, 0xa9, b'f', b'a', b'u', b'l', b't', b'c', b'o',
        b'd', b'e', 0x0a,
    ];
    assert!(matches!(
        wire_decode::<ReplResponse>(&named_fields),
        Err(StrictIdsError::Decode(_))
    ));
}
#[test]
fn repl_response_rejects_positional_struct_payloads() {
    let positional_error = [0x81, 0x02, 0x93, 0x01, 0xa1, b'c', 0xa1, b'm'];
    assert!(matches!(
        wire_decode::<ReplResponse>(&positional_error),
        Err(StrictIdsError::PositionalStruct)
    ));
}
