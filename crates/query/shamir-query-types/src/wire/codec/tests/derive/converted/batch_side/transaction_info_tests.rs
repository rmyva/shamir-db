use crate::batch::{TransactionInfo, VisibilityPendingReason, VisibilityState};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

// Most oracles keep visibility None; the committed cases at the end carry Some(VisibilityState).
const POPULATED_NUMERIC: &[u8] = &[
    0x88, 0x00, 0x07, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd', 0x02, 0xa5, b'w', b'h',
    b'y', b'-', b'2', 0x03, 0xa6, b'c', b'o', b'd', b'e', b'-', b'3', 0x04, 0xa5, b'e', b'r', b'r',
    b'-', b'4', 0x05, 0x05, 0x06, 0x06, 0x07, 0xc2,
];
const POPULATED_NAMED: &[u8] = &[
    0x88, 0xa5, b't', b'x', b'_', b'i', b'd', 0x07, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa7,
    b'a', b'b', b'o', b'r', b't', b'e', b'd', 0xa6, b'r', b'e', b'a', b's', b'o', b'n', 0xa5, b'w',
    b'h', b'y', b'-', b'2', 0xaa, b'a', b'b', b'o', b'r', b't', b'_', b'c', b'o', b'd', b'e', 0xa6,
    b'c', b'o', b'd', b'e', b'-', b'3', 0xa5, b'e', b'r', b'r', b'o', b'r', 0xa5, b'e', b'r', b'r',
    b'-', b'4', 0xb0, b's', b'n', b'a', b'p', b's', b'h', b'o', b't', b'_', b'v', b'e', b'r', b's',
    b'i', b'o', b'n', 0x05, 0xae, b'c', b'o', b'm', b'm', b'i', b't', b'_', b'v', b'e', b'r', b's',
    b'i', b'o', b'n', 0x06, 0xac, b'm', b'a', b't', b'e', b'r', b'i', b'a', b'l', b'i', b'z', b'e',
    b'd', 0xc2,
];
const MINIMAL_NUMERIC: &[u8] = &[
    0x83, 0x00, 0x01, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd', 0x07, 0xc3,
];
const MINIMAL_NAMED: &[u8] = &[
    0x83, 0xa5, b't', b'x', b'_', b'i', b'd', 0x01, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa7,
    b'a', b'b', b'o', b'r', b't', b'e', b'd', 0xac, b'm', b'a', b't', b'e', b'r', b'i', b'a', b'l',
    b'i', b'z', b'e', b'd', 0xc3,
];
const VALID_INDETERMINATE: &[u8] = &[
    0x86, 0x00, 0x08, 0x01, 0xad, b'i', b'n', b'd', b'e', b't', b'e', b'r', b'm', b'i', b'n', b'a',
    b't', b'e', 0x04, 0xb3, b'w', b'a', b'l', b'_', b'o', b'u', b't', b'c', b'o', b'm', b'e', b'_',
    b'u', b'n', b'k', b'n', b'o', b'w', b'n', 0x05, 0x09, 0x06, 0x0a, 0x07, 0xc2,
];

fn populated() -> TransactionInfo {
    TransactionInfo {
        tx_id: 7,
        status: "aborted".into(),
        reason: Some("why-2".into()),
        abort_code: Some("code-3".into()),
        error: Some("err-4".into()),
        snapshot_version: Some(5),
        commit_version: Some(6),
        materialized: false,
        visibility: None,
    }
}

fn minimal() -> TransactionInfo {
    TransactionInfo {
        tx_id: 1,
        status: "aborted".into(),
        reason: None,
        abort_code: None,
        error: None,
        snapshot_version: None,
        commit_version: None,
        materialized: true,
        visibility: None,
    }
}

#[test]
fn transaction_info_numeric_drift_oracle_covers_all_serialized_fields() {
    let value = populated();
    assert_eq!(wire_encode(&value).unwrap(), POPULATED_NUMERIC);
    assert_eq!(
        wire_decode::<TransactionInfo>(POPULATED_NUMERIC).unwrap(),
        value
    );
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), POPULATED_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<TransactionInfo>(POPULATED_NAMED).unwrap(),
        value
    );
    assert!(!is_wire_mode());
}

#[test]
fn transaction_info_minimal_defaults_leave_numeric_id_gaps() {
    let value = minimal();
    // Optional ids 2-6 and visibility id 8 are absent; materialized id 7 always serializes true.
    assert_eq!(wire_encode(&value).unwrap(), MINIMAL_NUMERIC);
    assert_eq!(
        wire_decode::<TransactionInfo>(MINIMAL_NUMERIC).unwrap(),
        value
    );
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), MINIMAL_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<TransactionInfo>(MINIMAL_NAMED).unwrap(),
        value
    );

    // With id 7 omitted, the decoder applies its true default.
    let omitted_materialized = [
        0x82, 0x00, 0x01, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd',
    ];
    assert!(
        wire_decode::<TransactionInfo>(&omitted_materialized)
            .unwrap()
            .materialized
    );
}

#[test]
fn transaction_info_valid_indeterminate_invariant_survives_numeric_decode() {
    let value = TransactionInfo::indeterminate(8, 9, 10);
    assert_eq!(wire_encode(&value).unwrap(), VALID_INDETERMINATE);
    assert_eq!(
        wire_decode::<TransactionInfo>(VALID_INDETERMINATE).unwrap(),
        value
    );
}

