use crate::batch::{VisibilityPendingReason, VisibilityState, VisibilityWait};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn pending(reason: VisibilityPendingReason) -> VisibilityState {
    VisibilityState::Pending {
        visible_through: 3,
        blocking_version: 4,
        reason,
    }
}

#[test]
fn visibility_state_has_exact_numeric_bytes() {
    for (value, golden) in [
        (VisibilityState::Visible, vec![0x00]),
        (
            pending(VisibilityPendingReason::Timeout),
            vec![0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x00],
        ),
        (
            pending(VisibilityPendingReason::ReopenRequired),
            vec![0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x01],
        ),
    ] {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<VisibilityState>(&golden).unwrap(), value);
    }
    // {"state": "visible"}: the named frame is refused.
    let named = [
        0x81, 0xa5, b's', b't', b'a', b't', b'e', 0xa7, b'v', b'i', b's', b'i', b'b', b'l', b'e',
    ];
    assert!(matches!(
        wire_decode::<VisibilityState>(&named),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<VisibilityState>(&named).is_err());
    let boundary = VisibilityState::Pending {
        visible_through: u64::MAX - 1,
        blocking_version: u64::MAX,
        reason: VisibilityPendingReason::Timeout,
    };
    let bytes = wire_encode(&boundary).unwrap();
    assert_eq!(wire_decode::<VisibilityState>(&bytes).unwrap(), boundary);
}

#[test]
fn visibility_wait_has_exact_numeric_bytes() {
    for (value, golden) in [
        (VisibilityWait::Strict, vec![0x00]),
        (
            VisibilityWait::Bounded { timeout_ms: 0 },
            vec![0x81, 0x01, 0x81, 0x00, 0x00],
        ),
        (
            VisibilityWait::Bounded { timeout_ms: 5 },
            vec![0x81, 0x01, 0x81, 0x00, 0x05],
        ),
    ] {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<VisibilityWait>(&golden).unwrap(), value);
    }
    assert_eq!(VisibilityWait::default(), VisibilityWait::Strict);
    let boundary = VisibilityWait::Bounded {
        timeout_ms: u64::MAX,
    };
    let bytes = wire_encode(&boundary).unwrap();
    assert_eq!(wire_decode::<VisibilityWait>(&bytes).unwrap(), boundary);
}

#[test]
fn visibility_enums_follow_the_shared_typed_error_contract() {
    typed_error_contract::assert_cases::<VisibilityState>("VisibilityState");
    typed_error_contract::assert_cases::<VisibilityWait>("VisibilityWait");
}

#[test]
fn visibility_payload_rejections_are_exact() {
    // Field id 3 does not exist: deny_unknown_fields rejects it.
    let unknown_field = [
        0x81, 0x01, 0x84, 0x00, 0x03, 0x01, 0x04, 0x02, 0x00, 0x03, 0xc0,
    ];
    let error = wire_decode::<VisibilityState>(&unknown_field).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, typed_error_contract::Expected::Decode),
        "{error:?}"
    );
    // A positional payload array in place of the numeric-key map.
    let positional = [0x81, 0x01, 0x93, 0x03, 0x04, 0x00];
    assert!(matches!(
        wire_decode::<VisibilityState>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
    // The reason id 5 is not a variant.
    let bad_reason = [0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x05];
    let error = wire_decode::<VisibilityState>(&bad_reason).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, typed_error_contract::Expected::Decode),
        "{error:?}"
    );
    // A unit variant carries a nil payload only.
    let error = wire_decode::<VisibilityWait>(&[0x81, 0x00, 0x01]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, typed_error_contract::Expected::Decode),
        "{error:?}"
    );
    assert_eq!(
        wire_decode::<VisibilityWait>(&[0x81, 0x00, 0xc0]).unwrap(),
        VisibilityWait::Strict
    );
}
