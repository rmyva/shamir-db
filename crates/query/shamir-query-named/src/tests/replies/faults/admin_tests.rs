//! Administrative operations and requests. Most have more than one step, so only
//! a code from before the first step says that nothing happened.

use shamir_query_types::batch::refusal::codes::GUARDS;
use shamir_query_types::wire::WireFaultCode as Code;

use super::refusals::{check, refusal, INSERT};
use crate::tables::tables;
use crate::tests::cases::{admin, ddl, migrations, roots, Case};
use crate::tests::replies::support::plan_of;
use crate::{render, Ids, Outcome};

fn cases() -> Vec<Case> {
    [ddl(), admin(), roots(), migrations()]
        .into_iter()
        .flatten()
        .collect()
}

/// The request of the case `name`, which holds this one operation.
fn request<'c>(cases: &'c [Case], name: &str) -> &'c str {
    let case = cases.iter().find(|case| case.name == name);
    &case.unwrap_or_else(|| panic!("no case {name}")).named
}

/// The operations with more than one step, and a code of the server from between
/// two of them.
#[test]
fn an_operation_that_stopped_half_way() {
    let cases = cases();
    for (name, code) in [
        // The user is there, its roles are not.
        ("dbrequest-create-scram-user", Code::InvalidRequest),
        ("create_user", Code::InvalidRequest),
        ("create_repo", Code::InvalidRequest),
        ("rename_db", Code::Validation),
        ("rename_repo", Code::Validation),
        // Some of the tables are gone.
        ("drop_db", Code::Internal),
        ("drop_repo", Code::Internal),
        ("alter_repo", Code::InvalidRequest),
        ("set_retention", Code::Validation),
        ("create_table", Code::InvalidRequest),
        ("create_table with a schema", Code::Internal),
        ("drop_table", Code::InvalidRequest),
        ("rename_table", Code::TxConflict),
        ("create_index", Code::InvalidRequest),
        ("drop_index", Code::InvalidRequest),
        // Both indexes are there.
        ("rename_index", Code::RenameIndexFailed),
        ("set_table_schema", Code::Internal),
        ("add_schema_rule", Code::Internal),
        ("remove_schema_rule", Code::Internal),
        ("create_function", Code::InvalidRequest),
        ("alter_function", Code::InvalidRequest),
        ("rename_function", Code::InvalidRequest),
        ("drop_function", Code::InvalidRequest),
        ("create_function_folder", Code::InvalidRequest),
        ("rename_function_folder", Code::InvalidRequest),
        ("create_validator", Code::InvalidRequest),
        ("rename_validator", Code::InvalidRequest),
        ("drop_validator", Code::InvalidRequest),
        ("bind_validator", Code::TxConflict),
        ("unbind_validator", Code::TxConflict),
        ("create_subscription", Code::InvalidRequest),
        ("alter_subscription", Code::InvalidRequest),
        ("drop_subscription", Code::InvalidRequest),
        // The row is stored, its flush failed.
        ("create_publication", Code::InvalidRequest),
        ("drop_publication", Code::InvalidRequest),
        ("create_replication_profile", Code::InvalidRequest),
        ("drop_replication_profile", Code::InvalidRequest),
        ("purge_history", Code::InvalidRequest),
        ("interner_touch", Code::InternerQuotaExceeded),
    ] {
        check(request(&cases, name), code, Outcome::Unknown, false);
    }
}

#[test]
fn an_operation_that_did_not_begin() {
    let cases = cases();
    for (name, code, retryable) in [
        ("dbrequest-create-scram-user", Code::UserExists, false),
        ("dbrequest-create-scram-user", Code::HmacMismatch, false),
        ("dbrequest-create-scram-user", Code::ServerBusy, true),
        ("dbrequest-set-superuser", Code::InvalidOwner, false),
        ("dbrequest-set-superuser", Code::ServerBusy, true),
        ("create_db", Code::AlreadyExists, false),
        ("create_repo", Code::UnsupportedOperation, false),
        ("drop_db", Code::StillReferenced, false),
        ("drop_db", Code::SchemaMigrationInDoubt, false),
        ("drop_table", Code::SchemaMigrationInProgress, true),
        ("drop_table", Code::ReplicationDestinationBound, false),
        ("drop_table", Code::TableRenameInProgress, true),
        ("create_index", Code::ReplicationDestinationBound, false),
        ("rename_index", Code::CrossFamilyCollision, false),
        // A backup runs.
        ("rename_index", Code::TxConflict, true),
        ("set_table_schema", Code::VersionConflict, false),
        ("set_table_schema", Code::RepositoryReplaced, false),
        ("create_function", Code::AccessDenied, false),
        ("start_backup", Code::BackupAlreadyRunning, false),
        ("start_export", Code::OnlineExportScopeUnavailable, true),
        ("alter_repo", Code::ReadOnlyReplica, false),
    ] {
        let request = request(&cases, name);
        check(request, code, Outcome::NotApplied, retryable);
    }
}

