//! Index-level DDL operations: create / drop index.

use serde::{Deserialize, Serialize};
use shamir_types::types::record_id::RecordId;

use crate::admin::types::db_ops::is_false;
use crate::ops::write::operand::DVal;
use crate::read::IdPath;

fn default_repo() -> String {
    "main".to_string()
}

/// Literal-only recursive admission for `functional_args` elements:
/// executable and reflective DVal values (also nested in arrays/maps)
/// are refused.
fn contains_nonliteral_arg(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => true,
        DVal::Array(values) => values.iter().any(contains_nonliteral_arg),
        DVal::Map(values) => values.values().any(contains_nonliteral_arg),
        _ => false,
    }
}

/// Decode `functional_args` so a PRESENT field must be a sequence of
/// literal DVal values: explicit `nil` is rejected (so it cannot masquerade
/// as the omitted/`None` default and slip past schema-migration admission),
/// while an ABSENT field still decodes as `None` via `#[serde(default)]`.
fn deserialize_nonnull_literal_dvals<'de, D>(deserializer: D) -> Result<Option<Vec<DVal>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct NonNullLiteralDVals;

    impl<'de> serde::de::Visitor<'de> for NonNullLiteralDVals {
        type Value = Option<Vec<DVal>>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(
                "a sequence of literal DVal values (explicit null is not allowed; \
                 omit the field for None)",
            )
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Err(E::custom(
                "functional_args: explicit null is not valid; omit the field for None",
            ))
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Err(E::custom(
                "functional_args: explicit null is not valid; omit the field for None",
            ))
        }

        fn visit_some<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            // FW-3: format-independent shape guard. Decode through
            // `deserialize_any` with a visitor that only implements
            // `visit_seq`. Under rmp-serde, `deserialize_any` uses
            // `allow_bytes=true`, so an actual array routes to `visit_seq`,
            // while MessagePack BIN (bytes), strings, maps, and scalars
            // route to the visitor's default (rejected) methods such as
            // `visit_bytes` / `visit_str` / `visit_map` instead of being
            // silently interpreted as a sequence of byte elements
            // (pinned rmp-serde 1.3.1 routes BIN-as-sequence through
            // `deserialize_seq` via `any_inner`, so `deserialize_seq` is
            // not sufficient).
            let values = deserializer.deserialize_any(NonNullLiteralDValSeq)?;
            Ok(Some(values))
        }
    }

    /// SeqAccess-only visitor for `functional_args` elements: elements are
    /// recursively deserialized as `DVal` and each is admitted only if it is
    /// a literal (`contains_nonliteral_arg` still recurses into nested
    /// arrays/maps).
    struct NonNullLiteralDValSeq;

    impl<'de> serde::de::Visitor<'de> for NonNullLiteralDValSeq {
        type Value = Vec<DVal>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a sequence of literal DVal values")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = seq.next_element::<DVal>()? {
                if contains_nonliteral_arg(&value) {
                    return Err(serde::de::Error::custom(
                        "executable and reflective values are not valid in literal DVal slots",
                    ));
                }
                values.push(value);
            }
            Ok(values)
        }
    }

    deserializer.deserialize_option(NonNullLiteralDVals)
}

/// Create an index on a table.
///
/// Variants (mutually exclusive):
/// - default — hash-keyed regular index. Equality lookups O(log n).
/// - `unique=true` — hash-keyed unique index with constraint check.
/// - `sorted=true` — value-ordered sorted index. Backs range
///   (`between`/`gt`/`gte`/`lt`/`lte`), `order by field asc + LIMIT
///   K`, and `MIN(field)`. Single-field scalar column only.
///
/// `unique=true` + `sorted=true` is rejected.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateIndexOp {
    pub create_index: String,
    pub table: String,
    pub fields: Vec<IdPath>,
    pub unique: bool,
    /// Register as sorted (value-ordered) index for range / order /
    /// min queries. See doc-comment on the struct.
    pub sorted: bool,
    pub repo: String,

    /// Index type: "btree" (default), "fts", "functional", "vector".
    pub index_type: Option<String>,

    /// FTS tokenizer: "whitespace" (default) or "unicode".
    pub fts_tokenizer: Option<String>,

    /// FTS language hint (for future stemming).
    pub fts_language: Option<String>,

    /// Functional index expression operator: "lower", "upper", "trim",
    /// "length", "substring", "mod", "coalesce", "concat".
    pub functional_op: Option<String>,

    /// Additional args for functional expr (e.g., mod divisor) as literal
    /// DVal values; executable and reflective values are refused. The
    /// manual `Serialize`/`Deserialize` impls below route this field through
    /// the literal-DVal admission helpers.
    pub functional_args: Option<Vec<DVal>>,

    /// Vector dimension (required for vector indexes).
    pub vector_dim: Option<u32>,

    /// Vector metric: "l2", "cosine" (default), "dot".
    pub vector_metric: Option<String>,

    /// Vector quantization (V5.2 #411): "sq8" for SQ8 scalar quantization
    /// (deferred fit at 256 vectors, then a u8-code HNSW graph with
    /// dequant-rescore). `None` / omitted selects the unquantized f32 path.
    pub vector_quantization: Option<String>,

    /// Covering index: extra fields whose values are stored directly in the
    /// index entry so a covered range query is served from the index alone
    /// (no data-store fetch). Only meaningful for `sorted` indexes.
    pub include: Vec<IdPath>,

    /// When `true`, a pre-existing index with the same name is NOT an
    /// error — the operation returns `{"created": false, "existed": true}`.
    pub if_not_exists: bool,
}

