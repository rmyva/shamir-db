use crate::batch::{TransactionInfo, TransactionStatus, VisibilityPendingReason, VisibilityState};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

// Numeric populates every optional slot so the golden covers ids 2-7; visibility stays None.
// WireFault encodes in wire mode as the one-entry map {0: code} (design §15).
const POPULATED_NUMERIC: &[u8] = &[
    0x88, 0x00, 0x07, 0x01, 0x01, 0x02, 0x81, 0x00, 0x0a, 0x03, 0x06, 0x04, 0x81, 0x00, 0x06, 0x05,
    0x05, 0x06, 0x06, 0x07, 0xc2,
];
// Aborted minimal: ids 2-6 and 8 omitted; materialized id 7 serializes true.
const MINIMAL_NUMERIC: &[u8] = &[0x83, 0x00, 0x01, 0x01, 0x01, 0x07, 0xc3];
// Indeterminate: error id 4, snapshot id 5, commit id 6, materialized id 7 false.
const VALID_INDETERMINATE: &[u8] = &[
    0x86, 0x00, 0x08, 0x01, 0x02, 0x04, 0x81, 0x00, 0x0a, 0x05, 0x09, 0x06, 0x0a, 0x07, 0xc2,
];

fn populated() -> TransactionInfo {
    TransactionInfo {
        tx_id: 7,
        status: TransactionStatus::Aborted,
        reason: Some(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal,
        )),
        abort_code: Some(6),
        error: Some(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Validation,
        )),
        snapshot_version: Some(5),
        commit_version: Some(6),
        materialized: false,
        visibility: None,
    }
}

fn minimal() -> TransactionInfo {
    TransactionInfo {
        tx_id: 1,
        status: TransactionStatus::Aborted,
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

    // With id 7 omitted, the decoder applies its true default. Status must be numeric.
    let omitted_materialized = [0x82, 0x00, 0x01, 0x01, 0x01];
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
    let wrong_type = [0x82, 0x00, 0xa1, b'x', 0x01, 0x01];
    let missing_status = [0x81, 0x00, 0x01];
    let duplicate_id = [0x83, 0x00, 0x01, 0x00, 0x02, 0x01, 0x01, 0x01, 0x01];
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
    let unknown_id = [0x83, 0x00, 0x01, 0x01, 0x01, 0x09, 0xc0];
    assert_eq!(
        wire_decode::<TransactionInfo>(&unknown_id).unwrap(),
        minimal()
    );
    assert!(!is_wire_mode());

    let trailing = [0x83, 0x00, 0x01, 0x01, 0x01, 0x07, 0xc3, 0xff];
    assert!(matches!(
        wire_decode::<TransactionInfo>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(!is_wire_mode());

    // The indeterminate reason and version rules, plus a committed frame that
    // carries a `reason` (committed must have no `reason`).
    let committed_with_reason = [
        0x85, 0x00, 0x01, 0x01, 0x00, 0x02, 0x81, 0x00, 0x06, 0x07, 0xc3, 0x08, 0x00,
    ];
    let indeterminate_with_reason = [0x83, 0x00, 0x01, 0x01, 0x02, 0x02, 0x81, 0x00, 0x06];
    let indeterminate_without_commit_version = [0x82, 0x00, 0x01, 0x01, 0x02];
    let unknown_status = [0x82, 0x00, 0x01, 0x01, 0x03];
    for bytes in [
        &committed_with_reason[..],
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
fn transaction_status_accepts_only_numeric_contract_values() {
    // Visibility is absent for aborted-style minimal values: only ids 0/1/7, count 3.
    // Committed requires visibility and forbids reason (validator: committed
    // must carry `visibility` and no `reason`), so the numeric golden adds the
    // bare unit id of Visible (variant 0) at field id 8.
    let committed_value = TransactionInfo {
        status: TransactionStatus::Committed,
        visibility: Some(VisibilityState::Visible),
        ..minimal()
    };
    let committed = [0x84, 0x00, 0x01, 0x01, 0x00, 0x07, 0xc3, 0x08, 0x00];
    assert_eq!(wire_encode(&committed_value).unwrap(), committed);
    let decoded = wire_decode::<TransactionInfo>(&committed).unwrap();
    assert_eq!(decoded.status, TransactionStatus::Committed);
    assert_eq!(decoded, committed_value);
    assert!(decoded.is_visible());
    for invalid in [
        &[
            0x84, 0x00, 0x01, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd',
        ][..],
        &[0x84, 0x00, 0x01, 0x01, 0xd0, 0x00][..],
        &[0x84, 0x00, 0x01, 0x01, 0x03][..],
    ] {
        assert!(
            wire_decode::<TransactionInfo>(invalid).is_err(),
            "{invalid:02x?}"
        );
    }
}

#[test]
fn transaction_info_numeric_visibility_field_keeps_id_eight() {
    // Committed with a settled prefix: id 8 holds the bare unit id of Visible (variant 0).
    let visible = TransactionInfo {
        tx_id: 2,
        status: TransactionStatus::Committed,
        reason: None,
        abort_code: None,
        error: None,
        snapshot_version: None,
        commit_version: None,
        materialized: true,
        visibility: Some(VisibilityState::Visible),
    };
    let visible_numeric = [0x84, 0x00, 0x02, 0x01, 0x00, 0x07, 0xc3, 0x08, 0x00];
    // The named spelling of the same value is refused: the decoder rejects string
    // identifiers outright, including the retired "committed" status alias.
    let visible_named = rmp_serde::to_vec_named(&visible).unwrap();
    assert!(matches!(
        wire_decode::<TransactionInfo>(&visible_named),
        Err(StrictIdsError::InvalidIdentifier)
    ));

    assert_eq!(wire_encode(&visible).unwrap(), visible_numeric);
    assert_eq!(
        wire_decode::<TransactionInfo>(&visible_numeric).unwrap(),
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
        0x84, 0x00, 0x03, 0x01, 0x00, 0x07, 0xc3, 0x08, 0x81, 0x01, 0x83, 0x00, 0x05, 0x01, 0x06,
        0x02, 0x00,
    ];
    assert_eq!(wire_encode(&pending).unwrap(), pending_numeric);
    assert_eq!(
        wire_decode::<TransactionInfo>(&pending_numeric).unwrap(),
        pending
    );
    assert!(!is_wire_mode());
}
