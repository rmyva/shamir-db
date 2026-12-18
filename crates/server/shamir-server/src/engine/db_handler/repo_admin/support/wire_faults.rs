//! Legacy string-code → `WireFault` bridge for the field-ID wire (FK1 §15).
//!
//! `DbResponse::Error` now carries the flat `WireFault` map
//! (`{0:code, …}`); member 1 (free-text DB message) is forbidden on the
//! wire. Server code and tests still speak the historical string
//! classifications, so this module owns the ONE mapping between the
//! legacy labels and the numeric fault-code namespace, plus local
//! (non-wire) accessors that reconstruct the legacy pair for tests.

use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

/// Map a legacy string error classification onto the numeric fault-code
/// namespace. Unmapped classifications use the fixed safe code
/// `InvalidRequest` (0) — a client-visible refusal without detail.
pub fn fault_code(code: &str) -> WireFaultCode {
    match code {
        "access_denied"
        | "permission_denied"
        | "auth_failed"
        | "denied_repo"
        | "hmac_required"
        | "hmac_mismatch"
        | "tx_forbidden"
        | "read_only_replica"
        | "token_database_denied"
        | "token_read_only"
        | "token_plaintext_write_denied"
        | "token_request_denied"
        | "token_channel_denied"
        | "token_browser_session"
        | "token_self_service_disabled" => WireFaultCode::AccessDenied,
        "validation" | "visibility_wait_invalid" => WireFaultCode::Validation,
        "unique_violation" => WireFaultCode::UniqueViolation,
        "fk_violation" => WireFaultCode::FkViolation,
        "not_supported" | "online_export_not_configured" => WireFaultCode::UnsupportedOperation,
        "internal_error" | "internal" | "encode_error" => WireFaultCode::Internal,
        // Explicit safe-code folds: the namespace has no not-found, conflict
        // or capacity variant, so state misses and malformed input share the
        // fixed `InvalidRequest` refusal.
        "token_not_found"
        | "token_ttl_invalid"
        | "token_label_exists"
        | "token_limit_reached"
        | "tx_not_found"
        | "tx_wrong_db"
        | "tx_wrong_repo"
        | "tx_expired"
        | "tx_handle_conflict"
        | "tx_already_open"
        | "tx_too_large"
        | "tx_error"
        | "server_busy"
        | "result_too_large"
        | "resync_required"
        | "wal_requires_reopen"
        | "unsupported_query_version"
        | "unknown_table"
        | "not_found"
        | "cursor_not_found"
        | "cursor_id_conflict"
        | "cursor_error"
        | "invalid_username"
        | "query"
        | "online_backup_follower_read_only"
        | "schema_migration_follower_read_only"
        | "online_export_invalid_form" => WireFaultCode::InvalidRequest,
        _ => WireFaultCode::InvalidRequest,
    }
}

/// Inverse of [`fault_code`] for local test assertions only. Codes that
/// folded onto the same fault resolve to that fault's primary legacy
/// label. Never serialized to the wire.
pub fn db_fault_label(fault: &WireFault) -> String {
    match fault.code {
        WireFaultCode::AccessDenied => "access_denied".to_string(),
        WireFaultCode::DictionaryMismatch => "dictionary_mismatch".to_string(),
        WireFaultCode::UnknownFieldId => "unknown_field_id".to_string(),
        WireFaultCode::InternerQuotaExceeded => "interner_quota_exceeded".to_string(),
        WireFaultCode::BadSlot => "bad_slot".to_string(),
        WireFaultCode::Validation => "validation".to_string(),
        WireFaultCode::UniqueViolation => "unique_violation".to_string(),
        WireFaultCode::FkViolation => "fk_violation".to_string(),
        WireFaultCode::UnsupportedOperation => "not_supported".to_string(),
        WireFaultCode::Internal => "internal_error".to_string(),
        WireFaultCode::ConflictingBinding => "conflicting_binding".to_string(),
        WireFaultCode::MissingBinding => "missing_binding".to_string(),
        WireFaultCode::AmbiguousOutput => "ambiguous_output".to_string(),
        WireFaultCode::InvalidRequest => "invalid_request".to_string(),
        WireFaultCode::WalDurability => "wal_durability".to_string(),
        WireFaultCode::TxConflict => "tx_conflict".to_string(),
        WireFaultCode::VersionConflict => "version_conflict".to_string(),
        WireFaultCode::WalRequiresReopen => "wal_requires_reopen".to_string(),
        WireFaultCode::WalOutcomeUnknown => "wal_outcome_unknown".to_string(),
        WireFaultCode::WalRetentionExceeded => "wal_retention_exceeded".to_string(),
        WireFaultCode::CommitAdmissionRefused => "commit_admission_refused".to_string(),
        WireFaultCode::Cancelled => "cancelled".to_string(),
        WireFaultCode::MigrationFrozen => "table_migrating".to_string(),
        WireFaultCode::CallInTxNotSupported => "call_in_tx_not_supported".to_string(),
        WireFaultCode::UnboundParam => "unbound_param".to_string(),
        WireFaultCode::TxExpired => "tx_expired".to_string(),
        WireFaultCode::SkipAborted => "skip_aborted".to_string(),
    }
}

/// Local `(code, message)` reconstruction for tests. Prose is not carried
/// by the fault; the message is rebuilt from the structured members: the
/// label, plus the refused wire member id when the fault names one
/// (task #2334: `invalid_request: member 13`). Never serialize this pair.
pub fn db_fault_parts(fault: &WireFault) -> (String, String) {
    let label = db_fault_label(fault);
    let message = match fault.grammar_member {
        Some(member) => format!("{label}: member {member}"),
        None => label.clone(),
    };
    (label, message)
}

/// Extract the wire member id a decode refusal names: the strict decoder's
/// structured `member <n>` context, or serde's `integer `<n>`` field-index
/// diagnostic. Digits only — untrusted body text is never echoed.
fn decode_member_hint(message: &str) -> Option<u64> {
    fn after_prefix(prefix: &str, message: &str) -> Option<u64> {
        let mut rest = message;
        while let Some(pos) = rest.find(prefix) {
            let after = &rest[pos + prefix.len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>() {
                return Some(n);
            }
            rest = after;
        }
        None
    }
    after_prefix("member ", message).or_else(|| after_prefix("integer `", message))
}

/// Build the flat `WireFault` error response from the legacy string
/// classification. Free-text messages are NOT carried on the wire; when the
/// message names a refused wire member id, it is carried structurally in
/// fault member 8 (`grammar_member`).
pub fn db_error_response(code: impl Into<String>, message: impl std::fmt::Display) -> DbResponse {
    let message = message.to_string();
    let grammar_member = decode_member_hint(&message);
    DbResponse::Error {
        fault: Box::new(WireFault {
            grammar_member,
            ..WireFault::code(fault_code(&code.into()))
        }),
    }
}
