//! Node.js native binding for `shamir-client`.
//!
//! The Node API offers every capability of the server: password and Ed25519
//! key login and session reconnect over TLS, WebSocket (native and
//! browser-profile), QUIC, plain loopback TCP and local IPC; batches, interactive
//! transactions, cursors, subscriptions, point reads, operator status and
//! cancellation, user, key and session administration, replication and REST
//! sessions.
//!
//! The addon speaks the numeric wire only. `js/wrapper.js` is the package
//! entry: it turns field names into ids and back with the executor of the
//! optional peer `@shamir/client` (`@shamir/client/numeric`).
//! JavaScript sees:
//!
//! ```js
//! const { ShamirClient } = require('@shamir/client-node');
//!
//! const client = await ShamirClient.connect({
//!   host: '127.0.0.1',
//!   port: 3742,
//!   serverName: 'localhost',
//!   username: 'admin',
//!   password: 'correct horse battery staple',
//!   acceptNewHost: true,
//! });
//!
//! await client.ping();
//!
//! const { Batch, Query } = require('@shamir/client');
//! const batch = Batch.create('rw')
//!   .add('rd', Query.from('items').asOfVersion(4294967296))
//!   .build();
//! const resp = await client.execute('prod', batch); // rows with field names
//!
//! await client.close();
//! ```
//!
//! `execute` takes the TS builder's `.build()` object; `client.db(name)` is the
//! database facade of `@shamir/client` (`run`, `query`, `batch`, `tx`,
//! `runLive`) over this client. DTO types are those of `@shamir/client`.
//!
//! All TLS / SCRAM / Argon2id / Ed25519 verification happens in the
//! native binary via `shamir-client` — JS never touches crypto. Drift
//! between server and client crypto is impossible: both built from the
//! same Rust source.

#![deny(clippy::all)]

use std::fmt::Write as _;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use napi::bindgen_prelude::*;
use tokio::sync::watch;

mod client;
mod connect_variants;
mod execute;
mod request_state;
mod secrets;
use request_state::{Closed, State};
use shamir_client as core;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::{encode_future_fault, unknown_fault_number};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

type ClientFuture<'a, T> =
    Pin<Box<dyn Future<Output = std::result::Result<T, core::ClientError>> + Send + 'a>>;

/// Race request admission and execution against close. The read guard is
/// dropped when the request completes or shutdown cancellation wins
/// (105a725d / f90a248f).
async fn run_request<C, T, F>(
    state: &State<C>,
    shutdown: &mut watch::Receiver<bool>,
    deadline: Option<tokio::time::Instant>,
    timeout: Option<Duration>,
    lost: core::LostOutcome,
    operation: F,
) -> Result<std::result::Result<T, core::ClientError>>
where
    C: Send + Sync,
    F: for<'a> FnOnce(&'a C) -> ClientFuture<'a, T>,
{
    match core::bound_until(deadline, request_state::request(state, shutdown, operation)).await {
        Ok(Some(Ok(result))) => Ok(result),
        Ok(Some(Err(Closed::BeforeStart))) => Err(Error::from_reason("client closed")),
        Ok(Some(Err(Closed::InFlight))) => Err(infra_error(core::ClientError::ConnectionClosed(
            core::CloseCause::LocalClose,
            lost,
        ))),
        Ok(None) => Err(request_timeout_error(timeout, lost)),
        Err(error) => Err(infra_error(error)),
    }
}

fn request_timeout_error(timeout: Option<Duration>, lost: core::LostOutcome) -> Error {
    infra_error(core::ClientError::RequestTimeout(
        timeout.unwrap_or_default(),
        lost,
    ))
}

/// A `u64` JavaScript argument, refused when it does not fit.
fn u64_argument(value: BigInt, name: &str) -> Result<u64> {
    match value.get_u64() {
        (_, value, true) => Ok(value),
        _ => Err(Error::from_reason(format!(
            "{name} must be an unsigned 64-bit integer"
        ))),
    }
}

/// Snapshot mutable Node-owned bytes before dispatching work to a Tokio
/// worker (067017c8).
fn snapshot_bytes(bytes: &[u8]) -> Vec<u8> {
    bytes.to_vec()
}