impl Serialize for CreateIndexOp {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "CreateIndexOp requires numeric wire encoding",
            ));
        }
        #[derive(Serialize)]
        struct Wire<'a> {
            create_index: &'a String,
            table: &'a String,
            fields: &'a Vec<IdPath>,
            unique: bool,
            sorted: bool,
            repo: &'a String,
            #[serde(skip_serializing_if = "Option::is_none")]
            index_type: &'a Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            fts_tokenizer: &'a Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            fts_language: &'a Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            functional_op: &'a Option<String>,
            #[serde(
                skip_serializing_if = "Option::is_none",
                serialize_with = "crate::ops::write::operand::serialize_literal_dvals"
            )]
            functional_args: &'a Option<Vec<DVal>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            vector_dim: &'a Option<u32>,
            #[serde(skip_serializing_if = "Option::is_none")]
            vector_metric: &'a Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            vector_quantization: &'a Option<String>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            include: &'a Vec<IdPath>,
            #[serde(skip_serializing_if = "is_false")]
            if_not_exists: bool,
        }
        Wire {
            create_index: &self.create_index,
            table: &self.table,
            fields: &self.fields,
            unique: self.unique,
            sorted: self.sorted,
            repo: &self.repo,
            index_type: &self.index_type,
            fts_tokenizer: &self.fts_tokenizer,
            fts_language: &self.fts_language,
            functional_op: &self.functional_op,
            functional_args: &self.functional_args,
            vector_dim: &self.vector_dim,
            vector_metric: &self.vector_metric,
            vector_quantization: &self.vector_quantization,
            include: &self.include,
            if_not_exists: self.if_not_exists,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CreateIndexOp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::de::Error::custom(
                "CreateIndexOp requires numeric wire decoding",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            create_index: String,
            table: String,
            fields: Vec<IdPath>,
            #[serde(default)]
            unique: bool,
            #[serde(default)]
            sorted: bool,
            #[serde(default = "default_repo")]
            repo: String,
            #[serde(default)]
            index_type: Option<String>,
            #[serde(default, deserialize_with = "deserialize_fts_tokenizer")]
            fts_tokenizer: Option<String>,
            #[serde(default)]
            fts_language: Option<String>,
            #[serde(default)]
            functional_op: Option<String>,
            #[serde(default, deserialize_with = "deserialize_nonnull_literal_dvals")]
            functional_args: Option<Vec<DVal>>,
            #[serde(default)]
            vector_dim: Option<u32>,
            #[serde(default, deserialize_with = "deserialize_vector_metric")]
            vector_metric: Option<String>,
            #[serde(default, deserialize_with = "deserialize_vector_quantization")]
            vector_quantization: Option<String>,
            #[serde(default)]
            include: Vec<IdPath>,
            #[serde(default)]
            if_not_exists: bool,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            create_index: wire.create_index,
            table: wire.table,
            fields: wire.fields,
            unique: wire.unique,
            sorted: wire.sorted,
            repo: wire.repo,
            index_type: wire.index_type,
            fts_tokenizer: wire.fts_tokenizer,
            fts_language: wire.fts_language,
            functional_op: wire.functional_op,
            functional_args: wire.functional_args,
            vector_dim: wire.vector_dim,
            vector_metric: wire.vector_metric,
            vector_quantization: wire.vector_quantization,
            include: wire.include,
            if_not_exists: wire.if_not_exists,
        })
    }
}

