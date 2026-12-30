//! What an `error` says of the request: nothing of it is left, all of it, or
//! nobody knows.

use shamir_query_types::wire::WireFaultCode as Code;

use super::refusals::{
    batch, body, check, in_transaction, nested, refusal, transactional, CANCEL, CREATE, INSERT,
    READ, SUBSCRIBE,
};
use crate::tests::cases::request_of;
use crate::tests::replies::support::{named, plan_of};
use crate::{render, Ids, NamedErrorKind, Outcome};

const COMMIT: &str = r#"{
    "op": "tx_commit",
    "query_version": 5,
    "db": "app",
    "tx_handle": 9
}"#;

#[test]
fn a_request_that_changes_nothing() {
    for request in [r#"{"op": "ping"}"#, &batch(&[READ, READ])] {
        check(request, Code::Internal, Outcome::NotApplied, false);
        check(request, Code::Timeout, Outcome::NotApplied, false);
        check(request, Code::LockTimeout, Outcome::NotApplied, true);
    }
}

/// One error answers all of a batch whose operations commit one by one.
#[test]
fn a_batch_that_writes_operation_by_operation() {
    let request = &batch(&[INSERT, INSERT]);
    for code in [
        Code::Validation,
        Code::MissingRequired,
        Code::ServerBusy,
        Code::LockTimeout,
        Code::AsOfFutureVersion,
        Code::WriteCommittedVisibilityPending,
        Code::UnknownRepoScope,
        Code::UnknownTable,
        Code::AccessDenied,
        Code::InvalidRequest,
        Code::Internal,
        Code::Cancelled,
    ] {
        check(request, code, Outcome::Unknown, false);
    }
    // Given before the first operation runs.
    for (code, retryable) in [
        (Code::DictionaryMismatch, false),
        (Code::ReadOnlyReplica, false),
        (Code::PermissionDenied, false),
        (Code::SchemaMigrationInProgress, true),
    ] {
        check(request, code, Outcome::NotApplied, retryable);
    }
    // The static check of the scopes names the operation, a later one does not.
    let error = named(request, &refusal(Code::UnknownRepoScope, true)).unwrap();
    assert_eq!(error["outcome"], "not_applied", "{error:#}");
}

#[test]
fn a_batch_with_administrative_writes() {
    let request = &batch(&[CREATE, INSERT]);
    check(request, Code::PermissionDenied, Outcome::NotApplied, false);
    // An administrative write is refused with it in its turn.
    let code = Code::SchemaMigrationInProgress;
    check(request, code, Outcome::Unknown, false);
    // It commits on its own, in a transaction too.
    for request in [
        transactional(&[INSERT, CREATE]),
        in_transaction(&[INSERT, CREATE]),
    ] {
        check(&request, Code::Validation, Outcome::Unknown, false);
    }
    // The transaction is over before the first operation.
    let request = &in_transaction(&[INSERT, CREATE]);
    check(request, Code::TxNotFound, Outcome::NotApplied, false);
}