/// Copy the JS-owned trust pin synchronously before worker dispatch
/// (067017c8).
fn copy_pin(buffer: &[u8]) -> Result<[u8; 32]> {
    if buffer.len() != 32 {
        return Err(Error::from_reason(format!(
            "trustedPin must be 32 bytes, got {}",
            buffer.len()
        )));
    }
    let mut pin = [0u8; 32];
    pin.copy_from_slice(buffer);
    Ok(pin)
}

/// Copy the JS-owned Ed25519 seed synchronously; the message never echoes it.
fn copy_seed(buffer: &[u8]) -> Result<[u8; 32]> {
    <[u8; 32]>::try_from(buffer).map_err(|_| Error::from_reason("privateKey must be 32 bytes"))
}

fn optional_pin(buffer: Option<Buffer>) -> Result<Option<[u8; 32]>> {
    buffer.map(|bytes| copy_pin(&bytes)).transpose()
}

fn millis(ms: Option<u32>) -> Option<Duration> {
    ms.map(|ms| Duration::from_millis(u64::from(ms)))
}

fn checked_port(port: u32) -> Result<u16> {
    u16::try_from(port).map_err(|_| Error::from_reason(format!("port out of range: {port}")))
}

/// Placeholder for core options whose address is filled in later from
/// `host:port`; never dialed as is.
fn unresolved_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
}

/// The budget a `handshakeTimeoutMs` option stands for, as the core reads it.
fn handshake_budget(option: Option<Duration>) -> Option<Duration> {
    core::effective_timeout(option, Some(core::DEFAULT_HANDSHAKE_TIMEOUT))
}

/// The core option for what is left of `budget`: zero is its "no deadline", so
/// a spent budget stays positive.
fn remaining(budget: Option<Duration>, started: tokio::time::Instant) -> Option<Duration> {
    Some(budget.map_or(Duration::ZERO, |limit| {
        limit
            .saturating_sub(started.elapsed())
            .max(Duration::from_nanos(1))
    }))
}

/// Run `fut` under an optional budget; an elapsed budget maps to
/// `HandshakeTimeout(budget, phase)` exactly like the core handshakes do.
async fn bounded<T, F>(
    budget: Option<Duration>,
    phase: &'static str,
    fut: F,
) -> std::result::Result<T, core::ClientError>
where
    F: Future<Output = std::result::Result<T, core::ClientError>>,
{
    match budget {
        None => fut.await,
        Some(budget) => tokio::time::timeout(budget, fut)
            .await
            .map_err(|_| core::ClientError::HandshakeTimeout(budget, Arc::from(phase)))?,
    }
}

/// Encode an **FK1 wire payload** (`ReplResponse`, `DbResponse`) with the
/// strict numeric grammar: struct members carry declaration-order numeric
/// ids, never named fields. Used for the DB result buffers the addon hands
/// to JS over the OQL channel only.
fn encode_wire_buffer<T: serde::Serialize>(value: &T, context: &str) -> Result<Buffer> {
    wire_encode(value)
        .map(Buffer::from)
        .map_err(|error| Error::from_reason(format!("{context}: {error}")))
}

// -----------------------------------------------------------------------
// Error mapping
// -----------------------------------------------------------------------
//
// napi-rs 3.x async `#[napi]` fns hard-pin the Result error type to
// `napi::Error<Status>`: the codegen funnels through
// `execute_tokio_future_with_finalize_callback` whose `Future` bound is
// `Output = Result<Data, impl Into<Error>>` where `Error = Error<Status>`.
// A custom `Error<S>` (where `S: AsRef<str>` carries the DB error code as the
// JS `.code` property) has no `From<Error<S>> for Error<Status>` impl, and the
// orphan rule blocks adding one — so the Rust-side custom-error-type approach
// does NOT compile for async fns (verified by real compilation, task #519).
//
// Instead, domain-level DB errors (`ClientError::Db`) are
// NOT thrown at the napi boundary. The Rust method returns `Ok(Buffer)` where
// the buffer is a NUMERIC msgpack `DbResponse::Error { fault }` —
// the typed `WireFault` map with unsigned integer members only, member 1
// (former DB prose) forbidden. `execute` answers success with the same enum
// (`DbResponse::Batch`). The JS wrapper in `js/wrapper.js` reads the buffer
// and, if it detects the one-entry `{14: fault}` marker, throws a
// typed `ShamirDbError`, rendering the stable code name and the fault detail
// LOCALLY from the typed fault (FK1 §15: no server prose travels, and no
// named fields cross the JS↔addon boundary).
//
// Infrastructure errors stay plain napi `Error<Status>`; the ones a caller
// branches on carry a parseable reason (see `infra_error`).

