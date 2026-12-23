//! Serde-serialisable receipts projected onto the v1 payload conventions.

use serde::Serialize;
use serde_json::{Map, Value as Json};

use super::emit::sanitize;
use super::ShellError;

/// Projection recursion bound.
const MAX_DEPTH: usize = 32;

/// Integers become decimal strings; strings and keys are sanitised.
pub(in crate::shell) fn serialized<T: Serialize + ?Sized>(value: &T) -> Result<Json, ShellError> {
    let raw = serde_json::to_value(value).map_err(|_| ShellError::ProjectionLimit)?;
    project(raw, 0)
}

fn project(value: Json, depth: usize) -> Result<Json, ShellError> {
    if depth > MAX_DEPTH {
        return Err(ShellError::ProjectionLimit);
    }
    Ok(match value {
        Json::Number(number) if number.is_f64() => Json::Number(number),
        Json::Number(number) => Json::String(number.to_string()),
        Json::String(text) => Json::String(sanitize(&text)),
        Json::Array(items) => Json::Array(
            items
                .into_iter()
                .map(|item| project(item, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Json::Object(fields) => {
            let mut out = Map::new();
            for (key, item) in fields {
                out.insert(sanitize(&key), project(item, depth + 1)?);
            }
            Json::Object(out)
        }
        other => other,
    })
}
