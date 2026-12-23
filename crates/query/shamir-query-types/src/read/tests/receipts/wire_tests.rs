use crate::wire::codec::{wire_decode, wire_encode};
use serde::Serialize;

use crate::batch::{TransactionInfo, TransactionStatus, VisibilityPendingReason, VisibilityState};
use crate::read::{QueryResult, VisibilityDependencyCode, VisibilityDependencyPending};

#[derive(Serialize)]
struct MalformedReceipt {
    tx_id: u64,
    status: TransactionStatus,
    commit_version: u64,
    materialized: bool,
}

#[derive(Serialize)]
struct MalformedResult {
    records: Vec<u8>,
    receipt: MalformedReceipt,
}

/// Numeric-wire tests inspect declaration-indexed DTO shapes.
fn numeric(value: &impl Serialize) -> (Vec<u8>, rmpv::Value) {
    let bytes = wire_encode(value).expect("numeric encode");
    let value = rmpv::decode::read_value(&mut &bytes[..]).expect("numeric MessagePack");
    (bytes, value)
}

#[test]
fn receipts_roundtrip_absence_visible_pending_and_durability_warning() {
    for visibility in [
        VisibilityState::Visible,
        VisibilityState::Pending {
            visible_through: 41,
            blocking_version: 42,
            reason: VisibilityPendingReason::Timeout,
        },
    ] {
        let result = QueryResult {
            receipt: Some(
                TransactionInfo::committed_with_error(
                    7,
                    40,
                    43,
                    true,
                    crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
                )
                .with_visibility(visibility),
            ),
            ..QueryResult::default()
        };
        let (bytes, wire) = numeric(&result);
        let rmpv::Value::Map(result_fields) = &wire else {
            panic!("QueryResult must encode as a numeric map");
        };
        assert!(result_fields.iter().any(|(key, value)| {
            key.as_u64() == Some(0) && matches!(value, rmpv::Value::Map(_))
        }));
        let decoded: QueryResult = wire_decode(&bytes).unwrap();
        assert_eq!(decoded, result);
        assert_eq!(
            decoded.receipt.as_ref().unwrap().status,
            TransactionStatus::Committed
        );
    }
    // Numeric QueryResult slot 1 is records; slot 0 (receipt) is absent.
    let legacy = [0x81, 0x01, 0x90];
    let result: QueryResult = wire_decode(&legacy).unwrap();
    assert!(result.receipt.is_none());
    let (_, wire) = numeric(&result);
    let map = wire.as_map().expect("QueryResult encodes as a map");
    assert!(map.iter().all(|(key, _)| key.as_u64() != Some(0)));
}

#[test]
fn dependency_failure_has_stable_code_and_lossless_positions() {
    let failure = VisibilityDependencyPending {
        code: VisibilityDependencyCode::VisibilityDependencyPending,
        commit_version: u64::MAX,
        visible_through: u64::MAX - 2,
    };
    let (_, wire) = numeric(&failure);
    let fields = wire.as_map().expect("dependency encodes as a map");
    assert!(fields
        .iter()
        .any(|(key, value)| { key.as_u64() == Some(0) && value.as_u64() == Some(0) }));
    let bytes = wire_encode(&failure).unwrap();
    let decoded: VisibilityDependencyPending = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, failure);
    let malformed = wire_encode(&MalformedResult {
        records: Vec::new(),
        receipt: MalformedReceipt {
            tx_id: 7,
            status: TransactionStatus::Committed,
            commit_version: 43,
            materialized: false,
        },
    })
    .unwrap();
    assert!(wire_decode::<QueryResult>(&malformed).is_err());
}
