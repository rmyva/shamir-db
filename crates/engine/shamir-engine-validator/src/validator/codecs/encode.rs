//! Host-side validation accumulator + [`QueryValue`] encoder.
//!
//! Mirrors the SDK guest-side `Validation` API (`shamir_sdk::validation::Validation`)
//! but operates on [`QueryValue`] rather than the SDK's msgpack-wire `Value`.
//! Errors are lane-1 numeric faults: each [`ValidationError`] is a transparent
//! wrapper around a [`WireFault`]. The encoder output is the Map form
//! `{ "errors": List<err>, "stop": Bool }` that `decode_validation_result`
//! round-trips (see Seam 2.2 of the Phase 0 findings for the exact contract).
//! Field paths cross this local WASM-ABI boundary in the guest's historical
//! named form only through the supplied speller — a dictionary adapter, never
//! a stored or parallel named path.

use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::validator::ValidationError;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

/// Stable numeric code for a field-bound rule refusal that has no dedicated
/// fault code (lane 1 exposes only `UniqueViolation` / `FkViolation`
/// categories; every other declarative-rule refusal maps to `Validation`).
pub(crate) const RULE_FAULT: WireFaultCode = WireFaultCode::Validation;

/// Typed failure of encoding a [`Validation`] into the guest map form.
/// Every variant carries no field names, paths, or scope values — those stay
/// in structured logs, never in error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ValidationEncodeError {
    /// A field-path segment cannot be spelled through the repo dictionary.
    #[error("field path segment is not spellable in the repo dictionary")]
    UnspellableSegment,
    /// A pathful fault's repo scope does not equal the caller repo.
    #[error("pathful fault repo scope does not match the caller repo scope")]
    RepoMismatch,
    /// A pathless fault carries repo metadata; the guest form cannot
    /// represent it and the encoder refuses to drop it silently.
    #[error("pathless fault carries repo metadata unrepresentable by the guest form")]
    PathlessFaultWithRepo,
    /// The fault carries contextual members (`op_trace`, `row_index`,
    /// `column`, `iteration_index`, `grammar_member`, `numeric_limit`,
    /// `faults`) that the guest map shape cannot encode.
    #[error("fault carries contextual metadata unrepresentable by the guest form")]
    UnrepresentableMetadata,
    /// The fault code (`AmbiguousOutput`) requires required op/column
    /// metadata that the guest map shape cannot encode.
    #[error("fault code requires metadata unrepresentable by the guest form")]
    UnrepresentableCode,
}

/// Record-level fault (no field path).
pub(crate) fn record_fault(code: WireFaultCode) -> WireFault {
    WireFault::code(code)
}

/// Field-scoped fault. The path is republished with the validator's repo
/// scope slot — a `WireFault` path without a repo scope is invalid.
pub(crate) fn field_fault(repo: u64, path: &IdPath, code: WireFaultCode) -> WireFault {
    WireFault {
        repo: Some(repo),
        path: Some(path.clone()),
        ..WireFault::code(code)
    }
}

/// Host-side validation result accumulator.
///
/// `errors` is a list of numeric field-bound faults; `stop` requests the
/// engine to skip remaining validators for the current write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validation {
    /// Field-bound faults. An empty list means the write is accepted.
    pub errors: Vec<ValidationError>,
    /// If `true`, the engine stops evaluating further validators.
    pub stop: bool,
}

impl Validation {
    /// Create an empty (accepting) validation result.
    pub fn accept() -> Self {
        Self::default()
    }

    /// Create a rejected result with a single record-level fault.
    pub fn reject() -> Self {
        Self {
            errors: vec![ValidationError(record_fault(RULE_FAULT))],
            stop: false,
        }
    }

    /// Add a record-level fault (no field path).
    pub fn error(&mut self, code: WireFaultCode) -> &mut Self {
        self.errors.push(ValidationError(record_fault(code)));
        self
    }

    /// Add a field-bound fault at `path` under repo scope `repo`.
    pub fn field_error(&mut self, repo: u64, path: &IdPath, code: WireFaultCode) -> &mut Self {
        self.errors
            .push(ValidationError(field_fault(repo, path, code)));
        self
    }

    /// Add a prebuilt field fault.
    pub fn field_fault_error(&mut self, fault: WireFault) -> &mut Self {
        self.errors.push(ValidationError(fault));
        self
    }

    /// Request the engine to stop after this validator.
    pub fn stop(&mut self) -> &mut Self {
        self.stop = true;
        self
    }

