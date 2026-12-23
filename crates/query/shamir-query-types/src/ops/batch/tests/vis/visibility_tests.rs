use serde::de::DeserializeOwned;
use serde::Serialize;

use shamir_types::mpack;

use crate::batch::{
    TransactionInfo, TransactionStatus, VisibilityPendingReason, VisibilityState, VisibilityWait,
};
use crate::wire::codec::{wire_decode, wire_encode};

fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: T) {
    let bytes = wire_encode(&value).expect("encode");
    let back: T = wire_decode(&bytes).expect("decode");
    assert_eq!(back, value);
}

#[test]
fn visibility_contract_roundtrips_every_variant_and_u64_boundary() {
    roundtrip(VisibilityWait::Strict);
    for timeout_ms in [0, 1, u64::MAX] {
        roundtrip(VisibilityWait::Bounded { timeout_ms });
    }
    roundtrip(VisibilityState::Visible);
    for reason in [
        VisibilityPendingReason::Timeout,
        VisibilityPendingReason::ReopenRequired,
    ] {
        roundtrip(reason);
        for visible_through in [0, 41, u64::MAX - 1] {
            let visibility = VisibilityState::Pending {
                visible_through,
                blocking_version: visible_through + 1,
                reason,
            };
            roundtrip(visibility);
            for materialized in [true, false] {
                let info = TransactionInfo::committed_with_error(
                    7,
                    40,
                    u64::MAX,
                    materialized,
                    crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
                )
                .with_visibility(visibility);
                assert!(info.is_committed());
                assert!(!info.is_visible());
                assert_eq!(info.reason, None);
                assert_eq!(
                    info.error.as_ref().map(|f| f.code),
                    Some(crate::wire::WireFaultCode::WalDurability)
                );
                assert_eq!(info.validate(), Ok(()));
                roundtrip(info);
            }
        }
    }
    let visible = TransactionInfo::committed(7, 40, 43, false);
    assert!(visible.is_visible());
    roundtrip(visible);
    let aborted = TransactionInfo::aborted(
        7,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::TxConflict),
    );
    assert!(!aborted.is_visible());
    assert_eq!(aborted.visibility, None);
    roundtrip(aborted);
}

#[test]
fn abort_code_is_optional_and_roundtrips_when_present() {
    // An older payload without `abort_code` must still decode; the field
    // defaults to `None` and does not affect validation.
    // Hand-derived numeric TransactionInfo: tx_id=7, status=Aborted, reason
    // WireFault(Internal); omitted member 3 defaults abort_code to None.
    let legacy = [0x83, 0x00, 0x07, 0x01, 0x01, 0x02, 0x81, 0x00, 0x0a];
    let info: TransactionInfo = wire_decode(&legacy).expect("decode legacy payload");
    assert_eq!(info.abort_code, None);
    assert_eq!(info.status, TransactionStatus::Aborted);
    assert_eq!(info.validate(), Ok(()));

    // Present: it survives a full numeric round trip alongside the reason.
    let coded = TransactionInfo::aborted(
        7,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::FkViolation),
    );
    assert_eq!(
        coded.abort_code,
        Some(crate::wire::WireFaultCode::FkViolation as u64)
    );
    assert_eq!(coded.validate(), Ok(()));
    roundtrip(coded);

    // Committed and indeterminate outcomes never carry an abort code.
    assert_eq!(TransactionInfo::committed(7, 40, 43, true).abort_code, None);
    assert_eq!(TransactionInfo::indeterminate(7, 40, 43).abort_code, None);
}

#[test]
fn wait_validation_preserves_zero_and_rejects_instead_of_clamping() {
    assert_eq!(
        VisibilityWait::Bounded { timeout_ms: 0 }.validate(0, false),
        Ok(())
    );
    assert_eq!(
        VisibilityWait::Bounded { timeout_ms: 30 }.validate(30, false),
        Ok(())
    );
    assert!(VisibilityWait::Bounded { timeout_ms: 31 }
        .validate(30, true)
        .is_err());
    assert!(VisibilityWait::Strict.validate(30, false).is_err());
    assert_eq!(VisibilityWait::Strict.validate(0, true), Ok(()));
}

#[test]
fn malformed_committed_visibility_is_not_assumed_visible() {
    // Wire-format subject: legacy committed metadata must not opt into v3.
    for payload in [
        mpack!({
            "tx_id": 7_i64,
            "status": 0_i64
        }),
        mpack!({
            "tx_id": 7_i64,
            "status": 0_i64,
            "visibility": null
        }),
        mpack!({
            "tx_id": 7_i64,
            "status": 1_i64,
            "visibility": { "state": "visible" }
        }),
        mpack!({
            "tx_id": 7_i64,
            "status": 0_i64,
            "visibility": {
                "state": "pending",
                "visible_through": 41_i64,
                "blocking_version": 43_i64,
                "reason": "timeout"
            }
        }),
    ] {
        let bytes = rmp_serde::to_vec_named(&payload).expect("encode fixture");
        assert!(rmp_serde::from_slice::<TransactionInfo>(&bytes).is_err());
    }
    let overflow = VisibilityState::Pending {
        visible_through: u64::MAX,
        blocking_version: 0,
        reason: VisibilityPendingReason::Timeout,
    };
    assert!(overflow.validate().is_err());
}

#[test]
fn visibility_tags_match_independent_numeric_vectors() {
    // Wire-format subject: hand-derived numeric vectors, not the encoder.
    // VisibilityWait: Strict = bare tag 0; Bounded = {1: {0: timeout_ms}}.
    let bounded_zero = [0x81, 0x01, 0x81, 0x00, 0x00];
    assert_eq!(
        wire_decode::<VisibilityWait>(&bounded_zero).unwrap(),
        VisibilityWait::Bounded { timeout_ms: 0 }
    );
    let strict = [0x00];
    assert_eq!(
        wire_decode::<VisibilityWait>(&strict).unwrap(),
        VisibilityWait::Strict
    );
    // VisibilityState: Visible = bare tag 0; Pending = {1: {0: visible_through,
    // 1: blocking_version, 2: reason}}, reason Timeout = bare 0,
    // ReopenRequired = bare 1.
    let pending = [0x81, 0x01, 0x83, 0x00, 0x29, 0x01, 0x2a, 0x02, 0x01];
    assert_eq!(
        wire_decode::<VisibilityState>(&pending).unwrap(),
        VisibilityState::Pending {
            visible_through: 41,
            blocking_version: 42,
            reason: VisibilityPendingReason::ReopenRequired,
        }
    );
    let visible = [0x00];
    assert_eq!(
        wire_decode::<VisibilityState>(&visible).unwrap(),
        VisibilityState::Visible
    );
}