#[test]
fn transaction_info_numeric_decoder_rejects_malformed_fields_and_validation() {
    let wrong_type = [0x82, 0x00, 0x01, 0x01, 0x01];
    let missing_status = [0x81, 0x00, 0x01];
    let duplicate_id = [
        0x83, 0x00, 0x01, 0x00, 0x02, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd',
    ];
    let positional = [0x92, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd'];
    for bytes in [&wrong_type[..], &missing_status, &duplicate_id] {
        assert!(matches!(
            wire_decode::<TransactionInfo>(bytes),
            Err(StrictIdsError::Decode(_))
        ));
        assert!(
            !is_wire_mode(),
            "wire mode must be restored after decode errors"
        );
    }
    assert!(matches!(
        wire_decode::<TransactionInfo>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after positional errors"
    );

    // TransactionInfo.Fields is permissive: unknown numeric ids are ignored.
    let unknown_id = [
        0x83, 0x00, 0x01, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd', 0x09, 0xc0,
    ];
    assert_eq!(
        wire_decode::<TransactionInfo>(&unknown_id).unwrap(),
        minimal()
    );
    assert!(!is_wire_mode());

    let trailing = [
        0x83, 0x00, 0x01, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd', 0x07, 0xc3, 0xff,
    ];
    assert!(matches!(
        wire_decode::<TransactionInfo>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(!is_wire_mode());

    // Committed without visibility, and the indeterminate reason and version rules.
    let committed_without_visibility = [
        0x82, 0x00, 0x01, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd',
    ];
    let indeterminate_with_reason = [
        0x84, 0x00, 0x01, 0x01, 0xad, b'i', b'n', b'd', b'e', b't', b'e', b'r', b'm', b'i', b'n',
        b'a', b't', b'e', 0x02, 0xa1, b'x', 0x06, 0x03,
    ];
    let indeterminate_without_commit_version = [
        0x82, 0x00, 0x01, 0x01, 0xad, b'i', b'n', b'd', b'e', b't', b'e', b'r', b'm', b'i', b'n',
        b'a', b't', b'e',
    ];
    let unknown_status = [0x82, 0x00, 0x01, 0x01, 0xa5, b'o', b't', b'h', b'e', b'r'];
    for bytes in [
        &committed_without_visibility[..],
        &indeterminate_with_reason,
        &indeterminate_without_commit_version,
        &unknown_status,
    ] {
        assert!(matches!(
            wire_decode::<TransactionInfo>(bytes),
            Err(StrictIdsError::Decode(_))
        ));
        assert!(
            !is_wire_mode(),
            "wire mode must be restored after validation errors"
        );
    }
}

#[test]
fn transaction_info_numeric_visibility_field_keeps_id_eight() {
    // Committed with a settled prefix: id 8 holds the bare unit id of Visible (variant 0).
    let visible = TransactionInfo {
        tx_id: 2,
        status: "committed".into(),
        reason: None,
        abort_code: None,
        error: None,
        snapshot_version: None,
        commit_version: None,
        materialized: true,
        visibility: Some(VisibilityState::Visible),
    };
    let visible_numeric = [
        0x84, 0x00, 0x02, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0x07,
        0xc3, 0x08, 0x00,
    ];
    let visible_named = [
        0x84, 0xa5, b't', b'x', b'_', b'i', b'd', 0x02, 0xa6, b's', b't', b'a', b't', b'u', b's',
        0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0xac, b'm', b'a', b't', b'e',
        b'r', b'i', b'a', b'l', b'i', b'z', b'e', b'd', 0xc3, 0xaa, b'v', b'i', b's', b'i', b'b',
        b'i', b'l', b'i', b't', b'y', 0x81, 0xa5, b's', b't', b'a', b't', b'e', 0xa7, b'v', b'i',
        b's', b'i', b'b', b'l', b'e',
    ];
    assert_eq!(wire_encode(&visible).unwrap(), visible_numeric);
    assert_eq!(
        wire_decode::<TransactionInfo>(&visible_numeric).unwrap(),
        visible
    );
    assert_eq!(rmp_serde::to_vec_named(&visible).unwrap(), visible_named);
    assert_eq!(
        rmp_serde::from_slice::<TransactionInfo>(&visible_named).unwrap(),
        visible
    );

    // Pending: variant 1 of VisibilityState, payload ids visible_through=0, blocking_version=1,
    // reason=2 (Timeout is unit variant 0 of the reason enum).
    let pending = TransactionInfo {
        visibility: Some(VisibilityState::Pending {
            visible_through: 5,
            blocking_version: 6,
            reason: VisibilityPendingReason::Timeout,
        }),
        tx_id: 3,
        ..visible
    };
    let pending_numeric = [
        0x84, 0x00, 0x03, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0x07,
        0xc3, 0x08, 0x81, 0x01, 0x83, 0x00, 0x05, 0x01, 0x06, 0x02, 0x00,
    ];
    assert_eq!(wire_encode(&pending).unwrap(), pending_numeric);
    assert_eq!(
        wire_decode::<TransactionInfo>(&pending_numeric).unwrap(),
        pending
    );
    assert!(!is_wire_mode());
}
