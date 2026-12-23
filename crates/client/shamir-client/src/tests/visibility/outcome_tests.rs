use shamir_query_types::batch::{TransactionAbortReason, TransactionStatus};
use shamir_query_types::read::QueryRecord;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{
    DbResponse, OperatorStatus, StatusRole, StatusStampOutcome, WireFault, WireFaultCode,
};
use shamir_types::types::value::QueryValue;

use crate::{ClientError, CommitResult, TransactionInfo, VisibilityPendingReason, VisibilityState};

#[test]
fn pending_decode_is_committed_and_retains_durability_warning() {
    let visibility = VisibilityState::Pending {
        visible_through: 9_007_199_254_740_992,
        blocking_version: 9_007_199_254_740_993,
        reason: VisibilityPendingReason::Timeout,
    };
    let transaction = TransactionInfo::committed_with_error(
        7,
        40,
        u64::MAX,
        false,
        shamir_query_types::wire::WireFault::code(
            shamir_query_types::wire::WireFaultCode::WalDurability,
        ),
    )
    .with_visibility(visibility);
    let bytes = wire_encode(&DbResponse::TxCommitted {
        transaction: transaction.clone(),
    })
    .unwrap();
    let decoded: DbResponse = wire_decode(&bytes).unwrap();
    let DbResponse::TxCommitted { transaction: info } = decoded else {
        panic!("wrong response: {decoded:?}");
    };
    assert_eq!(
        CommitResult::from_transaction(info).unwrap(),
        CommitResult::Committed {
            transaction,
            visibility,
        },
    );
}

#[test]
fn abort_keeps_its_typed_outcome_classification() {
    // Each abort classification keeps its own numeric fault: `reason`
    // carries it and `abort_code` mirrors the code; no commit version and
    // no visibility observation.
    for (code, expected) in [
        (
            shamir_query_types::wire::WireFaultCode::TxConflict,
            shamir_query_types::wire::WireFaultCode::TxConflict,
        ),
        (
            shamir_query_types::wire::WireFaultCode::WalRequiresReopen,
            shamir_query_types::wire::WireFaultCode::WalRequiresReopen,
        ),
        (
            shamir_query_types::wire::WireFaultCode::WalRetentionExceeded,
            shamir_query_types::wire::WireFaultCode::WalRetentionExceeded,
        ),
    ] {
        let result = CommitResult::from_transaction(TransactionInfo::aborted(
            9,
            shamir_query_types::wire::WireFault::code(code),
        ));
        let Err(ClientError::TransactionOutcome(info)) = result else {
            panic!("expected noncommitted outcome: {result:?}");
        };
        assert_eq!(info.status, TransactionStatus::Aborted);
        let fault = info
            .reason
            .as_ref()
            .expect("aborted carries a reason fault");
        assert_eq!(fault.code, expected);
        assert_eq!(fault.repo, None);
        assert_eq!(info.abort_code, Some(expected as u64));
        assert_eq!(info.commit_version, None);
        assert_eq!(info.visibility, None);
    }
}

#[test]
fn typed_errors_use_wire_fields_not_message_parsing() {
    let response = DbResponse::AsOfVisibilityTimeout {
        fault: Box::new(WireFault::code(WireFaultCode::Validation)),
        requested: u64::MAX,
        visible_through: 9_007_199_254_740_992,
        blocking_version: 9_007_199_254_740_993,
    };
    let result = crate::visibility::map_response(response);
    assert!(
        matches!(
            result,
            Err(ClientError::AsOfVisibilityTimeout {
                requested: u64::MAX,
                visible_through: 9_007_199_254_740_992,
                blocking_version: 9_007_199_254_740_993,
                ..
            })
        ),
        "{result:?}",
    );
    let bytes = wire_encode(&DbResponse::Error {
        fault: Box::new(WireFault::code(WireFaultCode::Internal)),
    })
    .unwrap();
    let decoded: DbResponse = wire_decode(&bytes).unwrap();
    let mapped = crate::visibility::map_response(decoded).unwrap_err();
    assert!(matches!(
        mapped,
        ClientError::Db { code, message, .. }
            if code == "internal" && message == "an internal server error occurred (internal)"
    ));

    for (fault, expected_code) in [
        (WireFaultCode::Validation, "validation"),
        (WireFaultCode::AccessDenied, "access_denied"),
        (WireFaultCode::UnsupportedOperation, "unsupported_operation"),
        (WireFaultCode::Internal, "internal"),
    ] {
        let result = crate::visibility::map_response(DbResponse::Error {
            fault: Box::new(WireFault::code(fault)),
        })
        .unwrap_err();
        assert!(
            matches!(&result, ClientError::Db { code, .. } if code == expected_code),
            "unexpected mapping for {expected_code}: {result:?}"
        );
    }
}

