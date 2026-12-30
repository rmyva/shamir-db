//! Administrative operations and requests. Most have more than one step, so only
//! a code from before the first step says that nothing happened.

use shamir_query_types::wire::WireFaultCode as Code;

use super::refusals::{check, refusal};
use crate::reply::guarded;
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
        ("drop_db", Code::StillReferenced, false),
        ("drop_table", Code::SchemaMigrationInProgress, true),
        ("rename_index", Code::CrossFamilyCollision, false),
        // A backup runs.
        ("rename_index", Code::TxConflict, true),
        ("set_table_schema", Code::VersionConflict, false),
        ("set_table_schema", Code::RepositoryReplaced, false),
        ("create_function", Code::AccessDenied, false),
        ("start_export", Code::OnlineExportScopeUnavailable, true),
        ("alter_repo", Code::ReadOnlyReplica, false),
    ] {
        let request = request(&cases, name);
        check(request, code, Outcome::NotApplied, retryable);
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
        Code::PermissionDenied,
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
        Code::DictionaryMismatch,
        Code::SchemaMigrationFollowerReadOnly,
        Code::SchemaMigrationPredecessorMismatch,
        Code::SchemaMigrationChecksumMismatch,
    ] {
        check(request, code, Outcome::NotApplied, false);
    }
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
    for name in guarded() {
        let is_known = known.iter().any(|def| def.variant(name).is_some());
        assert!(is_known, "{name} is no operation");
    }
}
