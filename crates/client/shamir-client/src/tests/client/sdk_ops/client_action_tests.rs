//! Retry, recovery action and unknown outcome, pinned against the tables of
//! the TypeScript client (`core/support/errors.ts`).

use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::cursor::create_cursor;
use shamir_query_builder::ddl;
use shamir_query_builder::query::Query;
use shamir_query_types::batch::{TransactionInfo, TransactionStatus};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, WireFault, WireFaultCode};

use crate::error::fault_words;
use crate::{ClientAction, ClientError, CloseCause, LostOutcome};

/// `RETRYABLE_ERROR_CODES` of TypeScript.
const RETRYABLE: [&str; 13] = [
    "lock_timeout",
    "tx_conflict",
    "read_only_replica",
    "wal_retention_exceeded",
    "server_busy",
    "online_export_scope_unavailable",
    "index_drain_in_progress",
    "table_rename_in_progress",
    "schema_migration_in_progress",
    "schema_migration_follower_read_only",
    "tx_handle_conflict",
    "online_backup_follower_read_only",
    "cursor_id_conflict",
];

/// `FAULT_CODE_CLIENT_ACTION` of TypeScript.
const ACTIONS: [(&str, &str); 73] = [
    ("unknown_db", "correct_or_refresh_selection"),
    ("unknown_repo", "correct_or_refresh_selection"),
    ("unknown_table", "refresh_schema_or_correct_table"),
    ("cursor_not_found", "discard_handle"),
    ("not_found", "refresh_handle"),
    ("exists", "inspect_or_idempotent"),
    ("still_referenced", "remove_dependencies_or_cascade"),
    ("online_export_not_found", "discard_handle"),
    ("online_export_unavailable", "check_availability"),
    ("online_export_already_running", "inspect_or_wait_job"),
    ("online_export_scope_unavailable", "refresh_or_backoff"),
    ("backup_already_running", "inspect_or_wait_job"),
    ("backup_unavailable", "check_availability"),
    ("replication_destination_bound", "resolve_binding"),
    ("replication_destination_quarantined", "quarantine_recovery"),
    ("pending_creation_barrier", "finish_pending_creation"),
    ("index_drain_in_progress", "wait_for_transition"),
    ("table_rename_in_progress", "wait_for_transition"),
    ("server_shutting_down", "reconnect_and_reconcile"),
    ("result_too_large", "reduce_result_size"),
    ("schema_migration_in_progress", "wait_for_transition"),
    ("schema_migration_in_doubt", "reconcile_migration"),
    (
        "schema_migration_checksum_mismatch",
        "correct_migration_set",
    ),
    ("schema_migration_gap", "correct_migration_set"),
    ("schema_migration_predecessor_mismatch", "refresh_state"),
    ("schema_migration_follower_read_only", "connect_to_primary"),
    (
        "schema_migration_durability_unavailable",
        "check_availability",
    ),
    (
        "schema_migration_postcondition_failed",
        "reconcile_migration",
    ),
    (
        "schema_migration_identity_mismatch",
        "correct_or_refresh_selection",
    ),
    (
        "schema_migration_operation_deferred",
        "correct_migration_set",
    ),
    ("server_busy", "retry_with_backoff"),
    ("user_exists", "inspect_or_idempotent"),
    ("tx_not_found", "discard_handle"),
    ("tx_too_large", "discard_handle"),
    ("tx_handle_conflict", "retry_with_backoff"),
    ("timeout", "inspect_or_idempotent"),
    ("lock_timeout", "retry_with_backoff"),
    ("read_only_replica", "connect_to_primary"),
    ("online_backup_follower_read_only", "connect_to_primary"),
    ("permission_denied", "check_privileges"),
    ("hmac_required", "sign_request"),
    ("hmac_mismatch", "sign_request"),
    ("invalid_owner", "correct_or_refresh_selection"),
    ("backup_invalid_destination", "correct_or_refresh_selection"),
    ("backup_io_error", "check_availability"),
    ("nesting_too_deep", "simplify_request"),
    ("missing_required", "correct_record"),
    ("type_mismatch", "correct_record"),
    ("out_of_range", "correct_record"),
    ("not_in_enum", "correct_record"),
    ("wrong_length", "correct_record"),
    ("too_short", "correct_record"),
    ("too_long", "correct_record"),
    ("null_not_allowed", "correct_record"),
    ("bad_format", "correct_record"),
    ("compare_violation", "correct_record"),
    ("fk_requires_index", "create_index"),
    ("unique_requires_index", "create_index"),
    ("rename_index_failed", "refresh_state"),
    ("cross_family_collision", "correct_or_refresh_selection"),
    ("repository_replaced", "refresh_state"),
    ("gateway_op_disallowed", "simplify_request"),
    ("invalid_username", "correct_or_refresh_selection"),
    ("tx_already_open", "discard_handle"),
    ("tx_wrong_db", "correct_or_refresh_selection"),
    ("tx_wrong_repo", "discard_handle"),
    ("unknown_repo_scope", "correct_or_refresh_selection"),
    ("buffer_config_no_effect", "correct_or_refresh_selection"),
    ("cursor_id_conflict", "retry_with_backoff"),
    ("unsupported_query_version", "check_availability"),
    ("transaction_aborted", "refresh_state"),
    ("tx_rollback_only", "rollback_and_restart"),
    ("as_of_below_history_floor", "correct_or_refresh_selection"),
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
fn every_wire_code_follows_the_typescript_tables() {
    assert_eq!(WireFaultCode::all().count(), 110, "closed code space");
    assert_eq!(
        fault_words(WireFaultCode::TableRenameInProgress),
        "the table is frozen while a rename rebuilds it; retry after it completes"
    );
    for code in WireFaultCode::all() {
        let words = fault_words(code);
        assert!(!words.is_empty(), "{} has no fault words", code.label());
        assert_ne!(
            words,
            "an unknown server fault occurred; the request outcome is not stated",
            "{} must have dedicated fault words",
            code.label()
        );
        let label = code.label();
        let error = db(label);
        assert_eq!(error.is_retryable(), RETRYABLE.contains(&label), "{label}");
        let action = ACTIONS
            .iter()
            .find(|(name, _)| *name == label)
            .map(|(_, action)| *action);
        assert_eq!(error.client_action().map(|a| a.as_str()), action, "{label}");
    }
    for label in RETRYABLE {
        assert!(db(label).is_retryable(), "{label}");
    }
}

// Red before: the typed refusal named no action.
#[test]
fn the_typed_history_floor_names_the_same_action_as_the_wire_code() {
    let typed = ClientError::AsOfBelowHistoryFloor {
        message: String::new(),
    };
    assert_eq!(
        typed.client_action().map(|a| a.as_str()),
        Some("correct_or_refresh_selection")
    );
}

#[test]
fn a_write_with_an_unknown_outcome_is_not_retryable() {
    let unknown = [
        ClientError::RequestTimeout(Duration::from_secs(1), LostOutcome::Unknown),
        ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::Unknown),
        ClientError::Server {
            code: "internal_error".into(),
            outcome: LostOutcome::Unknown,
        },
        ClientError::Server {
            code: "application_error".into(),
            outcome: LostOutcome::Unknown,
        },
        db("wal_outcome_unknown"),
        db("wal_durability"),
        db("schema_migration_in_doubt"),
        ClientError::Db {
            code: "future_fault_name".into(),
            message: "new fault".into(),
            fault: None,
            outcome: LostOutcome::Unknown,
        },
        db("unknown_fault(65535)"),
        ClientError::Server {
            code: "future_envelope_code".into(),
            outcome: LostOutcome::Unknown,
        },
        ClientError::RestStatus {
            status: 503,
            outcome: LostOutcome::Unknown,
        },
        db("internal"),
        db("timeout"),
        ClientError::TransactionOutcome(Box::new(TransactionInfo::indeterminate(1, 2, 3))),
    ];
    for error in unknown {
        assert!(error.is_outcome_unknown(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }

    let mut read = Batch::new();
    read.query("r", Query::from("items").unwrap_build());
    let read = execute(&mut read);
    let read_unknown_fault = db("unknown_fault(65535)").of_request(&read);
    assert!(
        !read_unknown_fault.is_outcome_unknown(),
        "{read_unknown_fault}"
    );
    assert!(!read_unknown_fault.is_retryable(), "{read_unknown_fault}");

    let mut batch = Batch::new();
    batch.create_db("d", ddl::create_db("shop"));
    let request = execute(&mut batch);
    let write_unknown_fault = db("unknown_fault(65535)").of_request(&request);
    assert!(
        write_unknown_fault.is_outcome_unknown(),
        "{write_unknown_fault}"
    );
    assert!(!write_unknown_fault.is_retryable(), "{write_unknown_fault}");
}

#[test]
fn a_ping_refusal_with_an_unknown_code_is_not_applied() {
    let ping = db("unknown_fault(65535)").of_request(&DbRequest::Ping);
    assert!(!ping.is_outcome_unknown(), "{ping}");
    assert!(!ping.is_retryable(), "{ping}");
}

#[test]
fn a_refusal_is_a_known_outcome() {
    let known = [
        db("access_denied"),
        db("version_conflict"),
        db("write_committed_visibility_pending"),
    ];
    for error in known {
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    for code in ["session_expired", "session_invalidated", "rate_limited"] {
        let error = ClientError::Server {
            code: code.into(),
            outcome: LostOutcome::Unknown,
        };
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    assert!(ClientError::ConnectTimeout(Duration::from_secs(1)).is_retryable());
}

#[test]
fn an_aborted_commit_is_retryable_by_its_reason() {
    let aborted = |code| {
        let info = TransactionInfo::aborted(7, WireFault::code(code));
        assert_eq!(info.status, TransactionStatus::Aborted);
        ClientError::TransactionOutcome(Box::new(info))
    };
    let conflict = aborted(WireFaultCode::TxConflict);
    assert!(conflict.is_retryable());
    assert!(!conflict.is_outcome_unknown());
    assert!(!aborted(WireFaultCode::UniqueViolation).is_retryable());
    assert_eq!(
        aborted(WireFaultCode::UnknownTable)
            .client_action()
            .map(|a| a.as_str()),
        Some("refresh_schema_or_correct_table")
    );
}

#[test]
fn a_version_conflict_and_a_lost_cursor_are_asked_by_name() {
    assert!(db("version_conflict").is_version_conflict());
    assert!(!db("tx_conflict").is_version_conflict());
    assert!(db("cursor_not_found").is_cursor_handle_lost());
    assert!(db("cursor_expired").is_cursor_handle_lost());
    assert!(!db("not_found").is_cursor_handle_lost());
}

fn execute(batch: &mut Batch) -> DbRequest {
    DbRequest::Execute {
        query_version: 1,
        db: "app".into(),
        batch: batch.try_build().expect("batch"),
    }
}

#[test]
fn a_read_that_lost_its_reply_leaves_nothing_unknown() {
    let mut reads = Batch::new();
    reads.query("r", Query::from("items").unwrap_build());
    let mut writes = Batch::new();
    writes.query("r", Query::from("items").unwrap_build());
    writes.create_db("d", ddl::create_db("shop"));
    let read = execute(&mut reads);
    let write = execute(&mut writes);
    let cursor = create_cursor(
        "app",
        Query::from("items").unwrap_build(),
        10,
        "main",
        [0; 16],
    );

    let lost = || {
        [
            ClientError::RequestTimeout(Duration::from_secs(1), LostOutcome::Unknown),
            ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::Unknown),
            ClientError::Server {
                code: "application_error".into(),
                outcome: LostOutcome::Unknown,
            },
        ]
    };
    for error in lost() {
        let error = error.of_request(&read);
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    for error in lost() {
        let error = error.of_request(&cursor);
        assert!(error.is_outcome_unknown(), "create cursor: {error}");
        assert!(!error.is_retryable(), "create cursor: {error}");
    }
    for error in lost() {
        let error = error.of_request(&write);
        assert!(error.is_outcome_unknown(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }
    // As in TypeScript, only the timeout of a read is retryable.
    let [timeout, closed, envelope] = lost().map(|error| error.of_request(&DbRequest::Ping));
    assert!(timeout.is_retryable());
    assert!(!timeout.is_outcome_unknown());
    assert!(!closed.is_retryable());
    assert!(!closed.is_outcome_unknown());
    assert!(!envelope.is_retryable());
    assert!(!envelope.is_outcome_unknown());
}

#[test]
fn what_was_never_sent_has_a_known_outcome() {
    let closed = ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::NothingApplied);
    assert!(!closed.is_outcome_unknown());
    let unreachable = ClientError::RestNotSent {
        detail: "refused".into(),
    };
    assert!(!unreachable.is_outcome_unknown());
    assert!(unreachable.is_retryable());
}

#[test]
fn a_rest_status_answers_as_in_typescript() {
    let refused = |status| ClientError::RestStatus {
        status,
        outcome: LostOutcome::NothingApplied,
    };
    for status in [408, 429, 503] {
        assert!(refused(status).is_retryable(), "{status}");
        assert!(!refused(status).is_outcome_unknown(), "{status}");
    }
    assert!(!refused(401).is_retryable());
    assert!(ClientError::RestStatus {
        status: 500,
        outcome: LostOutcome::Unknown,
    }
    .is_outcome_unknown());
    assert!(ClientError::Server {
        code: "rate_limited".into(),
        outcome: LostOutcome::Unknown,
    }
    .is_retryable());
}

fn refused(request: &DbRequest, code: &str) -> ClientError {
    db(code).of_request(request)
}

#[test]
fn unlisted_write_requests_are_unknown_on_lost_reply_and_keep_atomic_refusals_known() {
    let commit = DbRequest::TxCommit {
        query_version: 1,
        visibility_wait: None,
        db: "app".into(),
        tx_handle: 7,
    };
    let begin = DbRequest::TxBegin {
        query_version: 1,
        db: "app".into(),
        repo: "main".into(),
        isolation: None,
    };
    for request in [&commit, &begin] {
        assert_eq!(LostOutcome::of(request), LostOutcome::Unknown);

        let lost = ClientError::RequestTimeout(Duration::from_secs(1), LostOutcome::Unknown)
            .of_request(request);
        assert!(lost.is_outcome_unknown());

        let refused = db("unknown_table").of_request(request);
        assert!(!refused.is_outcome_unknown());
        let after_ops = db("result_too_large").of_request(request);
        assert!(after_ops.is_outcome_unknown());
    }
}

#[test]
fn a_refused_batch_that_applies_op_by_op_may_be_partly_applied() {
    let mut batch = Batch::new();
    batch.create_db("d", ddl::create_db("shop"));
    batch.rename_table("r", ddl::rename_table("a", "b").build());
    let request = execute(&mut batch);

    // Only an action that repeats the request is taken back.
    let correct = Some(ClientAction::RefreshSchemaOrCorrectTable);
    for (code, action) in [
        ("tx_conflict", None),
        ("lock_timeout", None),
        ("access_denied", None),
        ("unknown_table", correct),
    ] {
        let error = refused(&request, code);
        assert!(error.is_outcome_unknown(), "{code}");
        assert!(!error.is_retryable(), "{code}");
        assert_eq!(error.client_action(), action, "{code}");
    }
    // Given before any operation ran.
    for code in [
        "dictionary_mismatch",
        "read_only_replica",
        "permission_denied",
        "hmac_mismatch",
    ] {
        assert!(!refused(&request, code).is_outcome_unknown(), "{code}");
    }
}

#[test]
fn one_operation_or_one_transaction_stays_all_or_nothing() {
    let mut one = Batch::new();
    one.rename_table("r", ddl::rename_table("a", "b").build());
    let one = execute(&mut one);
    let conflict = refused(&one, "tx_conflict");
    assert!(!conflict.is_outcome_unknown());
    assert!(conflict.is_retryable());
    assert_eq!(
        refused(&one, "lock_timeout")
            .client_action()
            .map(|a| a.as_str()),
        Some("retry_with_backoff")
    );
    // Given after the operation ran.
    for code in ["result_too_large", "cancelled"] {
        assert!(refused(&one, code).is_outcome_unknown(), "{code}");
    }

    let mut staged = Batch::new();
    staged.transactional();
    staged.unsubscribe("a", 1);
    staged.unsubscribe("b", 2);
    assert!(!refused(&execute(&mut staged), "tx_conflict").is_outcome_unknown());
    // Administrative operations commit outside the transaction.
    let mut mixed = Batch::new();
    mixed.transactional();
    mixed.create_db("d", ddl::create_db("shop"));
    mixed.unsubscribe("a", 1);
    assert!(refused(&execute(&mut mixed), "tx_conflict").is_outcome_unknown());
}

#[test]
fn loops_and_nested_bodies_are_read_through() {
    let body = |ops: usize| {
        let mut inner = Batch::new();
        for slot in 0..ops {
            inner.unsubscribe(format!("u{slot}"), slot as u64);
        }
        inner.try_build().expect("inner batch")
    };
    let mut nested = Batch::new();
    nested.sub_batch_no_bind("n", body(1));
    assert!(!refused(&execute(&mut nested), "tx_conflict").is_outcome_unknown());
    let mut two = Batch::new();
    two.sub_batch_no_bind("n", body(2));
    assert!(refused(&execute(&mut two), "tx_conflict").is_outcome_unknown());
    let mut looped = Batch::new();
    looped.for_each("l", "x", 0, body(1));
    assert!(refused(&execute(&mut looped), "tx_conflict").is_outcome_unknown());
    let mut call = Batch::new();
    call.call("c", "f", Vec::<i64>::new());
    assert!(refused(&execute(&mut call), "tx_conflict").is_outcome_unknown());
}

#[test]
fn a_refusal_that_names_its_operation_ran_nothing() {
    let mut batch = Batch::new();
    batch.unsubscribe("a", 1);
    batch.unsubscribe("b", 2);
    let request = execute(&mut batch);
    assert!(refused(&request, "unknown_repo_scope").is_outcome_unknown());
    let mut fault = WireFault::code(WireFaultCode::UnknownRepoScope);
    fault.op_trace = Some(vec![OpSlot(0)]);
    let named = ClientError::Db {
        code: "unknown_repo_scope".into(),
        message: String::new(),
        fault: Some(Box::new(fault)),
        outcome: LostOutcome::NothingApplied,
    };
    assert!(!named.of_request(&request).is_outcome_unknown());

    let late = ClientError::AsOfVisibilityTimeout {
        code: "as_of_visibility_timeout".into(),
        message: String::new(),
        requested: 2,
        visible_through: 0,
        blocking_version: 1,
        outcome: LostOutcome::NothingApplied,
    };
    assert!(late.of_request(&request).is_outcome_unknown());
}

fn tx_execute(batch: &mut Batch) -> DbRequest {
    DbRequest::TxExecute {
        query_version: 1,
        db: "app".into(),
        tx_handle: 7,
        batch: batch.try_build().expect("batch"),
    }
}

#[test]
fn an_administrative_write_can_be_refused_in_progress_in_its_turn() {
    let mut admin = Batch::new();
    admin.create_db("d", ddl::create_db("shop"));
    admin.rename_table("r", ddl::rename_table("a", "b").build());
    let error = refused(&execute(&mut admin), "schema_migration_in_progress");
    assert!(error.is_outcome_unknown());
    assert!(!error.is_retryable());

    let mut data = Batch::new();
    data.unsubscribe("a", 1);
    data.unsubscribe("b", 2);
    let error = refused(&execute(&mut data), "schema_migration_in_progress");
    assert!(!error.is_outcome_unknown());
    assert!(error.is_retryable());

    let mut one = Batch::new();
    one.create_db("d", ddl::create_db("shop"));
    assert!(!refused(&execute(&mut one), "schema_migration_in_progress").is_outcome_unknown());
}

#[test]
fn a_transaction_batch_commits_its_administrative_writes_at_once() {
    let mut mixed = Batch::new();
    mixed.create_db("d", ddl::create_db("shop"));
    mixed.unsubscribe("a", 1);
    let mixed = tx_execute(&mut mixed);
    for code in ["tx_conflict", "cancelled", "schema_migration_in_progress"] {
        let error = refused(&mixed, code);
        assert!(error.is_outcome_unknown(), "{code}");
        assert!(!error.is_retryable(), "{code}");
    }
    assert!(!refused(&mixed, "permission_denied").is_outcome_unknown());

    let mut one = Batch::new();
    one.create_db("d", ddl::create_db("shop"));
    let one = tx_execute(&mut one);
    assert!(!refused(&one, "tx_conflict").is_outcome_unknown());
    assert!(refused(&one, "result_too_large").is_outcome_unknown());

    let mut staged = Batch::new();
    staged.unsubscribe("a", 1);
    staged.unsubscribe("b", 2);
    let staged = tx_execute(&mut staged);
    for code in ["tx_conflict", "cancelled"] {
        assert!(!refused(&staged, code).is_outcome_unknown(), "{code}");
    }
    assert!(!refused(&staged, "result_too_large").is_outcome_unknown());
    for code in ["wal_durability", "schema_migration_in_doubt"] {
        assert!(refused(&staged, code).is_outcome_unknown(), "{code}");
    }
}

#[test]
fn a_refusal_before_the_challenge_is_retryable() {
    // Built as the login does: the cause is appended to the context.
    let refused =
        |context: &str| ClientError::handshake_with(context, shamir_connect::Error::LoginRefused);
    assert!(refused("login refused before the challenge").is_retryable());
    assert!(!refused("login refused after the proof").is_retryable());
    assert!(!refused("login refused at session admission").is_retryable());
}

#[test]
fn an_unknown_envelope_code_leaves_a_write_in_doubt() {
    for code in [
        "internal_error",
        "application_error",
        "future_envelope_code",
    ] {
        let error = ClientError::Server {
            code: code.into(),
            outcome: LostOutcome::Unknown,
        };
        assert!(error.is_outcome_unknown(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }
    for code in ["session_expired", "session_invalidated", "rate_limited"] {
        let error = ClientError::Server {
            code: code.into(),
            outcome: LostOutcome::Unknown,
        };
        assert!(!error.is_outcome_unknown(), "{error}");
    }
}