/// What people meet every day: a missing right, a name that is taken or not
/// there, a wrong value. Nothing is left, and it has to stay said.
#[test]
fn refusals_of_every_day() {
    let cases = cases();
    for (name, codes) in [
        ("create_db", &[Code::AlreadyExists][..]),
        ("create_repo", &[Code::AlreadyExists]),
        ("create_table", &[Code::AlreadyExists]),
        ("create_table with a schema", &[Code::FkRequiresIndex]),
        ("create_index", &[Code::AlreadyExists]),
        ("drop_db", &[Code::StillReferenced]),
        ("drop_repo", &[Code::StillReferenced]),
        ("drop_table", &[Code::StillReferenced]),
        ("drop_index", &[Code::NotFound]),
        ("rename_repo", &[Code::UnknownRepo]),
        ("rename_db", &[Code::UnknownDb]),
        (
            "set_table_schema",
            &[Code::Validation, Code::NotFound, Code::VersionConflict],
        ),
        ("add_schema_rule", &[Code::Validation, Code::NotFound]),
        ("create_function", &[]),
        ("drop_function", &[Code::StillReferenced]),
        ("create_validator", &[]),
        ("bind_validator", &[]),
        ("create_user", &[]),
        ("drop_user", &[Code::NotFound, Code::Validation]),
        ("grant_role", &[Code::NotFound]),
        ("chmod", &[]),
        ("chown", &[Code::InvalidOwner]),
    ] {
        let request = request(&cases, name);
        for code in [
            Code::AccessDenied,
            Code::PermissionDenied,
            Code::HmacRequired,
        ] {
            check(request, code, Outcome::NotApplied, false);
        }
        for code in codes {
            check(request, *code, Outcome::NotApplied, false);
        }
    }
    for (name, code) in [
        ("dbrequest-create-scram-user", Code::PermissionDenied),
        ("dbrequest-create-scram-user", Code::UserExists),
        ("dbrequest-create-scram-user", Code::InvalidUsername),
        ("dbrequest-set-superuser", Code::NotFound),
        (
            "dbrequest-change-password-verify-revoke-all",
            Code::AccessDenied,
        ),
        ("dbrequest-revoke-auth-key-user", Code::NotFound),
    ] {
        check(request(&cases, name), code, Outcome::NotApplied, false);
    }
}

/// The challenge of such a request is used up.
#[test]
fn a_request_that_can_not_be_sent_again() {
    let cases = cases();
    for name in [
        "dbrequest-change-password-verify-revoke-all",
        "dbrequest-add-auth-key-self",
    ] {
        let request = request(&cases, name);
        check(request, Code::ServerBusy, Outcome::NotApplied, false);
    }
}

/// It gives most codes between its steps too.
#[test]
fn a_migration() {
    let cases = cases();
    let request = request(&cases, "apply_application_schema_migration");
    for code in [
        Code::AccessDenied,
        Code::AlreadyExists,
        Code::SchemaMigrationInProgress,
        Code::SchemaMigrationGap,
        Code::SchemaMigrationOperationDeferred,
        Code::SchemaMigrationInDoubt,
    ] {
        check(request, code, Outcome::Unknown, false);
    }
    for code in [
        Code::PermissionDenied,
        Code::HmacRequired,
        Code::DictionaryMismatch,
        Code::SchemaMigrationFollowerReadOnly,
        Code::SchemaMigrationPredecessorMismatch,
        Code::SchemaMigrationChecksumMismatch,
    ] {
        check(request, code, Outcome::NotApplied, false);
    }
    // Behind a write the same refusal comes too late.
    let entries = format!("\"queries\": {{\"first\": {INSERT}, ");
    let behind = request.replacen("\"queries\": {", &entries, 1);
    assert_ne!(behind, request);
    check(&behind, Code::PermissionDenied, Outcome::Unknown, false);
}

/// Codes of any failure say the same of an operation, whichever it is.
#[test]
fn codes_that_prove_nothing() {
    let mut writes = 0;
    for case in [ddl(), admin()].into_iter().flatten() {
        let plan = plan_of(&case.named);
        let of = |code| render(&plan, &refusal(code, false), &Ids::new(), 0).outcome;
        let outcome = of(Code::Internal);
        for code in [
            Code::InvalidRequest,
            Code::Timeout,
            Code::Cancelled,
            Code::ResultTooLarge,
            Code::WalDurability,
            Code::WalRequiresReopen,
            Code::WriteCommittedVisibilityPending,
        ] {
            assert_eq!(of(code), outcome, "{}: {code:?}", case.name);
        }
        writes += usize::from(outcome == Outcome::Unknown);
    }
    assert!(writes > 50, "{writes} operations that write");
}

/// A name that is written wrong would guard nothing.
#[test]
fn the_guarded_operations_are_in_the_tables() {
    let tables = tables().unwrap();
    let known = ["BatchOp", "DbRequest"].map(|name| tables.enumeration(name).unwrap());
    for name in GUARDS.iter().flat_map(|guard| guard.of) {
        let is_known = known.iter().any(|def| def.variant(name).is_some());
        assert!(is_known, "{name} is no operation");
    }
}