/// Map an **infrastructure** [`core::ClientError`] into a napi [`Error`].
///
/// Callers that return `Buffer` route refusals through [`error_reply`]
/// instead — this function is only reached for other variants or from
/// `connect` / `ping` where no structured-error surface is possible.
///
/// The session, envelope and deadline outcomes are typed in JavaScript:
/// `js/errors.js` parses the exact reasons written here.
fn infra_error(e: core::ClientError) -> Error {
    let reason = match e {
        core::ClientError::UnknownServer { presented_pin } => {
            format!("unknown_server:{}", hex(&presented_pin))
        }
        core::ClientError::ConnectionClosed(core::CloseCause::PasswordChanged, _) => {
            String::from("password_changed")
        }
        core::ClientError::RestStatus { status, outcome } => {
            format!("rest_status:{}:{status}", lost_word(outcome))
        }
        core::ClientError::RestOutcomeUnknown { detail, outcome } => {
            format!("rest_unknown_outcome:{}:{detail}", lost_word(outcome))
        }
        core::ClientError::RestNotSent { detail } => format!("rest_not_sent:{detail}"),
        core::ClientError::ConnectionClosed(cause, outcome) => {
            format!("connection_closed:{}:{cause}", lost_word(outcome))
        }
        core::ClientError::Server { code, outcome } => {
            format!("server_error:{}:{code}", lost_word(outcome))
        }
        core::ClientError::PrimaryLoginRequired => String::from("reconnect_required"),
        core::ClientError::ServerIdentityChanged(change) => {
            let reason = change.reason.as_str();
            let presented = change
                .presented_pin
                .map(|pin| hex(&pin))
                .unwrap_or_default();
            let rotation = change
                .rotation
                .map(|r| {
                    format!(
                        "{}:{}:{}",
                        hex(&r.previous_pin),
                        hex(&r.new_pin),
                        r.transition_until_ns
                    )
                })
                .unwrap_or_default();
            format!("server_identity_changed:{reason}:{presented}:{rotation}")
        }
        ref timeout @ core::ClientError::RequestTimeout(_, outcome) => {
            format!("request_timeout:{}:{timeout}", lost_word(outcome))
        }
        timeout @ core::ClientError::ConnectTimeout(_) => format!("connect_timeout:{timeout}"),
        timeout @ core::ClientError::HandshakeTimeout(..) => format!("handshake_timeout:{timeout}"),
        core::ClientError::QueryVersionIncompatible {
            client_min,
            client_max,
            server_min,
            server_max,
        } => format!(
            "query_version_incompatible:{}:{}:{}:{}",
            client_min,
            client_max,
            server_min.map_or_else(|| String::from("none"), |v| v.to_string()),
            server_max.map_or_else(|| String::from("none"), |v| v.to_string()),
        ),
        other => other.to_string(),
    };
    Error::from_reason(reason)
}

/// How a reason spells what a lost reply can leave on the server.
fn lost_word(outcome: core::LostOutcome) -> &'static str {
    match outcome {
        core::LostOutcome::NothingApplied => "none",
        core::LostOutcome::Unknown => "unknown",
    }
}

