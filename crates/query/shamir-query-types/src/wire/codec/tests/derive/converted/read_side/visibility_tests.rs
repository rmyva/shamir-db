use serde::{Deserialize, Serialize};

use crate::batch::{VisibilityPendingReason, VisibilityState, VisibilityWait};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

// Plain-derive twins carry the pre-conversion serde attributes, so the named bytes of the
// converted enums are compared with what the derive alone produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum StateTwin {
    Visible,
    Pending {
        visible_through: u64,
        blocking_version: u64,
        reason: VisibilityPendingReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum WaitTwin {
    Strict,
    Bounded { timeout_ms: u64 },
}

fn pending(reason: VisibilityPendingReason) -> VisibilityState {
    VisibilityState::Pending {
        visible_through: 3,
        blocking_version: 4,
        reason,
    }
}

fn pending_twin(reason: VisibilityPendingReason) -> StateTwin {
    StateTwin::Pending {
        visible_through: 3,
        blocking_version: 4,
        reason,
    }
}

#[test]
fn visibility_state_has_exact_numeric_and_named_bytes() {
    for (value, twin, golden) in [
        (VisibilityState::Visible, StateTwin::Visible, vec![0x00]),
        (
            pending(VisibilityPendingReason::Timeout),
            pending_twin(VisibilityPendingReason::Timeout),
            vec![0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x00],
        ),
        (
            pending(VisibilityPendingReason::ReopenRequired),
            pending_twin(VisibilityPendingReason::ReopenRequired),
            vec![0x81, 0x01, 0x83, 0x00, 0x03, 0x01, 0x04, 0x02, 0x01],
        ),
    ] {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(
            rmp_serde::from_slice::<VisibilityState>(&named).unwrap(),
            value
        );
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<VisibilityState>(&golden).unwrap(), value);
    }
    assert_eq!(
        rmp_serde::to_vec_named(&VisibilityState::Visible).unwrap(),
        [
            0x81, 0xa5, b's', b't', b'a', b't', b'e', 0xa7, b'v', b'i', b's', b'i', b'b', b'l',
            b'e'
        ]
    );
    let boundary = VisibilityState::Pending {
        visible_through: u64::MAX - 1,
        blocking_version: u64::MAX,
        reason: VisibilityPendingReason::Timeout,
    };
    let bytes = wire_encode(&boundary).unwrap();
    assert_eq!(wire_decode::<VisibilityState>(&bytes).unwrap(), boundary);
}

#[test]
fn visibility_wait_has_exact_numeric_and_named_bytes() {
    for (value, twin, golden) in [
        (VisibilityWait::Strict, WaitTwin::Strict, vec![0x00]),
        (
            VisibilityWait::Bounded { timeout_ms: 0 },
            WaitTwin::Bounded { timeout_ms: 0 },
            vec![0x81, 0x01, 0x81, 0x00, 0x00],
        ),
        (
            VisibilityWait::Bounded { timeout_ms: 5 },
            WaitTwin::Bounded { timeout_ms: 5 },
            vec![0x81, 0x01, 0x81, 0x00, 0x05],
        ),
    ] {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(
            rmp_serde::from_slice::<VisibilityWait>(&named).unwrap(),
            value
        );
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
