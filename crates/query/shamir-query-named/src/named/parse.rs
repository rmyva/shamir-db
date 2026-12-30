//! Strict parse entry point.

use super::NamedRequest;
use crate::{NamedError, NamedErrorKind};
use serde_json::Value;

pub fn parse(bytes: &[u8]) -> Result<NamedRequest, NamedError> {
    let body = crate::strict::parse(bytes)?;
    let object = body.as_object().ok_or_else(|| {
        NamedError::at(
            NamedErrorKind::Shape,
            "$",
            "expected request object with string op",
        )
    })?;
    let op = object.get("op").and_then(Value::as_str).ok_or_else(|| {
        NamedError::at(NamedErrorKind::Shape, "$.op", "expected string request op")
    })?;
    let root = crate::tables::generated::ty("DbRequest").ok_or_else(|| {
        NamedError::at(NamedErrorKind::Dictionary, "$", "DbRequest table missing")
    })?;
    let variant = root
        .variants
        .iter()
        .find(|row| row.name == op)
        .ok_or_else(|| {
            NamedError::at(
                NamedErrorKind::Shape,
                "$.op",
                format!("unknown DbRequest op {op:?}"),
            )
        })?;
    let payload_fields: Vec<_> = object
        .iter()
        .filter(|(key, _)| key.as_str() != "op")
        .collect();
    if variant.shape == "unit" {
        if !payload_fields.is_empty() {
            return Err(NamedError::at(
                NamedErrorKind::Shape,
                format!("$.{}", payload_fields[0].0),
                "unit request takes no payload",
            ));
        }
    } else {
        let mut payload = serde_json::Map::new();
        for (key, value) in payload_fields {
            payload.insert(key.clone(), value.clone());
        }
        let payload = Value::Object(payload);
        super::lower::validate_payload(op, &payload, "$", 0)?;
        for key in payload.as_object().into_iter().flat_map(|map| map.keys()) {
            if !variant.fields.iter().any(|field| field.name == key) {
                return Err(NamedError::at(
                    NamedErrorKind::Shape,
                    format!("$.{key}"),
                    "unexpected request member",
                ));
            }
        }
    }
    Ok(NamedRequest {
        op: op.to_owned(),
        body,
    })
}