/// Lowercase hex of a server pin.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// The reply of a request the server or the client core refused: a database
/// refusal travels as its numeric reply, anything else is thrown. What the
/// core knows of a refusal is kept in the returned error frame.
fn error_reply(error: core::ClientError) -> Result<Buffer> {
    match error {
        // JavaScript reads the outcome from the request it sent.
        core::ClientError::Db {
            code,
            message,
            fault,
            outcome,
        } => encode_db_error(code, message, fault, outcome),
        // JavaScript knows the spent requests by their name, too.
        core::ClientError::ProofSpent(refusal) => error_reply(*refusal),
        core::ClientError::AsOfVisibilityTimeout {
            code,
            message,
            requested,
            visible_through,
            blocking_version,
            ..
        } => {
            let Some(code) = fault_code(&code) else {
                return Err(Error::from_reason(message));
            };
            encode_wire_buffer(
                &DbResponse::AsOfVisibilityTimeout {
                    fault: Box::new(WireFault::code(code)),
                    requested,
                    visible_through,
                    blocking_version,
                },
                "encode visibility timeout",
            )
        }
        // A lost transport or an unreadable reply: the request may have run.
        lost @ (core::ClientError::Io(_)
        | core::ClientError::Transport { .. }
        | core::ClientError::Protocol(_)
        | core::ClientError::Decode(_)) => {
            Err(Error::from_reason(format!("outcome_unknown:{lost}")))
        }
        other => Err(infra_error(other)),
    }
}

