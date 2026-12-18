//! Decoder for a validator's `QueryValue` return into [`ValidationOutcome`].
//!
//! The local guest ABI is unchanged (§13): guests still answer with the
//! historical named map form `{ "errors": [{ "field": [name...], "code":
//! "str" }], "stop": bool }`. Names are ephemeral guest spellings — every
//! segment is resolved to a lane-1 [`FieldId`] through the supplied
//! dictionary resolver before it becomes a typed fault, and guest code
//! strings are resolved against the fixed guest spellings: every known
//! spelling decodes to its typed [`WireFaultCode`]; any other spelling (an
//! unbounded guest string) folds to the fixed [`WireFaultCode::Validation`]
//! code. The one exception is `"ambiguous_output"`: that code is
//! unrepresentable without required op/column metadata, so it is rejected
//! with [`ValidatorDecodeError::UnrepresentableFault`] instead of decoding.

use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::types::value::QueryValue;

use crate::validator::encode::RULE_FAULT;
use crate::validator::ValidationOutcome;

/// Map a guest code string to its typed fault code. Every fixed known
/// spelling produced by `validation_to_query_value` round-trips to its
/// typed code; any other string — an unbounded guest value — maps to the
/// fixed [`WireFaultCode::Validation`] code (no invented codes).
/// `"ambiguous_output"` is rejected: the host encoder refuses to emit that
/// code (its required op/column metadata cannot cross the guest map form),
/// so a well-formed guest can never legitimately send it and decoding it
/// without metadata would fabricate a lossy fault.
fn typed_code(guest: &str) -> Result<WireFaultCode, ValidatorDecodeError> {
    match guest {
        "invalid_request" => Ok(WireFaultCode::InvalidRequest),
        "unknown_field_id" => Ok(WireFaultCode::UnknownFieldId),
        "dictionary_mismatch" => Ok(WireFaultCode::DictionaryMismatch),
        "access_denied" => Ok(WireFaultCode::AccessDenied),
        "interner_quota_exceeded" => Ok(WireFaultCode::InternerQuotaExceeded),
        "bad_slot" => Ok(WireFaultCode::BadSlot),
        "validation" => Ok(WireFaultCode::Validation),
        "unique_violation" => Ok(WireFaultCode::UniqueViolation),
        "fk_violation" => Ok(WireFaultCode::FkViolation),
        "unsupported_operation" => Ok(WireFaultCode::UnsupportedOperation),
        "internal" => Ok(WireFaultCode::Internal),
        "conflicting_binding" => Ok(WireFaultCode::ConflictingBinding),
        "missing_binding" => Ok(WireFaultCode::MissingBinding),
        "ambiguous_output" => Err(ValidatorDecodeError::UnrepresentableFault),
        _ => Ok(RULE_FAULT),
    }
}

/// Errors when decoding a validator's `QueryValue` return into
/// `ValidationOutcome`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidatorDecodeError {
    #[error("unexpected root type: expected null, list, or map with \"errors\" key")]
    UnexpectedRootType,
    #[error("error item is not a string or map")]
    BadItemType,
    #[error("error map is missing required \"code\" key")]
    MissingCode,
    #[error("\"code\" value is not a string")]
    NonStringCode,
    #[error("\"field\" value is not a nonempty list of strings or null")]
    BadFieldType,
    #[error("\"field\" segment is not a field in the repo dictionary")]
    UnresolvedField,
    #[error("\"ambiguous_output\" code is unrepresentable without its required metadata")]
    UnrepresentableFault,
    #[error("\"stop\" value is not a bool")]
    BadStopType,
}

/// Dictionary adapter: resolve one guest field-name segment to its published
/// [`FieldId`]. Wired from `ValidatorCtx` (repo interner, name → id only).
pub type FieldResolver<'a> = dyn Fn(&str) -> Option<FieldId> + 'a;

