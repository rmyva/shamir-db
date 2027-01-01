//! Public-client checks for the Rust fault policy tables.

use std::time::Duration;

use shamir_query_types::wire::{DbRequest, WireFaultCode};

use crate::{ClientError, LostOutcome};

const NO_POLICY: [WireFaultCode; 35] = [
    WireFaultCode::InvalidRequest,
    WireFaultCode::UnknownFieldId,
    WireFaultCode::DictionaryMismatch,
    WireFaultCode::AccessDenied,
    WireFaultCode::InternerQuotaExceeded,
    WireFaultCode::BadSlot,
    WireFaultCode::Validation,
    WireFaultCode::UniqueViolation,
    WireFaultCode::FkViolation,
    WireFaultCode::UnsupportedOperation,
    WireFaultCode::Internal,
    WireFaultCode::ConflictingBinding,
    WireFaultCode::MissingBinding,
    WireFaultCode::AmbiguousOutput,
    WireFaultCode::WalDurability,
    WireFaultCode::VersionConflict,
    WireFaultCode::WalRequiresReopen,
    WireFaultCode::WalOutcomeUnknown,
    WireFaultCode::CommitAdmissionRefused,
    WireFaultCode::Cancelled,
    WireFaultCode::CallInTxNotSupported,
    WireFaultCode::UnboundParam,
    WireFaultCode::TxExpired,
    WireFaultCode::SkipAborted,
    WireFaultCode::AsOfFutureVersion,
    WireFaultCode::AsOfReopenRequired,
    WireFaultCode::VisibilityFutureVersion,
    WireFaultCode::VisibilityWaitInvalid,
    WireFaultCode::WriteCommittedVisibilityPending,
    WireFaultCode::ResyncRequired,
    WireFaultCode::AsOfVisibilityTimeout,
    WireFaultCode::CursorExpired,
    WireFaultCode::CursorLimitExceeded,
    WireFaultCode::CursorPageTooLarge,
    WireFaultCode::CursorTemporalNotSupported,
];

fn db(code: &str) -> ClientError {
    ClientError::Db {
        code: code.into(),
        message: String::new(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    }
}

#[test]
fn no_policy_codes_are_exactly_unretryable_and_actionless() {
    assert_eq!(NO_POLICY.len(), 35);
    let observed: Vec<_> = WireFaultCode::all()
        .filter(|code| {
            let error = db(code.label());
            !error.is_retryable() && error.client_action().is_none()
        })
        .collect();
    assert_eq!(observed.as_slice(), &NO_POLICY);

    for code in WireFaultCode::all() {
        let error = db(code.label());
        assert_eq!(
            !error.is_retryable() && error.client_action().is_none(),
            NO_POLICY.contains(&code),
            "{}",
            code.label()
        );
    }
}

#[test]
fn unknown_numeric_fault_outcome_uses_request_classification() {
    let refusal = ClientError::Db {
        code: "unknown_fault(65535)".into(),
        message: String::new(),
        fault: None,
        outcome: LostOutcome::Unknown,
    };
    let read = refusal.of_request(&DbRequest::Status);
    assert!(!read.is_outcome_unknown());
    assert!(!read.is_retryable());
    assert!(read.client_action().is_none());

    let write_request = DbRequest::TxCommit {
        query_version: 1,
        visibility_wait: None,
        db: "app".into(),
        tx_handle: 7,
    };
    let refusal = ClientError::Db {
        code: "unknown_fault(65535)".into(),
        message: String::new(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    }
    .of_request(&write_request);
    assert!(refusal.is_outcome_unknown());
    assert!(!refusal.is_retryable());
    assert!(refusal.client_action().is_none());
}

#[test]
fn connect_timeout_has_a_known_outcome() {
    let timeout = ClientError::ConnectTimeout(Duration::from_secs(1));
    assert!(!timeout.is_outcome_unknown());
    assert!(timeout.is_retryable());
}