/// Stable FK1 fault-code spellings, as rendered by the core's local fault
/// projection (`shamir-client`'s `render_fault`). Only these map back to the
/// typed `WireFaultCode` namespace; client-local refusal codes are not wire
/// faults and must never be minted one.
fn fault_code(code: &str) -> Option<WireFaultCode> {
    Some(match code {
        "invalid_request" => WireFaultCode::InvalidRequest,
        "unknown_field_id" => WireFaultCode::UnknownFieldId,
        "dictionary_mismatch" => WireFaultCode::DictionaryMismatch,
        "access_denied" => WireFaultCode::AccessDenied,
        "interner_quota_exceeded" => WireFaultCode::InternerQuotaExceeded,
        "bad_slot" => WireFaultCode::BadSlot,
        "validation" => WireFaultCode::Validation,
        "unique_violation" => WireFaultCode::UniqueViolation,
        "fk_violation" => WireFaultCode::FkViolation,
        "unsupported_operation" => WireFaultCode::UnsupportedOperation,
        "internal" => WireFaultCode::Internal,
        "conflicting_binding" => WireFaultCode::ConflictingBinding,
        "missing_binding" => WireFaultCode::MissingBinding,
        "ambiguous_output" => WireFaultCode::AmbiguousOutput,
        "wal_durability" => WireFaultCode::WalDurability,
        "tx_conflict" => WireFaultCode::TxConflict,
        "version_conflict" => WireFaultCode::VersionConflict,
        "wal_requires_reopen" => WireFaultCode::WalRequiresReopen,
        "wal_outcome_unknown" => WireFaultCode::WalOutcomeUnknown,
        "wal_retention_exceeded" => WireFaultCode::WalRetentionExceeded,
        "commit_admission_refused" => WireFaultCode::CommitAdmissionRefused,
        "cancelled" => WireFaultCode::Cancelled,
        "table_rename_in_progress" => WireFaultCode::TableRenameInProgress,
        "call_in_tx_not_supported" => WireFaultCode::CallInTxNotSupported,
        "unbound_param" => WireFaultCode::UnboundParam,
        "tx_expired" => WireFaultCode::TxExpired,
        "skip_aborted" => WireFaultCode::SkipAborted,
        "as_of_future_version" => WireFaultCode::AsOfFutureVersion,
        "as_of_reopen_required" => WireFaultCode::AsOfReopenRequired,
        "visibility_future_version" => WireFaultCode::VisibilityFutureVersion,
        "visibility_wait_invalid" => WireFaultCode::VisibilityWaitInvalid,
        "write_committed_visibility_pending" => WireFaultCode::WriteCommittedVisibilityPending,
        "resync_required" => WireFaultCode::ResyncRequired,
        "as_of_visibility_timeout" => WireFaultCode::AsOfVisibilityTimeout,
        "cursor_expired" => WireFaultCode::CursorExpired,
        "cursor_limit_exceeded" => WireFaultCode::CursorLimitExceeded,
        "cursor_page_too_large" => WireFaultCode::CursorPageTooLarge,
        "cursor_temporal_not_supported" => WireFaultCode::CursorTemporalNotSupported,
        "unknown_db" => WireFaultCode::UnknownDb,
        "unknown_repo" => WireFaultCode::UnknownRepo,
        "unknown_table" => WireFaultCode::UnknownTable,
        "cursor_not_found" => WireFaultCode::CursorNotFound,
        "not_found" => WireFaultCode::NotFound,
        "exists" => WireFaultCode::AlreadyExists,
        "still_referenced" => WireFaultCode::StillReferenced,
        "online_export_not_found" => WireFaultCode::OnlineExportNotFound,
        "online_export_unavailable" => WireFaultCode::OnlineExportUnavailable,
        "online_export_already_running" => WireFaultCode::OnlineExportAlreadyRunning,
        "online_export_scope_unavailable" => WireFaultCode::OnlineExportScopeUnavailable,
        "backup_already_running" => WireFaultCode::BackupAlreadyRunning,
        "backup_unavailable" => WireFaultCode::BackupUnavailable,
        "replication_destination_bound" => WireFaultCode::ReplicationDestinationBound,
        "replication_destination_quarantined" => WireFaultCode::ReplicationDestinationQuarantined,
        "pending_creation_barrier" => WireFaultCode::PendingCreationBarrier,
        "index_drain_in_progress" => WireFaultCode::IndexDrainInProgress,
        "server_shutting_down" => WireFaultCode::ServerShuttingDown,
        "result_too_large" => WireFaultCode::ResultTooLarge,
        "schema_migration_in_progress" => WireFaultCode::SchemaMigrationInProgress,
        "schema_migration_in_doubt" => WireFaultCode::SchemaMigrationInDoubt,
        "schema_migration_checksum_mismatch" => WireFaultCode::SchemaMigrationChecksumMismatch,
        "schema_migration_gap" => WireFaultCode::SchemaMigrationGap,
        "schema_migration_predecessor_mismatch" => {
            WireFaultCode::SchemaMigrationPredecessorMismatch
        }
        "schema_migration_follower_read_only" => WireFaultCode::SchemaMigrationFollowerReadOnly,
        "schema_migration_durability_unavailable" => {
            WireFaultCode::SchemaMigrationDurabilityUnavailable
        }
        "schema_migration_postcondition_failed" => {
            WireFaultCode::SchemaMigrationPostconditionFailed
        }
        "schema_migration_identity_mismatch" => WireFaultCode::SchemaMigrationIdentityMismatch,
        "schema_migration_operation_deferred" => WireFaultCode::SchemaMigrationOperationDeferred,
        "server_busy" => WireFaultCode::ServerBusy,
        "user_exists" => WireFaultCode::UserExists,
        "tx_not_found" => WireFaultCode::TxNotFound,
        "tx_too_large" => WireFaultCode::TxTooLarge,
        "tx_handle_conflict" => WireFaultCode::TxHandleConflict,
        "timeout" => WireFaultCode::Timeout,
        "lock_timeout" => WireFaultCode::LockTimeout,
        "read_only_replica" => WireFaultCode::ReadOnlyReplica,
        "online_backup_follower_read_only" => WireFaultCode::OnlineBackupFollowerReadOnly,
        "permission_denied" => WireFaultCode::PermissionDenied,
        "hmac_required" => WireFaultCode::HmacRequired,
        "hmac_mismatch" => WireFaultCode::HmacMismatch,
        "invalid_owner" => WireFaultCode::InvalidOwner,
        "backup_invalid_destination" => WireFaultCode::BackupInvalidDestination,
        "backup_io_error" => WireFaultCode::BackupIoError,
        "nesting_too_deep" => WireFaultCode::NestingTooDeep,
        "missing_required" => WireFaultCode::MissingRequired,
        "type_mismatch" => WireFaultCode::TypeMismatch,
        "out_of_range" => WireFaultCode::OutOfRange,
        "not_in_enum" => WireFaultCode::NotInEnum,
        "wrong_length" => WireFaultCode::WrongLength,
        "too_short" => WireFaultCode::TooShort,
        "too_long" => WireFaultCode::TooLong,
        "null_not_allowed" => WireFaultCode::NullNotAllowed,
        "bad_format" => WireFaultCode::BadFormat,
        "compare_violation" => WireFaultCode::CompareViolation,
        "fk_requires_index" => WireFaultCode::FkRequiresIndex,
        "unique_requires_index" => WireFaultCode::UniqueRequiresIndex,
        "rename_index_failed" => WireFaultCode::RenameIndexFailed,
        "cross_family_collision" => WireFaultCode::CrossFamilyCollision,
        "repository_replaced" => WireFaultCode::RepositoryReplaced,
        "gateway_op_disallowed" => WireFaultCode::GatewayOpDisallowed,
        "invalid_username" => WireFaultCode::InvalidUsername,
        "tx_already_open" => WireFaultCode::TxAlreadyOpen,
        "tx_wrong_db" => WireFaultCode::TxWrongDb,
        "tx_wrong_repo" => WireFaultCode::TxWrongRepo,
        "unknown_repo_scope" => WireFaultCode::UnknownRepoScope,
        "buffer_config_no_effect" => WireFaultCode::BufferConfigNoEffect,
        "cursor_id_conflict" => WireFaultCode::CursorIdConflict,
        "unsupported_query_version" => WireFaultCode::UnsupportedQueryVersion,
        "transaction_aborted" => WireFaultCode::TransactionAborted,
        "tx_rollback_only" => WireFaultCode::TxRollbackOnly,
        "as_of_below_history_floor" => WireFaultCode::AsOfBelowHistoryFloor,
        _ => return None,
    })
}