    /// Whether this result has no errors (the write is accepted).
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Encode a [`Validation`] to the [`QueryValue`] Map form consumed by
/// `decode_validation_result`.
///
/// Produces `{ "errors": List<err>, "stop": Bool }` where each `<err>` is
/// either `Map { "code": Str, "field": List<Str> }` (when the fault carries a
/// field path) or `Map { "code": Str }` (record-level). Path segments are
/// spelled through `spell` (the repo interner adapter); a segment that cannot
/// be spelled makes the whole encoding fail — the caller surfaces that as an
/// invocation error rather than emitting an unresolvable guest name.
///
/// Repo provenance and source metadata: the guest map shape has no repo
/// field and no contextual members, so anything unrepresentable there is
/// rejected with a typed [`ValidationEncodeError`] — never silently lost.
/// A pathful fault must carry `repo == Some(caller_repo)`; a pathless fault
/// must carry no repo. The decoder always receives the same request-scoped
/// caller repo context as this encode (same invocation), and re-stamps that
/// scope onto decoded paths, so the round trip is lossless for representable
/// faults.
pub fn validation_to_query_value(
    v: &Validation,
    caller_repo: u64,
    spell: &dyn Fn(FieldId) -> Option<String>,
) -> Result<QueryValue, ValidationEncodeError> {
    let mut error_list = Vec::with_capacity(v.errors.len());
    for e in &v.errors {
        // AmbiguousOutput requires op_trace + column metadata; the guest map
        // shape cannot encode either, so the fault is rejected outright
        // rather than degraded to a bare code.
        if e.0.code == WireFaultCode::AmbiguousOutput {
            return Err(ValidationEncodeError::UnrepresentableCode);
        }
        // Contextual members the guest form cannot represent: reject, never
        // silently drop.
        if e.0.op_trace.is_some()
            || e.0.row_index.is_some()
            || e.0.column.is_some()
            || e.0.iteration_index.is_some()
            || e.0.grammar_member.is_some()
            || e.0.numeric_limit.is_some()
            || e.0.faults.is_some()
        {
            return Err(ValidationEncodeError::UnrepresentableMetadata);
        }
        // Repo provenance: verified here, re-stamped by the decoder from its
        // caller-repo argument (same request-scoped context).
        if e.0.path.is_some() {
            if e.0.repo != Some(caller_repo) {
                return Err(ValidationEncodeError::RepoMismatch);
            }
        } else if e.0.repo.is_some() {
            return Err(ValidationEncodeError::PathlessFaultWithRepo);
        }
        let mut entries = new_map();
        let code = guest_code_spelling(e.0.code);
        if let Some(path) = &e.0.path {
            let mut segments = Vec::with_capacity(path.segments().len());
            for id in path.segments() {
                match spell(*id) {
                    Some(s) => segments.push(QueryValue::Str(s)),
                    None => return Err(ValidationEncodeError::UnspellableSegment),
                }
            }
            entries.insert("field".to_string(), QueryValue::List(segments));
        }
        entries.insert("code".to_string(), QueryValue::Str(code.to_string()));
        error_list.push(QueryValue::Map(entries));
    }

    let mut root = new_map();
    root.insert("errors".to_string(), QueryValue::List(error_list));
    root.insert("stop".to_string(), QueryValue::Bool(v.stop));
    Ok(QueryValue::Map(root))
}

/// The guest-side string spelling of a typed fault code. Every existing
/// public classification has one fixed spelling (exhaustive match, no
/// catch-all); the decoder maps each spelling back to its typed code so the
/// pair round-trips losslessly. The `AmbiguousOutput` spelling exists only
/// to keep the match exhaustive — the encoder rejects any such fault as
/// unrepresentable before spelling, and the decoder never maps the string
/// back (see `decode.rs`).
pub(crate) fn guest_code_spelling(code: WireFaultCode) -> &'static str {
    match code {
        WireFaultCode::InvalidRequest => "invalid_request",
        WireFaultCode::UnknownFieldId => "unknown_field_id",
        WireFaultCode::DictionaryMismatch => "dictionary_mismatch",
        WireFaultCode::AccessDenied => "access_denied",
        WireFaultCode::InternerQuotaExceeded => "interner_quota_exceeded",
        WireFaultCode::BadSlot => "bad_slot",
        WireFaultCode::Validation => "validation",
        WireFaultCode::UniqueViolation => "unique_violation",
        WireFaultCode::FkViolation => "fk_violation",
        WireFaultCode::UnsupportedOperation => "unsupported_operation",
        WireFaultCode::Internal => "internal",
        WireFaultCode::ConflictingBinding => "conflicting_binding",
        WireFaultCode::MissingBinding => "missing_binding",
        WireFaultCode::AmbiguousOutput => "ambiguous_output",
        WireFaultCode::WalDurability => "wal_durability",
        WireFaultCode::TxConflict => "tx_conflict",
        WireFaultCode::VersionConflict => "version_conflict",
        WireFaultCode::WalRequiresReopen => "wal_requires_reopen",
        WireFaultCode::WalOutcomeUnknown => "wal_outcome_unknown",
        WireFaultCode::WalRetentionExceeded => "wal_retention_exceeded",
        WireFaultCode::CommitAdmissionRefused => "commit_admission_refused",
        WireFaultCode::Cancelled => "cancelled",
        WireFaultCode::MigrationFrozen => "migration_frozen",
        WireFaultCode::CallInTxNotSupported => "call_in_tx_not_supported",
        WireFaultCode::UnboundParam => "unbound_param",
        WireFaultCode::TxExpired => "tx_expired",
        WireFaultCode::SkipAborted => "skip_aborted",
    }
}