fn valid_fts_tokenizer(value: &str) -> bool {
    let ngram_is_valid = value
        .strip_prefix("ngram")
        .is_some_and(|digits| digits.parse::<u8>().is_ok_and(|n| n > 0));
    matches!(value, "whitespace" | "unicode" | "ngram")
        || ngram_is_valid
        || value.strip_prefix("stemmed_").is_some_and(|lang| {
            matches!(
                lang,
                "english"
                    | "en"
                    | "russian"
                    | "ru"
                    | "arabic"
                    | "ar"
                    | "danish"
                    | "da"
                    | "dutch"
                    | "nl"
                    | "finnish"
                    | "fi"
                    | "french"
                    | "fr"
                    | "german"
                    | "de"
                    | "greek"
                    | "el"
                    | "hungarian"
                    | "hu"
                    | "italian"
                    | "it"
                    | "norwegian"
                    | "no"
                    | "portuguese"
                    | "pt"
                    | "romanian"
                    | "ro"
                    | "spanish"
                    | "es"
                    | "swedish"
                    | "sv"
                    | "tamil"
                    | "ta"
                    | "turkish"
                    | "tr"
            )
        })
}

fn deserialize_fts_tokenizer<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)
        .map_err(|error| serde::de::Error::custom(format!("fts_tokenizer: {error}")))?;
    if let Some(tokenizer) = value.as_deref() {
        if !valid_fts_tokenizer(tokenizer) {
            return Err(serde::de::Error::custom(format!(
                "fts_tokenizer: unknown value '{tokenizer}'"
            )));
        }
    }
    Ok(value)
}

fn deserialize_vector_metric<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)
        .map_err(|error| serde::de::Error::custom(format!("vector_metric: {error}")))?;
    if let Some(metric) = value.as_deref() {
        if !matches!(metric, "l2" | "dot" | "cosine") {
            return Err(serde::de::Error::custom(format!(
                "vector_metric: unknown value '{}' (expected l2, dot, or cosine)",
                metric
            )));
        }
    }
    Ok(value)
}

fn deserialize_vector_quantization<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)
        .map_err(|error| serde::de::Error::custom(format!("vector_quantization: {error}")))?;
    if let Some(quantization) = value.as_deref() {
        if !quantization.eq_ignore_ascii_case("sq8") {
            return Err(serde::de::Error::custom(format!(
                "vector_quantization: unknown value '{}' (expected sq8)",
                quantization
            )));
        }
    }
    Ok(value)
}

/// Rename an index on a table (in-place rekey, no data loss).
///
/// Wire shape: `{ "rename_index": "old_name", "to": "new_name",
///               "table": "users", "repo": "main" }`.
///
/// Semantics:
/// - The index posting-list entries are migrated from the old interned-name
///   prefix to the new one. All index types are handled: regular (hash),
///   unique, sorted, and index2 (fts / functional / vector). index2 backends
///   are rebuilt under the new name because their data is opaque to a raw
///   key-rewrite.
/// - Refuses when the destination name is already taken by any index on the
///   same table.
/// - Refuses when the source index does not exist (unless `if_exists = true`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameIndexOp {
    /// Old index name.
    pub rename_index: String,
    /// New index name.
    pub to: String,
    /// Parent table.
    pub table: String,
    #[serde(default = "default_repo")]
    pub repo: String,
    /// When `true`, renaming a non-existent source index (or one whose
    /// parent db/table is missing) is a silent no-op returning
    /// `{"renamed_index": <source>, "existed": false}` instead of an
    /// error. The destination-occupied rejection is NOT affected by this
    /// flag — it stays a hard error regardless.
    #[serde(default, skip_serializing_if = "is_false")]
    pub if_exists: bool,
    /// Client-supplied correlation ID. If present, the server uses this as
    /// the `op_id` for the operation, enabling the client to poll by this ID
    /// even if the response is lost (crash or disconnect). If absent, the
    /// server mints a fresh `RecordId::new()` (backward compatible).
    ///
    /// Idempotent retry: if this field is set and a status record already
    /// exists for this `request_id`, the server short-circuits and returns
    /// the existing status instead of re-executing the mutation.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::wire::record_id_string::option"
    )]
    pub request_id: Option<RecordId>,
}

/// Drop an index.
///
/// Requires a hex HMAC-SHA256 tag over the canonical v2 operation encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropIndexOp {
    pub drop_index: String,
    pub table: String,
    #[serde(default = "default_repo")]
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac: Option<String>,
    /// When `true`, a missing db, table, or index is a silent no-op
    /// returning `{"existed": false}` instead of an error. When `false`
    /// (the default), any missing entity is a hard `Err`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub if_exists: bool,
    /// Client-supplied correlation ID. If present, the server uses this as
    /// the `op_id` for the operation, enabling the client to poll by this ID
    /// even if the response is lost (crash or disconnect). If absent, the
    /// server mints a fresh `RecordId::new()` (backward compatible).
    ///
    /// Idempotent retry: if this field is set and a status record already
    /// exists for this `request_id`, the server short-circuits and returns
    /// the existing status instead of re-executing the mutation.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::wire::record_id_string::option"
    )]
    pub request_id: Option<RecordId>,
}