/// Decode a validator's `QueryValue` return into a `ValidationOutcome`
/// following the ABI convention described in `VALIDATORS.md`.
///
/// - `Value::Null` -> valid (empty errors, `stop = false`).
/// - `Value::List` -> each item decoded as a `ValidationError`; `stop = false`.
/// - `Value::Map` with `"errors"` key (a list) and optional `"stop"` bool.
/// - Anything else -> `Err(ValidatorDecodeError)`.
///
/// `repo` is the caller's repo scope slot; a decoded field path is only a
/// valid `WireFault` together with its repo scope, so it is stamped here.
pub fn decode_validation_result(
    v: &QueryValue,
    repo: u64,
    resolve: &FieldResolver<'_>,
) -> Result<ValidationOutcome, ValidatorDecodeError> {
    match v {
        // null => valid
        QueryValue::Null => Ok(ValidationOutcome {
            errors: Vec::new(),
            stop: false,
        }),

        // bare list => errors, stop=false
        QueryValue::List(items) => {
            let errors = decode_error_list(items, repo, resolve)?;
            Ok(ValidationOutcome {
                errors,
                stop: false,
            })
        }

        // map with "errors" key
        QueryValue::Map(map) => {
            let errors_val = map
                .get("errors")
                .ok_or(ValidatorDecodeError::UnexpectedRootType)?;

            let items = match errors_val {
                QueryValue::List(items) => items,
                _ => return Err(ValidatorDecodeError::UnexpectedRootType),
            };

            let errors = decode_error_list(items, repo, resolve)?;

            let stop = match map.get("stop") {
                Some(QueryValue::Bool(b)) => *b,
                None => false,
                Some(_) => return Err(ValidatorDecodeError::BadStopType),
            };

            Ok(ValidationOutcome { errors, stop })
        }

        _ => Err(ValidatorDecodeError::UnexpectedRootType),
    }
}

/// Decode a list of `QueryValue` items into `Vec<ValidationError>`.
fn decode_error_list(
    items: &[QueryValue],
    repo: u64,
    resolve: &FieldResolver<'_>,
) -> Result<Vec<shamir_query_types::validator::ValidationError>, ValidatorDecodeError> {
    let mut errors = Vec::with_capacity(items.len());
    for item in items {
        errors.push(decode_single_error(item, repo, resolve)?);
    }
    Ok(errors)
}

/// Decode one error item: either a bare string (record-level error) or
/// a map `{ "field": [..] | null, "code": "str" }`.
///
/// Guest code strings resolve to typed codes through [`typed_code`]:
/// `"unique_violation"` / `"fk_violation"` keep their typed codes, every
/// other spelling folds to the fixed [`WireFaultCode::Validation`] code;
/// the unrepresentable `"ambiguous_output"` spelling is refused.
/// Field paths are resolved segment-by-segment and refused (not echoed)
/// when any segment is unknown to the repo dictionary. Field-bound paths
/// are stamped with the caller's `repo` — the guest shape carries no repo
/// field, so the caller's invocation scope is the source-of-truth scope.
fn decode_single_error(
    item: &QueryValue,
    repo: u64,
    resolve: &FieldResolver<'_>,
) -> Result<shamir_query_types::validator::ValidationError, ValidatorDecodeError> {
    match item {
        // bare string => record-level error
        QueryValue::Str(_) => Ok(shamir_query_types::validator::ValidationError(
            WireFault::code(RULE_FAULT),
        )),

        QueryValue::Map(map) => {
            // "code" is required and must be a string; known guest spellings
            // map back to their typed codes (see [`typed_code`]).
            let guest_code = match map.get("code") {
                Some(QueryValue::Str(s)) => s,
                Some(_) => return Err(ValidatorDecodeError::NonStringCode),
                None => return Err(ValidatorDecodeError::MissingCode),
            };
            let code = typed_code(guest_code)?;

            // "field" is optional: null/absent => no path; list of strings =>
            // resolve each segment to a FieldId.
            let fault = match map.get("field") {
                None | Some(QueryValue::Null) => WireFault::code(code),
                Some(QueryValue::List(parts)) => {
                    let mut ids = Vec::with_capacity(parts.len());
                    for part in parts {
                        match part {
                            QueryValue::Str(s) => {
                                ids.push(resolve(s).ok_or(ValidatorDecodeError::UnresolvedField)?)
                            }
                            _ => return Err(ValidatorDecodeError::BadFieldType),
                        }
                    }
                    let path = IdPath::new(ids).ok_or(ValidatorDecodeError::BadFieldType)?;
                    WireFault {
                        repo: Some(repo),
                        path: Some(path),
                        ..WireFault::code(code)
                    }
                }
                _ => return Err(ValidatorDecodeError::BadFieldType),
            };

            Ok(shamir_query_types::validator::ValidationError(fault))
        }

        _ => Err(ValidatorDecodeError::BadItemType),
    }
}
