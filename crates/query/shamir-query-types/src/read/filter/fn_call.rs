//! System function call ($fn).

use crate::wire::codec::WireCodec;

use super::FilterValue;

/// System function call ($fn).
///
/// Supports both simple (no args) and complex (with args) forms.
///
/// # Examples
///
/// ```text
/// // Simple (no args)
/// { "$fn": "NOW" }
/// { "$fn": "UUID" }
///
/// // With args
/// { "$fn": { "name": "COALESCE", "args": [null, "default"] } }
/// { "$fn": { "name": "SUBSTRING", "args": [{ "$ref": "name" }, 0, 10] } }
/// ```
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", untagged)]
#[wire_codec(crate = "crate")]
pub enum FnCall {
    /// Simple form: just function name (no arguments)
    Simple(String),
    /// Complex form: name + arguments
    Complex {
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<FilterValue>,
    },
}

impl FnCall {
    /// Create a simple function call (no args)
    pub fn simple(name: impl Into<String>) -> Self {
        FnCall::Simple(name.into())
    }

    /// Create a complex function call with args
    pub fn complex(name: impl Into<String>, args: Vec<FilterValue>) -> Self {
        FnCall::Complex {
            name: name.into(),
            args,
        }
    }

    /// Get the function name
    pub fn name(&self) -> &str {
        match self {
            FnCall::Simple(name) => name,
            FnCall::Complex { name, .. } => name,
        }
    }

    /// Get the arguments (empty for simple form)
    pub fn args(&self) -> &[FilterValue] {
        match self {
            FnCall::Simple(_) => &[],
            FnCall::Complex { args, .. } => args,
        }
    }
}
