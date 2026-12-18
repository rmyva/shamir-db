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

    /// Row-10 closed argument shapes: pick/omit/object take exactly one array
    /// of literal keys; has_key exactly one literal key; value_nav/exists one
    /// navigation operand; get_path a key array or one navigation operand.
    pub(crate) fn validate_arguments(&self) -> Result<(), &'static str> {
        let (name, args) = match self {
            Self::Simple(name) => (name.as_str(), &[][..]),
            Self::Complex { name, args } => (name.as_str(), args.as_slice()),
        };
        match name.to_ascii_lowercase().as_str() {
            "pick" | "omit" | "object" if args.len() != 1 || !is_key_array(&args[0]) => {
                return Err("function requires one array of literal keys");
            }
            "has_key" if args.len() != 1 || !is_key(&args[0]) => {
                return Err("function requires exactly one literal key");
            }
            "value_nav" | "exists" if args.len() != 1 || !is_navigation(&args[0]) => {
                return Err("function requires one navigation operand");
            }
            "get_path"
                if args.len() != 1 || !(is_key_array(&args[0]) || is_navigation(&args[0])) =>
            {
                return Err("function requires a key array or one navigation operand");
            }
            _ => {}
        }
        Ok(())
    }
}

fn is_key(value: &FilterValue) -> bool {
    matches!(value, FilterValue::LiteralKey { .. })
}

fn is_key_array(value: &FilterValue) -> bool {
    matches!(value, FilterValue::Array(keys) if keys.iter().all(is_key))
}

fn is_navigation(value: &FilterValue) -> bool {
    matches!(value, FilterValue::Navigation { .. })
}
