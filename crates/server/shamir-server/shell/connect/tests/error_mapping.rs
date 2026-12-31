//! Unit tests of `connect/scram.rs`: [`request_error`] — the exact fixed
//! local SDK error values for the R5-2b misclassification fixes — and the
//! authority a key login signs.

use shamir_client::{fault_is_retryable, ClientError, CloseCause, LostOutcome};
use shamir_connect::Error as ConnectError;
use shamir_query_types::wire::WireFaultCode;
use shamir_transport_tcp::framing::FrameError;
use tokio_tungstenite::tungstenite::http::Response;
use tokio_tungstenite::tungstenite::Error as WsError;

use super::{request_error, server_code, Connection};
use crate::shell::connect::Profile;
use crate::shell::output::{ObsoleteProfileField, ShellError};

/// Native WSS upgrade rejected before SCRAM (404 from a listener on
/// another path): connection failure, not authentication — the exact wrap
/// produced by `upgrade_error` in `client/transport/dial_ws.rs`.
#[test]
fn wss_upgrade_failure_is_connection_not_authentication() {
    let response = Response::builder()
        .status(404)
        .body(Some(Vec::new()))
        .expect("static 404 response");
    let error = ClientError::Handshake {
        context: "websocket upgrade: HTTP error: 404 Not Found".to_string(),
        source: Some(Box::new(WsError::Http(Box::new(response)))),
    };
    assert_eq!(request_error(error), ShellError::Connection);
}

/// A real SCRAM authentication failure (typed `ConnectError::AuthFailed`
/// wrapped under `Handshake.source` by auth_ok.rs) stays Authentication.
#[test]
fn scram_auth_failure_stays_authentication() {
    let error = ClientError::Handshake {
        context: "authentication failed".to_string(),
        source: Some(Box::new(ConnectError::AuthFailed)),
    };
    assert_eq!(request_error(error), ShellError::Authentication);
}

#[test]
fn online_export_server_codes_have_exact_shell_outcomes() {
    for (code, expected, stable_code, exit) in [
        (
            "online_export_already_running",
            ShellError::ExportBusy,
            "online_export_already_running",
            5,
        ),
        (
            "export_scope_denied",
            ShellError::Denied,
            "permission_denied",
            4,
        ),
        (
            "online_export_invalid_scope",
            ShellError::Server,
            "server_error",
            5,
        ),
        (
            "online_export_unsupported",
            ShellError::Server,
            "server_error",
            5,
        ),
        (
            "online_export_invalid_form",
            ShellError::Server,
            "server_error",
            5,
        ),
        ("internal_error", ShellError::Server, "server_error", 5),
        (
            "online_export_not_found",
            ShellError::ExportNotFound,
            "online_export_not_found",
            5,
        ),
        (
            "online_export_unavailable",
            ShellError::ExportUnavailable,
            "online_export_unavailable",
            5,
        ),
        (
            "online_export_not_configured",
            ShellError::ExportUnavailable,
            "online_export_unavailable",
            5,
        ),
    ] {
        let mapped = server_code(code);
        assert_eq!(mapped, expected, "wrong mapping for {code}");
        assert_eq!(
            mapped.code(),
            stable_code,
            "wrong stable shell code for {code}"
        );
        assert_eq!(mapped.exit(), exit, "wrong exit class for {code}");
        assert_eq!(
            mapped.message(),
            match expected {
                ShellError::Denied => "permission denied by the server",
                ShellError::ExportBusy => "an online export job is already running on this server; wait for it to finish or cancel it",
                ShellError::ExportNotFound => "no online export job is visible to this session",
                ShellError::ExportUnavailable => "online export is not configured or unavailable on this node",
                _ => "the operation failed on the server",
            },
            "wrong fixed local message for {code}"
        );
    }
}

/// The ACL-mutation refusals keep their OWN typed error (and therefore their
/// own stable code and exit) instead of collapsing into `Server`; an
/// unlisted code still maps to `Server`, so the allowlist stays closed.
#[test]
fn acl_mutation_codes_are_typed() {
    assert_eq!(server_code("invalid_owner"), ShellError::InvalidOwner);
    assert_eq!(server_code("hmac_mismatch"), ShellError::HmacMismatch);
    assert_eq!(server_code("hmac_required"), ShellError::HmacRequired);
    assert_eq!(server_code("unknown_db"), ShellError::UnknownDb);
    assert_eq!(
        server_code("online_export_already_running"),
        ShellError::ExportBusy
    );
    assert_eq!(server_code("export_scope_denied"), ShellError::Denied);
    assert_eq!(
        server_code("online_export_not_found"),
        ShellError::ExportNotFound
    );
    assert_eq!(
        server_code("not_an_allowlisted_code"),
        ShellError::Server,
        "the allowlist must stay closed"
    );
}