/// Encode a domain-level DB error as a NUMERIC `DbResponse::Error` msgpack
/// Buffer.
///
/// The stable code spelling is narrowed back to the typed `WireFaultCode`
/// locally and travels as the typed fault map `{0: code}`, or as the server's
/// whole `fault` (field path, nested faults) when the client kept it — never as
/// a named field and never with server prose (member 1 is forbidden on the
/// wire). A nesting refusal also keeps its bound (member 9).
/// The JS wrapper renders the code name and the fault detail locally.
///
fn encode_db_error(
    code: String,
    message: String,
    fault: Option<Box<WireFault>>,
    outcome: core::LostOutcome,
) -> Result<Buffer> {
    let Some(fault_code) = fault_code(&code) else {
        // A code of a newer server travels as its number: `{14: {0: N}}`.
        if let Some(fault_code) = unknown_fault_number(&code) {
            // Unknown numeric server codes stay raw; never add local outcome markers
            // to a code this binding cannot classify.
            return encode_future_fault(fault_code)
                .map(Buffer::from)
                .map_err(|e| Error::from_reason(format!("encode db error: {e}")));
        }
        return Err(Error::from_reason(format!("db error [{code}]: {message}")));
    };
    let numeric_limit = (fault_code == WireFaultCode::NestingTooDeep)
        .then(|| core::rendered_limit(&message))
        .flatten();
    let wire_fault = fault.unwrap_or_else(|| {
        Box::new(WireFault {
            numeric_limit,
            ..WireFault::code(fault_code)
        })
    });
    let mut bytes = wire_encode(&DbResponse::Error { fault: wire_fault })
        .map_err(|e| Error::from_reason(format!("encode db error: {e}")))?;
    // The numeric outcome member is private to this local addon Buffer.
    // Bump the WireFault fixmap and append member 11 without widening the
    // shared WireFault type or altering the protocol encoder.
    let Some(map_len) = bytes.get_mut(2) else {
        return Err(Error::from_reason("encoded db error is too short"));
    };
    if !(0x81..=0x8f).contains(map_len) {
        return Err(Error::from_reason("encoded db error fault is not a fixmap"));
    }
    *map_len += 1;
    let word = match outcome {
        core::LostOutcome::NothingApplied => "not_applied",
        core::LostOutcome::Unknown => "unknown",
    };
    bytes.push(11);
    bytes.push(0xa0 | word.len() as u8);
    bytes.extend_from_slice(word.as_bytes());
    Ok(Buffer::from(bytes))
}
