//! Stored-function DDL operations: create / drop / rename / folder /
//! describe / export / check / alter.

use serde::{Deserialize, Serialize};

use crate::admin::types::db_ops::is_false;
use crate::wire::codec::is_wire_mode;

fn serialize_artifact_refusal<S>(value: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if is_wire_mode() && value.is_some() {
        return Err(serde::ser::Error::custom(
            "function source and module artifacts are not admitted on the network",
        ));
    }
    value.serialize(serializer)
}

fn deserialize_artifact_refusal<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    if is_wire_mode() && value.is_some() {
        return Err(serde::de::Error::custom(
            "function source and module artifacts are not admitted on the network",
        ));
    }
    Ok(value)
}

/// Create (or replace) a stored function from Rust source or pre-compiled WASM.
///
/// Exactly one of `source` or `wasm` must be provided. `wasm` is the raw
/// binary bytes (base64-encoded on the wire).
///
/// `visibility`/`security`/`secret_grants`/`net_grants` thread the
/// in-process `CreateFunctionOptions` fields onto the wire (task #554,
/// #609). Absent/empty values preserve the historical defaults (`Private` /
/// `Invoker` / no secret grants / no egress). `security: "definer"` and
/// non-empty `secret_grants` each require a matching `hmac` tag
/// (conditional — see `check_destructive_hmacs`). `net_grants` is
/// narrowing-only (never exceeds the DB-wide `net_allowlist`), so it does
/// NOT require an `hmac` tag.
///
/// ```text
/// { "create_function": "my_fn", "source": "pub fn shamir_call …", "replace": false }
/// { "create_function": "my_fn", "wasm": "<base64>", "replace": true }
/// { "create_function": "my_fn", "wasm": "<base64>", "security": "definer", "hmac": "<hex>" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFunctionOp {
    pub create_function: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_artifact_refusal",
        deserialize_with = "deserialize_artifact_refusal"
    )]
    pub source: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_artifact_refusal",
        deserialize_with = "deserialize_artifact_refusal"
    )]
    pub wasm: Option<String>,
    #[serde(default)]
    pub replace: bool,
    /// `"public"` or `"private"` (parsed via `Visibility::from_str`,
    /// `shamir-wasm-host/src/meta.rs`). Absent/None → `Visibility::Private`
    /// (unchanged default). No extra gate — Private is already the
    /// default, and setting Public on your own newly-created resource is
    /// harmless (same as the existing chmod-to-Public path, which needs
    /// only ordinary owner+Manage rights already implied by CREATE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    /// `"invoker"` or `"definer"` (parsed via `Security::from_str`).
    /// Absent/None → `Security::Invoker` (unchanged default). Setting
    /// `"definer"` requires an `hmac` tag — see `hmac` below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<String>,
    /// Non-empty requires BOTH `Action::Manage` on `ResourcePath::Root`
    /// AND an `hmac` tag — see `hmac` below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_grants: Vec<String>,
    /// Egress allowlist for this function, INTERSECTED with the DB-wide
    /// `net_allowlist` (can only narrow, never exceed the DB ceiling).
    /// Absent/empty means NO egress for this function (task #609 — matches
    /// `secret_grants`'s restrictive-by-default precedent; no backward-
    /// compatibility default, this repo has not released yet).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub net_grants: Vec<String>,
    /// `"wasm"`, `"rust"` or `"shamir"`. Absent: inferred from which of
    /// `wasm`/`source` is supplied; present: must agree with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// `"auto"`, `"now"` or `"never"`. Absent means `"auto"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimize: Option<String>,
    /// Hex-encoded HMAC-SHA256 tag, required IFF `security == Some("definer")`
    /// or `secret_grants` is non-empty (conditional — NOT required for
    /// every `CreateFunctionOp`, unlike `chmod`/`drop_db`/etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac: Option<String>,
}

/// Drop a stored function by name.
///
/// ```text
/// { "drop_function": "my_fn" }
/// { "drop_function": "my_fn", "if_exists": true }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropFunctionOp {
    pub drop_function: String,
    /// When `true`, dropping a non-existent function is a silent no-op
    /// returning `{"existed": false}` instead of an error.
    #[serde(default, skip_serializing_if = "is_false")]
    pub if_exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac: Option<String>,
}

/// Rename a stored function.
///
/// ```text
/// { "rename_function": "old_name", "to": "new_name" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameFunctionOp {
    pub rename_function: String,
    pub to: String,
}

/// Describe a stored function (language, origin, hash, tier, state).
///
/// ```text
/// { "describe_function": "my_fn" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescribeFunctionOp {
    pub describe_function: String,
}

/// Export a stored function's module bytes (base64), source and hash.
///
/// ```text
/// { "export_function": "my_fn" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportFunctionOp {
    pub export_function: String,
}

///
/// ```text
/// { "wasm": "<base64>" }
/// { "lang": "rust", "source": "pub fn shamir_call …", "optimize": "now" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckFunctionSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_artifact_refusal",
        deserialize_with = "deserialize_artifact_refusal"
    )]
    pub wasm: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_artifact_refusal",
        deserialize_with = "deserialize_artifact_refusal"
    )]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimize: Option<String>,
}

/// Admission-check a module without creating a function.
///
/// ```text
/// { "check_function": { "wasm": "<base64>" } }
/// { "check_function": { "lang": "rust", "source": "pub fn shamir_call …" } }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckFunctionOp {
    pub check_function: CheckFunctionSpec,
}

/// Change a stored function's optimization mode.
///
/// ```text
/// { "alter_function": "my_fn", "optimize": "now" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlterFunctionOp {
    pub alter_function: String,
    pub optimize: String,
}

/// Create a function folder by path segments.
///
/// ```text
/// { "create_function_folder": ["reports", "daily"] }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFunctionFolderOp {
    pub create_function_folder: Vec<String>,
}

/// Rename a function folder (and all nested descendants) by path segments.
///
/// Both `rename_function_folder` (source path) and `to` (destination path) are
/// segment vectors. The rename rekeys the folder record at `from` and every
/// descendant whose path is prefixed by `from + "/"`, preserving `ResourceMeta`.
///
/// ```text
/// { "rename_function_folder": ["a", "b"], "to": ["a", "c"] }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameFunctionFolderOp {
    pub rename_function_folder: Vec<String>,
    pub to: Vec<String>,
}
