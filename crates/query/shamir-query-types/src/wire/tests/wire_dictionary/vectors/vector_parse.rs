//! Parsing of the numeric wire vector JSON: the vector record, its strict
//! field validation and the reject-class names.

use super::subscription_vectors::Expected;

pub(super) fn expected_from_name(name: &str) -> Option<Expected> {
    match name {
        "invalid-identifier" => Some(Expected::InvalidIdentifier),
        "invalid-shape" => Some(Expected::InvalidShape),
        "multiple-entries" => Some(Expected::MultipleEntries),
        "decode" => Some(Expected::Decode),
        _ => None,
    }
}

pub(super) struct Vector {
    pub(super) name: String,
    pub(super) family: String,
    pub(super) kind: String,
    pub(super) ty: String,
    pub(super) bytes: Vec<u8>,
    /// Canonical bytes: the expected re-encode when the vector's own bytes
    /// are not canonical (optional `canonicalHex`; falls back to `bytes`).
    pub(super) canonical_bytes: Option<Vec<u8>>,
    pub(super) error: Option<String>,
    /// Wire name of the sampled root variant (root-family accept vectors;
    /// REQUIRED for a `nil_form` vector, used to find its bare-id twin).
    pub(super) variant: Option<String>,
    /// True for the `{id: nil}` map form of a unit variant: the bytes DECODE
    /// to the unit variant, but the canonical re-encode is the bare id, so
    /// byte equality cannot hold (the roots_side oracles pin exactly this).
    pub(super) nil_form: bool,
}

pub(super) fn parse_vector(value: &serde_json::Value) -> Result<Vector, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "entry is not a JSON object".to_string())?;
    let field = |key: &str| -> Result<String, String> {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("missing or non-string field `{key}`"))
    };
    let name = field("name")?;
    let family = field("family")?;
    let kind = field("kind")?;
    let ty = field("type")?;
    let hex = field("hex")?;
    if kind != "accept" && kind != "reject" {
        return Err(format!("`kind` must be `accept` or `reject`, got `{kind}`"));
    }
    if !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(format!(
            "`hex` must be lowercase hex without spaces, got `{hex}`"
        ));
    }
    if hex.len() % 2 != 0 {
        return Err(format!("`hex` has an odd number of digits: `{hex}`"));
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("bad hex in `{name}`: {e}"))?;
    let canonical_hex = match obj.get("canonicalHex") {
        None => None,
        Some(v) => {
            let canonical_hex = v
                .as_str()
                .ok_or_else(|| format!("`{name}`: `canonicalHex` must be a string"))?;
            if !canonical_hex
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                return Err(format!(
                    "`canonicalHex` must be lowercase hex without spaces, got `{canonical_hex}`"
                ));
            }
            if canonical_hex.len() % 2 != 0 {
                return Err(format!(
                    "`canonicalHex` has an odd number of digits: `{canonical_hex}`"
                ));
            }
            Some(canonical_hex.to_owned())
        }
    };
    let canonical_bytes = match canonical_hex {
        None => None,
        Some(canonical_hex) => Some(
            (0..canonical_hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&canonical_hex[i..i + 2], 16))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("bad canonical hex in `{name}`: {e}"))?,
        ),
    };
    let error = match obj.get("error") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("`{name}`: `error` must be a string"))?,
        ),
    };
    if kind == "reject" && error.is_none() {
        return Err(format!("`{name}`: reject vectors require an `error` field"));
    }
    if kind == "accept" && error.is_some() {
        return Err(format!("`{name}`: accept vectors must not carry `error`"));
    }
    if family.is_empty() {
        return Err(format!("`{name}`: `family` must be non-empty"));
    }
    let variant = match obj.get("variant") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("`{name}`: `variant` must be a string"))?,
        ),
    };
    let nil_form = match obj.get("nilForm") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("`{name}`: `nilForm` must be a boolean"))?,
    };
    if nil_form && variant.is_none() {
        return Err(format!("`{name}`: `nilForm` vectors require a `variant`"));
    }
    Ok(Vector {
        name,
        family,
        kind,
        ty,
        bytes,
        canonical_bytes,
        error,
        variant,
        nil_form,
    })
}