#[test]
fn a_request_that_applies_as_a_whole() {
    let inner = nested(&body(&[INSERT, INSERT], r#""transactional": true,"#));
    let alone = nested(&body(&[INSERT], ""));
    for request in [
        batch(&[INSERT]),
        batch(&[&inner]),
        batch(&[&alone]),
        transactional(&[INSERT, INSERT]),
    ] {
        check(&request, Code::Validation, Outcome::NotApplied, false);
        check(&request, Code::ServerBusy, Outcome::NotApplied, true);
        // It ran, or nobody can tell.
        for code in [
            Code::ResultTooLarge,
            Code::Cancelled,
            Code::Internal,
            Code::Timeout,
            Code::WalOutcomeUnknown,
            Code::WalRequiresReopen,
            Code::WalDurability,
        ] {
            check(&request, code, Outcome::Unknown, false);
        }
        let code = Code::WriteCommittedVisibilityPending;
        check(&request, code, Outcome::Applied, false);
    }
}

/// The subscriptions start when the writes beside them are committed, and one
/// error answers both.
#[test]
fn a_subscription_beside_a_write() {
    let request = &transactional(&[INSERT, SUBSCRIBE]);
    for code in [
        Code::UnknownTable,
        Code::ServerBusy,
        Code::ResultTooLarge,
        Code::WriteCommittedVisibilityPending,
    ] {
        check(request, code, Outcome::Unknown, false);
    }
    check(request, Code::UniqueViolation, Outcome::NotApplied, false);
    // Without a write nothing is left.
    for request in [batch(&[SUBSCRIBE]), transactional(&[READ, SUBSCRIBE])] {
        check(&request, Code::UnknownTable, Outcome::NotApplied, false);
        check(&request, Code::ServerBusy, Outcome::NotApplied, true);
    }
}

/// These run other operations, or a function that does.
#[test]
fn one_operation_that_does_not_apply_as_a_whole() {
    let two = nested(&body(&[INSERT, INSERT], ""));
    let each = body(&[INSERT], "");
    let each = format!(r#"{{"over": [1, 2], "bind_row": "row", "for_each": {each}}}"#);
    for entry in [r#"{"call": "report", "params": []}"#, &two, &each] {
        let request = &batch(&[entry]);
        check(request, Code::Validation, Outcome::Unknown, false);
        check(request, Code::PermissionDenied, Outcome::NotApplied, false);
    }
    // The function gives them too, for a request of its own.
    let call = &batch(&[r#"{"call": "report", "params": []}"#]);
    for code in [Code::DictionaryMismatch, Code::SchemaMigrationInProgress] {
        check(call, code, Outcome::Unknown, false);
    }
}

/// The writes only wait for the commit. A refused operation can spoil the
/// transaction, and then the same request is refused for good.
#[test]
fn a_batch_in_an_open_transaction() {
    let request = &in_transaction(&[INSERT, INSERT]);
    for code in [
        Code::Validation,
        Code::ResultTooLarge,
        Code::Cancelled,
        Code::LockTimeout,
        Code::TxConflict,
        Code::TxRollbackOnly,
    ] {
        check(request, code, Outcome::NotApplied, false);
    }
    for code in [Code::Internal, Code::WalRequiresReopen] {
        check(request, code, Outcome::Unknown, false);
    }
    // It was not let in.
    check(request, Code::ServerBusy, Outcome::NotApplied, true);
    let request = &in_transaction(&[READ]);
    check(request, Code::LockTimeout, Outcome::NotApplied, false);
    check(request, Code::ServerBusy, Outcome::NotApplied, true);
}

/// A refused commit is never repeated: the transaction is over, or it is refused
/// again.
#[test]
fn a_commit_that_is_refused() {
    for code in [
        Code::TxRollbackOnly,
        Code::ReadOnlyReplica,
        Code::VisibilityWaitInvalid,
    ] {
        check(COMMIT, code, Outcome::NotApplied, false);
    }
    // An earlier commit, whose reply was lost, may have ended the transaction.
    for code in [
        Code::TxNotFound,
        Code::AccessDenied,
        Code::TxWrongDb,
        Code::InvalidRequest,
        Code::ServerBusy,
        Code::Internal,
    ] {
        check(COMMIT, code, Outcome::Unknown, false);
    }
}

/// They change something, and twice no more than once: unlike the clients this
/// crate does not say that nothing happened.
#[test]
fn a_batch_that_can_be_repeated() {
    let request = &batch(&[CANCEL, READ]);
    check(request, Code::UnknownTable, Outcome::Unknown, false);
    check(request, Code::LockTimeout, Outcome::Unknown, true);
    let request = &batch(&[CANCEL]);
    check(request, Code::PermissionDenied, Outcome::NotApplied, false);
    check(request, Code::NotFound, Outcome::Unknown, false);
}

#[test]
fn a_code_of_a_newer_server() {
    let reply = [0x81, 14, 0x81, 0, 114];
    for (request, expected) in [
        (batch(&[INSERT]), "unknown"),
        (batch(&[READ]), "not_applied"),
    ] {
        let error = named(&request, &reply).unwrap();
        assert_eq!(error["outcome"], expected, "{error:#}");
        assert_eq!(error["retryable"], false, "{error:#}");
    }
}

/// A read of the past that waited too long, behind a write in the same batch.
#[test]
fn a_timeout_with_a_form_of_its_own() {
    // {2: {0: {0: 33}, 1: 9, 2: 7, 3: 8}}
    let reply = [0x81, 2, 0x84, 0, 0x81, 0, 33, 1, 9, 2, 7, 3, 8];
    for (request, outcome) in [
        (batch(&[INSERT, READ]), Outcome::Unknown),
        (batch(&[READ]), Outcome::NotApplied),
    ] {
        let named = named(&request, &reply).unwrap();
        assert_eq!(named["kind"], "as_of_visibility_timeout");
        assert_eq!(named["outcome"], outcome.as_str(), "{named:#}");
        assert_eq!(named["retryable"], false);
        let rendered = render(&plan_of(&request), &reply, &Ids::new(), 0);
        assert_eq!(rendered.outcome, outcome);
    }
}

/// The outcome is there whatever became of the text.
#[test]
fn the_outcome_of_a_reply_without_a_text() {
    let write = plan_of(&request_of(&format!("{{\"a\": {INSERT}}}")));
    let read = plan_of(&request_of(&format!("{{\"a\": {READ}}}")));
    // {3: {0: {0: 1, 1: {0: {1: [{22: {0: h'{2: nil}'}}]}}, 2: [], 4: 5}}}
    let mut reply = vec![0x81, 3, 0x81, 0, 0x84, 0, 1, 1, 0x81, 0];
    reply.extend([0x81, 1, 0x91, 0x81, 22, 0x81, 0, 0xc4, 5]);
    reply.extend([0x81, 0xc4, 1, 2, 0xc0, 2, 0x90, 4, 5]);
    // The id 2 has no name.
    let unnamed = render(&write, &reply, &Ids::new(), 1 << 10);
    assert_eq!(unnamed.outcome, Outcome::Applied);
    assert_eq!(unnamed.text.unwrap_err().kind, NamedErrorKind::Name);
    // A success that is over the limit.
    let over = render(
        &write,
        &[0x81, 6, 0x82, 0, 0xa1, b'a', 1, 0xc3],
        &Ids::new(),
        9,
    );
    assert_eq!(over.outcome, Outcome::Applied);
    assert_eq!(over.text.unwrap_err().kind, NamedErrorKind::Limit);
    // What is cut off says nothing.
    let end = reply.len() - 1;
    for (plan, outcome) in [(&write, Outcome::Unknown), (&read, Outcome::NotApplied)] {
        for damaged in [&reply[..end], &reply[..3], &[]] {
            let rendered = render(plan, damaged, &Ids::new(), 1 << 10);
            assert_eq!(rendered.outcome, outcome, "{damaged:?}");
            assert!(rendered.text.is_err(), "{damaged:?}");
        }
    }
}

/// `{19: {2: {0: 1, 1: code}}}`: the leader refuses in a form of its own.
#[test]
fn the_refusal_of_a_leader() {
    let plan = plan_of(
        r#"{
            "op": "repl",
            "variant": "hello",
            "proto_ver": 1,
            "node_id": "n"
        }"#,
    );
    let of = |code: Code| {
        let reply = [0x81, 19, 0x81, 2, 0x82, 0, 1, 1, code as u8];
        render(&plan, &reply, &Ids::new(), 1 << 10).outcome
    };
    assert_eq!(of(Code::AccessDenied), Outcome::NotApplied);
    assert_eq!(of(Code::Internal), Outcome::Unknown);
}