// RV-WAL-3B29232E: indeterminate outcomes keep TransactionOutcome error
// classification across a wire round-trip.
#[test]
fn rv_wal_3b29232e_indeterminate_keeps_error_classification() {
    let info = TransactionInfo::indeterminate(9, 100, 9);
    let result = CommitResult::from_transaction(info.clone());
    let Err(ClientError::TransactionOutcome(outcome)) = result else {
        panic!("expected indeterminate outcome error: {result:?}");
    };
    assert_eq!(outcome.status, TransactionStatus::Indeterminate);
    assert_eq!(outcome.commit_version, Some(9));

    let bytes = wire_encode(&DbResponse::TxCommitted {
        transaction: info.clone(),
    })
    .unwrap();
    let decoded: DbResponse = wire_decode(&bytes).unwrap();
    let DbResponse::TxCommitted { transaction } = decoded else {
        panic!("wrong response");
    };
    assert_eq!(transaction, info);
    assert!(matches!(
        CommitResult::from_transaction(transaction),
        Err(ClientError::TransactionOutcome(_))
    ));
}

/// The two PR3 success kinds pass through BY NAME (`Status` / `Record` are
/// explicit arms of `map_response`, not the catch-all): the value comes
/// back unchanged, so a caller never has to unwrap a `Db` error for them.
#[test]
fn status_and_record_pass_through() {
    let status = OperatorStatus {
        server_version: "0.1.0-test".into(),
        format_epoch: 4,
        stamp_outcome: StatusStampOutcome::Unchanged,
        uptime_ms: 12,
        role: StatusRole::Follower,
        node_id: Some("node-7".into()),
        replication: Vec::new(),
        repositories: Vec::new(),
    };
    let mapped = crate::visibility::map_response(DbResponse::Status {
        status: status.clone(),
    })
    .expect("a status reply is a success kind");
    assert!(
        matches!(mapped, DbResponse::Status { status: ref got } if *got == status),
        "status must pass through unchanged: {mapped:?}"
    );

    let mapped = crate::visibility::map_response(DbResponse::Record {
        record: QueryRecord::Direct(QueryValue::Null),
    })
    .expect("a record reply is a success kind");
    assert!(
        matches!(
            mapped,
            DbResponse::Record {
                record: QueryRecord::Direct(QueryValue::Null)
            }
        ),
        "record must pass through unchanged: {mapped:?}"
    );
}

#[test]
fn aborted_outcome_surfaces_the_typed_abort_reason_in_client_error() {
    for reason in [
        TransactionAbortReason::Validation,
        TransactionAbortReason::TxConflict,
        TransactionAbortReason::CallInTxNotSupported,
        TransactionAbortReason::WalDurability,
        TransactionAbortReason::SkipAborted,
    ] {
        let info = TransactionInfo::aborted_reason(9, reason);
        let decoded: TransactionInfo = wire_decode(&wire_encode(&info).unwrap()).unwrap();
        let result = CommitResult::from_transaction(decoded);
        let Err(ClientError::TransactionOutcome(outcome)) = result else {
            panic!("expected noncommitted outcome: {result:?}");
        };
        assert_eq!(outcome.abort_reason(), Some(reason));
        let err = ClientError::TransactionOutcome(outcome);
        assert_eq!(err.abort_reason(), Some(reason));
        assert_eq!(err.abort_reason_code(), Some(reason.code()));
    }
}