/// A read-only follower's stable write refusal keeps its OWN typed error (the
/// design §6 follower diagnostic is surfaced, never retried or redirected), and
/// its exit code (design §5: a server-side refusal is exit 5). Mutant: falling
/// through to the generic `server_error` arm.
#[test]
fn read_only_replica_is_its_own_refusal() {
    for error in [
        ClientError::Db {
            code: "read_only_replica".to_string(),
            message: "server text is dropped".to_string(),
            fault: None,
            outcome: LostOutcome::NothingApplied,
        },
        ClientError::Server {
            code: "read_only_replica".to_string(),
            outcome: LostOutcome::Unknown,
        },
    ] {
        let mapped = request_error(error);
        assert_eq!(mapped, ShellError::ReadOnlyReplica);
        assert_eq!(mapped.code(), "read_only_replica");
        assert_eq!(mapped.exit(), 5, "a server-side refusal is exit 5");
    }
}

/// The VICTIM's own wire code `cancelled` (this session's in-flight batch was
/// cancelled by another operator) is its own typed refusal with exit 5, not a
/// generic server error — the fix must not confuse it with the control
/// command's `CancelOutcome::Cancelled` rendering.
#[test]
fn cancelled_batch_is_its_own_refusal() {
    let mapped = request_error(ClientError::Db {
        code: "cancelled".to_string(),
        message: "request cancelled".to_string(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    });
    assert_eq!(mapped, ShellError::Cancelled);
    assert_eq!(mapped.code(), "cancelled");
    assert_eq!(mapped.exit(), 5);
}

/// The legacy `not_found` fallback classifies a database, a store, a table and
/// a function alike, so its fixed text must name a resource — not a record or
/// a table. Mutant: the previous "the addressed record or table was not found".
#[test]
fn not_found_text_names_a_resource() {
    let mapped = request_error(ClientError::Db {
        code: "not_found".to_string(),
        message: "server text is dropped".to_string(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    });
    assert_eq!(mapped, ShellError::NotFound);
    assert_eq!(mapped.exit(), 5);
    assert_eq!(mapped.message(), "the addressed resource was not found");
}

/// A node-local online-copy I/O failure (`backup_io_error`) keeps its OWN typed
/// error: its stable code, the server-error class (exit 5), and a fixed local
/// message — the server's own `io::Error` text is never reproduced. Mutant:
/// falling through to the generic `server_error` arm.
#[test]
fn backup_io_error_maps_to_the_typed_io_refusal() {
    let mapped = request_error(ClientError::Db {
        code: "backup_io_error".to_string(),
        message: "hostile server text: /srv/secret path denied".to_string(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    });
    assert_eq!(mapped, ShellError::BackupIo);
    assert_eq!(mapped.code(), "backup_io_error");
    assert_eq!(mapped.exit(), 5, "a server-side failure is exit 5");
    assert_eq!(
        mapped.message(),
        "the online copy failed on an I/O error on the server node; its own message text is never reproduced"
    );
}

/// A nesting refusal keeps its own code and tells the operator to simplify,
/// never the generic `server_error`.
#[test]
fn nesting_too_deep_maps_to_its_typed_refusal() {
    let mapped = request_error(ClientError::Db {
        code: "nesting_too_deep".to_string(),
        message: "server text is dropped".to_string(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    });
    assert_eq!(mapped, ShellError::NestingTooDeep);
    assert_eq!(mapped.code(), "nesting_too_deep");
    assert_eq!(mapped.exit(), 5);
    assert!(!mapped.message().contains("server text"));
}

/// The two new key-login typed outcomes keep their own shell error, stable
/// code and exit class (session-invalidation is exit 3, a bad private key
/// is a local input refusal, exit 6).
#[test]
fn primary_login_required_and_invalid_credential_are_typed() {
    let mapped = request_error(ClientError::PrimaryLoginRequired);
    assert_eq!(mapped, ShellError::PrimaryLoginRequired);
    assert_eq!(mapped.code(), "primary_login_required");
    assert_eq!(mapped.exit(), 3);
    let mapped = request_error(ClientError::InvalidCredential("expected 64 hex digits"));
    assert_eq!(mapped, ShellError::InvalidCredential);
    assert_eq!(mapped.code(), "invalid_credential");
    assert_eq!(mapped.exit(), 6);
    // The SDK detail string is dropped, never reproduced.
    assert!(!mapped.message().contains("64 hex digits"));
}

/// A key-login rejection (bad key, unknown kid, refused policy) makes the
/// server close without a frame: the client's typed peer EOF/close at the
/// key-login read phases maps to Authentication, exactly like `read auth_ok`.
#[test]
fn key_login_peer_eof_is_authentication() {
    let challenge = request_error(ClientError::Transport {
        context: "read key login challenge",
        source: FrameError::PeerClose,
    });
    assert_eq!(challenge, ShellError::Authentication);
    let grant = request_error(ClientError::Transport {
        context: "read key login grant",
        source: FrameError::PeerEof,
    });
    assert_eq!(grant, ShellError::Authentication);
    assert_eq!(challenge.code(), "authentication_failed");
}

/// The obsolete-profile-field refusal carries only the fixed field enum:
/// stable code, exit 6, and a message naming the field — never any value.
#[test]
fn obsolete_profile_field_refusal_names_field_without_values() {
    for (field, name) in [
        (ObsoleteProfileField::CaPath, "ca_path"),
        (ObsoleteProfileField::Password, "password"),
    ] {
        let err = ShellError::ObsoleteProfileField(field);
        assert_eq!(err.code(), "obsolete_profile_field");
        assert_eq!(err.exit(), 6);
        assert!(err.message().contains(name));
    }
}

#[test]
fn key_login_authority_is_the_canonical_profile_address() {
    let authority = |address: &str| {
        let profile = Profile {
            address: address.to_string(),
            transport: "tls-tcp".to_string(),
            username: Some("alice".to_string()),
            kid: None,
            pin: Some("ab".repeat(32)),
            sni: None,
            database: None,
        };
        Connection::prepare(&profile).expect("profile").authority
    };
    assert_eq!(authority("[::1]:7331"), "[::1]:7331");
    assert_eq!(authority("DB.Example.com:7331"), "db.example.com:7331");
}

/// The outcomes a password change and an unpinned dial add: each keeps its own
/// typed refusal.
#[test]
fn password_and_identity_outcomes_are_typed() {
    for (error, expected) in [
        (
            ClientError::ConnectionClosed(CloseCause::PasswordChanged, LostOutcome::Unknown),
            ShellError::PrimaryLoginRequired,
        ),
        (
            ClientError::InvalidPassword("too short"),
            ShellError::PasswordPolicy,
        ),
        (
            ClientError::UnknownServer {
                presented_pin: [0; 32],
            },
            ShellError::MissingPin,
        ),
    ] {
        assert_eq!(request_error(error), expected);
    }
}

/// Every schema-migration refusal keeps its wire label as the shell code with
/// exit 5; none collapses into `server_error`.
#[test]
fn schema_migration_refusals_are_typed() {
    for (code, expected) in [
        (
            "schema_migration_in_progress",
            ShellError::SchemaMigrationInProgress,
        ),
        (
            "schema_migration_in_doubt",
            ShellError::SchemaMigrationInDoubt,
        ),
        (
            "schema_migration_checksum_mismatch",
            ShellError::SchemaMigrationChecksumMismatch,
        ),
        ("schema_migration_gap", ShellError::SchemaMigrationGap),
        (
            "schema_migration_predecessor_mismatch",
            ShellError::SchemaMigrationPredecessorMismatch,
        ),
        (
            "schema_migration_follower_read_only",
            ShellError::SchemaMigrationFollowerReadOnly,
        ),
        (
            "schema_migration_durability_unavailable",
            ShellError::SchemaMigrationDurabilityUnavailable,
        ),
        (
            "schema_migration_postcondition_failed",
            ShellError::SchemaMigrationPostconditionFailed,
        ),
        (
            "schema_migration_identity_mismatch",
            ShellError::SchemaMigrationIdentityMismatch,
        ),
        (
            "schema_migration_operation_deferred",
            ShellError::SchemaMigrationOperationDeferred,
        ),
    ] {
        let mapped = request_error(ClientError::Db {
            code: code.to_string(),
            message: "server text is dropped".to_string(),
            fault: None,
            outcome: LostOutcome::NothingApplied,
        });
        assert_eq!(mapped, expected, "wrong mapping for {code}");
        assert_eq!(mapped.code(), code);
        assert_eq!(mapped.exit(), 5, "a server-side refusal is exit 5");
    }
}

/// A new code of the wire keeps its label and the SDK's retry answer; none
/// reads as the generic server error.
#[test]
fn every_wire_code_is_printed_with_its_retry_answer() {
    for code in WireFaultCode::all() {
        let label = code.label();
        let mapped = server_code(label);
        assert_ne!(mapped, ShellError::Server, "{label}");
        let printed = match code {
            WireFaultCode::AccessDenied => "permission_denied",
            WireFaultCode::UnsupportedOperation => "unsupported",
            _ => label,
        };
        assert_eq!(mapped.code(), printed, "{label}");
        assert!(!mapped.message().is_empty(), "{label}");
        assert_eq!(mapped.retryable(), fault_is_retryable(code), "{label}");
    }
}

/// A throttled login and an ended session are not a wrong password.
#[test]
fn refusals_that_are_not_about_the_password_say_so() {
    // The client appends the cause to the context.
    let refused = |context: &str| ClientError::Handshake {
        context: format!("{context}: {}", ConnectError::LoginRefused),
        source: Some(Box::new(ConnectError::LoginRefused)),
    };
    let early = request_error(refused("login refused before the challenge"));
    assert_eq!(early.code(), "login_refused");
    assert!(early.retryable());
    let admission = request_error(refused("login refused at session admission"));
    assert_eq!(admission.code(), "login_refused");
    assert!(!admission.retryable());
    assert_eq!(
        request_error(refused("login refused after the proof")),
        ShellError::Authentication
    );
    for code in ["session_expired", "session_invalidated"] {
        assert_eq!(server_code(code), ShellError::PrimaryLoginRequired);
    }
    assert!(server_code("rate_limited").retryable());
}

#[test]
fn a_reply_with_partial_effects_keeps_only_its_bounded_server_code() {
    let mapped = request_error(ClientError::Db {
        code: "server_busy".to_owned(),
        message: "discard this server-authored message".to_owned(),
        fault: None,
        outcome: LostOutcome::Unknown,
    });
    assert_eq!(
        mapped,
        ShellError::OutcomeUnknownWithCode(Some(WireFaultCode::ServerBusy))
    );
    assert_eq!(mapped.code(), "outcome_unknown");
    assert_eq!(mapped.server_code(), Some("server_busy"));
    assert_eq!(mapped.exit(), 7);
    assert!(!mapped.retryable());
    assert!(!mapped.message().contains("discard"));
}

#[test]
fn unrecognized_server_code_does_not_escape_the_bounded_outcome() {
    let mapped = request_error(ClientError::Db {
        code: "future_peer_code".to_owned(),
        message: "discard this server-authored message".to_owned(),
        fault: None,
        outcome: LostOutcome::Unknown,
    });
    // The server has answered, so it is not the error of a lost reply.
    assert_eq!(mapped, ShellError::OutcomeUnknownWithCode(None));
    assert_eq!(mapped.server_code(), None);
    assert_eq!(mapped.code(), "outcome_unknown");
}

#[test]
fn cancelled_reply_keeps_its_typed_code_even_when_effects_are_partial() {
    let mapped = request_error(ClientError::Db {
        code: "cancelled".to_owned(),
        message: "discard this server-authored message".to_owned(),
        fault: None,
        outcome: LostOutcome::Unknown,
    });
    assert_eq!(mapped, ShellError::Cancelled);
    assert_eq!(mapped.code(), "cancelled");
    assert_eq!(mapped.exit(), 5);
}

#[test]
fn a_write_lost_with_its_connection_is_not_retryable() {
    let lost = |outcome| request_error(ClientError::ConnectionClosed(CloseCause::PeerEof, outcome));
    assert!(!lost(LostOutcome::Unknown).retryable());
    assert_eq!(lost(LostOutcome::Unknown).code(), "outcome_unknown");
    assert_eq!(lost(LostOutcome::Unknown).exit(), 7);
    assert_eq!(lost(LostOutcome::NothingApplied).exit(), 2);
    assert!(lost(LostOutcome::NothingApplied).retryable());
}

/// A spent proof keeps the code the server refused with.
#[test]
fn a_spent_proof_reads_as_its_refusal() {
    let spent = ClientError::ProofSpent(Box::new(ClientError::Db {
        code: "server_busy".into(),
        message: String::new(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    }));
    assert_eq!(request_error(spent), server_code("server_busy"));
}
