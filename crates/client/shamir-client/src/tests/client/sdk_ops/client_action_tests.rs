//! Retry, recovery action and unknown outcome, pinned against the tables of
//! the TypeScript client (`core/support/errors.ts`).

use std::time::Duration;

use shamir_query_builder::batch::{Batch, BuildError, Subscribe};
use shamir_query_builder::cursor::create_cursor;
use shamir_query_builder::ddl;
use shamir_query_builder::query::Query;
use shamir_query_types::batch::{TransactionInfo, TransactionStatus};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, WireFault, WireFaultCode};

use crate::error::{client_batch_error, fault_words};
use crate::receipts::Refusal;
use crate::{ClientAction, ClientError, CloseCause, LostOutcome, NamedBuildError};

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

/// As the client builds it, before the request is known.
fn db(code: &str) -> ClientError {
    ClientError::Db {
        code: code.into(),
        message: String::new(),
        fault: None,
        outcome: LostOutcome::of_code(WireFaultCode::from_label(code)),
    }
}

#[test]
fn every_wire_code_follows_the_typescript_tables() {
    assert_eq!(WireFaultCode::all().count(), 110, "closed code space");
    for code in WireFaultCode::all() {
        let words = fault_words(code);
        assert!(!words.is_empty(), "{} has no words", code.label());
        assert!(
            !words.starts_with("an unknown server fault"),
            "{} has no words of its own",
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
        // Red before: read as a proof that nothing was written.
        db("wal_requires_reopen"),
        db("schema_migration_postcondition_failed"),
        db("code_of_a_newer_server"),
        ClientError::RestStatus {
            status: 503,
            outcome: LostOutcome::Unknown,
        },
        db("internal"),
        ClientError::TransactionOutcome(Box::new(TransactionInfo::indeterminate(1, 2, 3))),
    ];
    for error in unknown {
        assert!(error.is_outcome_unknown(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }
}

#[test]
fn a_refusal_is_a_known_outcome() {
    let known = [
        db("access_denied"),
        db("version_conflict"),
        db("write_committed_visibility_pending"),
        // The deadline is asked before a commit and never after it.
        db("timeout"),
        db("schema_migration_in_doubt"),
        ClientError::Server {
            code: "session_expired".into(),
            outcome: LostOutcome::Unknown,
        },
        ClientError::ConnectTimeout(Duration::from_secs(1)),
    ];
    for error in known {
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
    assert!(!closed.is_retryable());
    assert!(!envelope.is_retryable());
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

    // Red before: a local refusal was a `Protocol` error, like a broken reply.
    for refused in [
        ClientError::not_sent("a request that cannot be built"),
        ClientError::from(NamedBuildError::Other("no such field".into())),
        client_batch_error(BuildError::SelfReference { alias: "a".into() }),
    ] {
        assert!(matches!(refused, ClientError::NotSent(_)), "{refused:?}");
        assert!(!refused.is_outcome_unknown(), "{refused}");
        assert!(!refused.is_retryable(), "{refused}");
    }
}

#[test]
fn a_step_before_the_request_keeps_prerequisite_reply_types() {
    let protocol = ClientError::Protocol("a reply of the dictionary".into()).before_sending();
    assert!(matches!(&protocol, ClientError::BeforeSending(source)
        if matches!(source.as_ref(), ClientError::Protocol(_))));
    assert!(!protocol.is_outcome_unknown());

    let decode =
        ClientError::from(rmp_serde::decode::Error::Syntax("bad body".into())).before_sending();
    assert!(matches!(decode, ClientError::BeforeSending(ref source)
        if matches!(source.as_ref(), ClientError::Decode(_))));
    assert!(!decode.is_outcome_unknown());

    let io = ClientError::Io(std::io::Error::new(
        std::io::ErrorKind::ConnectionReset,
        "reset",
    ))
    .before_sending();
    assert!(matches!(io, ClientError::BeforeSending(ref source)
        if matches!(source.as_ref(), ClientError::Io(_))));
    assert!(!io.is_outcome_unknown());

    let transport = ClientError::transport(
        "read dictionary",
        shamir_transport_tcp::framing::FrameError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset",
        )),
    )
    .before_sending();
    assert!(matches!(transport, ClientError::BeforeSending(_)));
    assert!(!transport.is_outcome_unknown());

    let refresh =
        ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::Unknown).refresh_failed();
    assert!(matches!(&refresh, ClientError::RefreshFailed(source)
        if matches!(source.as_ref(), ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::Unknown))));
    assert!(refresh
        .to_string()
        .starts_with("dictionary refresh failed after refusal:"));
    assert!(!refresh.is_outcome_unknown());

    let before_sending = ClientError::BeforeSending(Box::new(ClientError::ConnectionClosed(
        CloseCause::PeerEof,
        LostOutcome::Unknown,
    )));
    assert!(!before_sending.is_outcome_unknown());

    let db_refusal = db("internal").before_sending();
    assert!(matches!(
        db_refusal,
        ClientError::Db {
            ref code,
            outcome: LostOutcome::NothingApplied,
            ..
        } if code == "internal"
    ));
    assert!(!db_refusal.is_outcome_unknown());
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
fn requests_without_a_reply_are_unknown_and_refusals_follow_the_common_rule() {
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
    }
    // A refused commit may follow one whose reply was lost; a transaction that
    // did not open leaves nothing.
    for code in ["unknown_table", "result_too_large"] {
        assert!(refused(&commit, code).is_outcome_unknown(), "{code}");
        assert!(!refused(&begin, code).is_outcome_unknown(), "{code}");
    }
    assert!(!refused(&commit, "tx_rollback_only").is_outcome_unknown());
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
    one.unsubscribe("a", 1);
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
    assert!(!refused(&one, "timeout").is_outcome_unknown());
    // Given after the operation ran.
    for code in ["result_too_large", "cancelled", "wal_requires_reopen"] {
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

// Red before: one administrative operation was taken for one transaction.
#[test]
fn an_administrative_operation_can_stop_half_way() {
    let mut rename = Batch::new();
    rename.rename_table("r", ddl::rename_table("a", "b").build());
    let rename = execute(&mut rename);
    for code in ["tx_conflict", "timeout", "invalid_request"] {
        let error = refused(&rename, code);
        assert!(error.is_outcome_unknown(), "{code}");
        assert!(!error.is_retryable(), "{code}");
    }
    // Before the first step of any operation.
    for code in ["access_denied", "server_busy", "repository_replaced"] {
        assert!(!refused(&rename, code).is_outcome_unknown(), "{code}");
    }
    // Before the first step of this one: a backup runs.
    let mut index = Batch::new();
    index.rename_index("r", ddl::rename_index("items", "a", "b").build());
    let conflict = refused(&execute(&mut index), "tx_conflict");
    assert!(!conflict.is_outcome_unknown());
    assert!(conflict.is_retryable());
}

// Red before: the write was stored and the subscription did not start.
#[test]
fn a_subscription_beside_a_write_can_be_refused_after_the_commit() {
    let watch = || Subscribe::table("missing").build();
    let mut both = Batch::new();
    both.transactional();
    both.unsubscribe("write", 1);
    both.subscribe("watch", watch());
    let both = execute(&mut both);
    for code in ["unknown_table", "server_busy"] {
        let error = refused(&both, code);
        assert!(error.is_outcome_unknown(), "{code}");
        assert!(!error.is_retryable(), "{code}");
    }
    assert!(!refused(&both, "tx_conflict").is_outcome_unknown());

    let mut alone = Batch::new();
    alone.subscribe("watch", watch());
    assert!(!refused(&execute(&mut alone), "unknown_table").is_outcome_unknown());
}

// A function's inner refusal is distinct from the outer dictionary fence.
#[test]
fn a_call_dictionary_fence_is_known_but_an_inner_function_refusal_is_not() {
    fn refusal_for(code: WireFaultCode, marked: bool) -> ClientError {
        let mut fault = WireFault::code(code);
        if marked {
            fault.repo = Some(0);
        }
        ClientError::Db {
            code: code.label().to_owned(),
            message: String::new(),
            fault: Some(Box::new(fault)),
            outcome: LostOutcome::NothingApplied,
        }
    }

    let mut call = Batch::new();
    call.call("c", "f", Vec::<i64>::new());
    let request = execute(&mut call);

    let unmarked = refusal_for(WireFaultCode::DictionaryMismatch, false).of_request(&request);
    assert!(unmarked.is_outcome_unknown(), "{unmarked}");
    assert!(!unmarked.is_retryable(), "{unmarked}");

    let marked = refusal_for(WireFaultCode::DictionaryMismatch, true).of_request(&request);
    assert!(!marked.is_outcome_unknown(), "{marked}");

    let inner = refusal_for(WireFaultCode::InvalidRequest, false).of_request(&request);
    assert!(inner.is_outcome_unknown(), "{inner}");
    assert!(!inner.is_retryable(), "{inner}");

    let mut noncall = Batch::new();
    noncall.unsubscribe("a", 1);
    noncall.unsubscribe("b", 2);
    let noncall = execute(&mut noncall);
    let unmarked_noncall =
        refusal_for(WireFaultCode::DictionaryMismatch, false).of_request(&noncall);
    assert!(!unmarked_noncall.is_outcome_unknown(), "{unmarked_noncall}");
}

#[test]
fn a_call_can_be_refused_by_a_dictionary_after_it_wrote() {
    let mut call = Batch::new();
    call.call("c", "f", Vec::<i64>::new());
    let call = execute(&mut call);
    for code in ["dictionary_mismatch", "timeout"] {
        assert!(refused(&call, code).is_outcome_unknown(), "{code}");
    }

    let mut batch = Batch::new();
    batch.unsubscribe("a", 1);
    batch.unsubscribe("b", 2);
    let batch = execute(&mut batch);
    assert!(!refused(&batch, "dictionary_mismatch").is_outcome_unknown());
    // The operations before the deadline stay.
    assert!(refused(&batch, "timeout").is_outcome_unknown());
}

#[test]
fn a_commit_is_refused_for_certain_only_by_a_code_that_precedes_it() {
    let commit = DbRequest::TxCommit {
        query_version: 1,
        visibility_wait: None,
        db: "app".into(),
        tx_handle: 7,
    };
    for code in ["tx_rollback_only", "read_only_replica"] {
        assert!(!refused(&commit, code).is_outcome_unknown(), "{code}");
    }
    for code in ["tx_not_found", "access_denied", "tx_wrong_db", "timeout"] {
        assert!(refused(&commit, code).is_outcome_unknown(), "{code}");
    }
}

#[test]
fn an_abort_undoes_no_administrative_operation() {
    let aborted = || {
        let fault = WireFault::code(WireFaultCode::TxConflict);
        ClientError::TransactionOutcome(Box::new(TransactionInfo::aborted(7, fault)))
    };
    let refusal = |batch: &mut Batch| Refusal::of_batch(&batch.try_build().expect("batch"));

    let mut data = Batch::new();
    data.transactional();
    data.unsubscribe("a", 1);
    let error = refusal(&mut data).apply_to_abort(aborted());
    assert!(
        matches!(error, ClientError::TransactionOutcome(_)),
        "{error:?}"
    );
    assert!(!error.is_outcome_unknown());
    assert!(error.is_retryable());

    let mut mixed = Batch::new();
    mixed.transactional();
    mixed.create_db("d", ddl::create_db("shop"));
    mixed.unsubscribe("a", 1);
    let error = refusal(&mut mixed).apply_to_abort(aborted());
    assert!(
        matches!(&error, ClientError::Db { code, .. } if code == "tx_conflict"),
        "{error:?}"
    );
    assert!(error.is_outcome_unknown());
    assert!(!error.is_retryable());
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
    for code in ["exists", "server_busy", "tx_not_found"] {
        assert!(!refused(&one, code).is_outcome_unknown(), "{code}");
    }
    for code in ["tx_conflict", "result_too_large"] {
        assert!(refused(&one, code).is_outcome_unknown(), "{code}");
    }

    let mut staged = Batch::new();
    staged.unsubscribe("a", 1);
    staged.unsubscribe("b", 2);
    let staged = tx_execute(&mut staged);
    // Nothing of it is stored before a commit that did not come.
    for code in [
        "tx_conflict",
        "cancelled",
        "result_too_large",
        "wal_durability",
        "schema_migration_in_doubt",
    ] {
        assert!(!refused(&staged, code).is_outcome_unknown(), "{code}");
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

// Old code read every unlisted envelope code as "nothing was applied".
#[test]
fn an_unknown_envelope_code_leaves_a_write_in_doubt() {
    let refused = |code: &str| ClientError::Server {
        code: code.into(),
        outcome: LostOutcome::Unknown,
    };
    assert!(refused("code_of_a_newer_server").is_outcome_unknown());
    for code in ["session_expired", "session_invalidated", "rate_limited"] {
        assert!(!refused(code).is_outcome_unknown(), "{code}");
    }
}

// Red before: a busy server's refusal of a spent challenge was retryable.
#[test]
fn a_spent_proof_is_never_retryable_as_it_is() {
    let request = DbRequest::AddAuthKey {
        for_user: None,
        challenge_id: "c".into(),
        public_key: vec![1; 32],
        signature: vec![2; 64],
    };
    // Only a repeating action is taken back.
    for (code, action) in [
        ("server_busy", None),
        ("read_only_replica", Some(ClientAction::ConnectToPrimary)),
    ] {
        let error = refused(&request, code);
        assert!(matches!(&error, ClientError::ProofSpent(source)
            if matches!(source.as_ref(), ClientError::Db { code: actual, .. } if actual == code)));
        assert!(!error.is_retryable(), "{code}");
        assert_eq!(error.client_action(), action, "{code}");
        assert!(!error.is_outcome_unknown(), "{code}");
    }
    // A refusal that does not pass stays as it was.
    assert!(matches!(
        refused(&request, "validation"),
        ClientError::Db { .. }
    ));
    // Opening the challenge spends nothing.
    let challenge = DbRequest::ChangePasswordChallenge {
        client_nonce_cp: vec![3; 32],
    };
    assert!(refused(&challenge, "server_busy").is_retryable());
}
