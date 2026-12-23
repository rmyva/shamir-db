use crate::engine::function::DbGatewayError;
use crate::types::value::QueryValue;
use shamir_types::core::interner::quota::MAX_REGISTRATION_NAMES_PER_REQUEST;
use shamir_types::core::interner::Interner;

/// Total request byte cap for one `touch_fields` registration batch
/// (same ceiling as the admin interner-touch op).
const MAX_REGISTRATION_BYTES_PER_REQUEST: usize = 60 * 1024;

/// Dedupe names in first-seen order and enforce registration limits.
pub(super) fn normalize_registration_names(
    raw: Vec<String>,
) -> Result<Vec<String>, DbGatewayError> {
    let mut names: Vec<String> = Vec::with_capacity(raw.len());
    for name in raw {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    validate_registration_names(&names)?;
    Ok(names)
}

fn validate_registration_names(names: &[String]) -> Result<(), DbGatewayError> {
    if names.len() > MAX_REGISTRATION_NAMES_PER_REQUEST {
        return Err(DbGatewayError::Execution(
            "field registration rejected: too many names in request".to_string(),
        ));
    }
    let mut total_bytes = 0usize;
    for name in names {
        if Interner::validate_registration_name(name).is_err() {
            return Err(DbGatewayError::Execution(format!(
                "field registration rejected: {name}"
            )));
        }
        total_bytes = total_bytes.saturating_add(name.len());
    }
    if total_bytes > MAX_REGISTRATION_BYTES_PER_REQUEST {
        return Err(DbGatewayError::Execution(
            "field registration rejected: request too large".to_string(),
        ));
    }
    Ok(())
}

/// Validate every map key a guest insert document would intern.
pub(super) fn validate_document_registration_names(doc: &QueryValue) -> Result<(), DbGatewayError> {
    let mut names: Vec<String> = Vec::new();
    collect_document_registration_names(doc, &mut names)?;
    validate_registration_names(&names)
}

fn collect_document_registration_names(
    value: &QueryValue,
    names: &mut Vec<String>,
) -> Result<(), DbGatewayError> {
    match value {
        QueryValue::Map(entries) => {
            for (key, nested) in entries {
                if !names.contains(key) {
                    names.push(key.clone());
                    if names.len() > MAX_REGISTRATION_NAMES_PER_REQUEST {
                        return Err(DbGatewayError::Execution(
                            "field registration rejected: too many names in request".to_string(),
                        ));
                    }
                }
                collect_document_registration_names(nested, names)?;
            }
        }
        QueryValue::List(items) => {
            for item in items {
                collect_document_registration_names(item, names)?;
            }
        }
        QueryValue::Set(items) => {
            for item in items {
                collect_document_registration_names(item, names)?;
            }
        }
        _ => {}
    }
    Ok(())
}
