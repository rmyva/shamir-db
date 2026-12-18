//! Declarative schema DDL operations: set/add/remove/get table schema.

use serde::{Deserialize, Serialize};

use crate::filter::FilterValue;
use crate::ops::write::operand::DVal;
use crate::read::IdPath;
use crate::wire::codec::WireCodec;

use super::fk_action::FkAction;

fn default_repo() -> String {
    "main".to_string()
}

// ── DTO: wire-level rule representation ────────────────────────────────

/// Numeric bound for `min` / `max` constraints on the wire.
///
/// Mirrors [`shamir_engine::validator::schema::constraints::Num`] but
/// lives in the DTO layer so `shamir-query-types` does not depend on
/// `shamir-engine`.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", untagged)]
#[wire_codec(crate = "crate")]
pub enum NumDto {
    /// Integer bound.
    Int(i64),
    /// Floating-point bound.
    F64(f64),
}

/// A single field-rule as it travels over the wire (DDL payload).
///
/// `path` is a strict numeric `IdPath` in the network DTO. The isolated
/// canonical migration adapter retains the historical named semantic form.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRuleDto {
    /// Field path segments as repository-published field IDs.
    pub path: IdPath,
    /// Type tag: `"string"`, `"int"`, `"f64"`, `"dec"`, `"bool"`, `"bin"`,
    /// `"list"`, `"map"`, `"set"`, `"null"`, `"any"`.
    pub r#type: String,
    /// Optional constraints (flattened into the same JSON/msgpack object).
    pub constraints: ConstraintsDto,
    /// Server-computed proof that this rule was bound while the table had
    /// zero rows — i.e. every row the table has ever held was validated
    /// against this rule from the start, making the column provably
    /// homogeneous for the keyset-cursor safety gate
    /// (`order_by_column_is_schema_typed_scalar`,
    /// `crates/server/shamir-server/src/db_handler/cursor_handlers.rs`).
    ///
    /// **SERVER-COMPUTED ONLY.** A client MAY send this field (it's part
    /// of the same wire DTO used for requests), but the server MUST ignore
    /// whatever the client sent and overwrite it with a freshly-computed
    /// `table.count().await? == 0` check at the exact moment the rule is
    /// bound (`handle_add_schema_rule`/`handle_set_table_schema`) — never
    /// trust client input for a correctness-relevant safety flag.
    ///
    /// The serde default is `false` (unproven) so that catalogue records
    /// persisted by code BEFORE this field existed load as NOT
    /// keyset-safe — the honest, conservative choice (those tables fall
    /// back to `PaginationMode::Offset` until their schema is re-declared).
    pub keyset_safe: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldRuleWire {
    path: IdPath,
    r#type: String,
    #[serde(default)]
    keyset_safe: bool,
    required: Option<bool>,
    nullable: Option<bool>,
    unsigned: Option<bool>,
    min: Option<NumDto>,
    max: Option<NumDto>,
    len: Option<u64>,
    max_len: Option<u64>,
    min_len: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::ops::write::operand::serialize_literal_dvals",
        deserialize_with = "crate::ops::write::operand::deserialize_literal_dvals"
    )]
    one_of: Option<Vec<DVal>>,
    default: Option<FilterValue>,
    array_of: Option<String>,
    scalar: Option<String>,
    format: Option<String>,
    compare: Option<CompareDto>,
    foreign_key: Option<ForeignKeyDto>,
    unique: Option<bool>,
    #[serde(default)]
    auto_now: bool,
    #[serde(default)]
    auto_now_add: bool,
}

#[derive(Serialize)]
struct FieldRuleWireRepr<'a> {
    path: &'a IdPath,
    r#type: &'a String,
    #[serde(skip_serializing_if = "crate::admin::types::schema_ops::is_false")]
    keyset_safe: &'a bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<&'a bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nullable: Option<&'a bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unsigned: Option<&'a bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<&'a NumDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<&'a NumDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    len: Option<&'a u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_len: Option<&'a u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_len: Option<&'a u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    one_of: Option<&'a Vec<DVal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<&'a FilterValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    array_of: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scalar: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compare: Option<&'a CompareDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    foreign_key: Option<&'a ForeignKeyDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unique: Option<&'a bool>,
    #[serde(skip_serializing_if = "crate::admin::types::schema_ops::is_false")]
    auto_now: &'a bool,
    #[serde(skip_serializing_if = "crate::admin::types::schema_ops::is_false")]
    auto_now_add: &'a bool,
}

fn is_wire_mode() -> bool {
    crate::wire::codec::is_wire_mode()
}

impl Serialize for FieldRuleDto {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "FieldRuleDto requires numeric wire encoding",
            ));
        }
        let c = &self.constraints;
        let wire = FieldRuleWireRepr {
            path: &self.path,
            r#type: &self.r#type,
            keyset_safe: &self.keyset_safe,
            required: c.required.as_ref(),
            nullable: c.nullable.as_ref(),
            unsigned: c.unsigned.as_ref(),
            min: c.min.as_ref(),
            max: c.max.as_ref(),
            len: c.len.as_ref(),
            max_len: c.max_len.as_ref(),
            min_len: c.min_len.as_ref(),
            one_of: c.one_of.as_ref(),
            default: c.default.as_ref(),
            array_of: c.array_of.as_ref(),
            scalar: c.scalar.as_ref(),
            format: c.format.as_ref(),
            compare: c.compare.as_ref(),
            foreign_key: c.foreign_key.as_ref(),
            unique: c.unique.as_ref(),
            auto_now: &c.auto_now,
            auto_now_add: &c.auto_now_add,
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FieldRuleDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(serde::de::Error::custom(
                "FieldRuleDto requires numeric wire decoding",
            ));
        }
        FieldRuleWire::deserialize(deserializer).map(Self::from)
    }
}

impl From<FieldRuleWire> for FieldRuleDto {
    fn from(wire: FieldRuleWire) -> Self {
        Self {
            path: wire.path,
            r#type: wire.r#type,
            keyset_safe: wire.keyset_safe,
            constraints: ConstraintsDto {
                required: wire.required,
                nullable: wire.nullable,
                unsigned: wire.unsigned,
                min: wire.min,
                max: wire.max,
                len: wire.len,
                max_len: wire.max_len,
                min_len: wire.min_len,
                one_of: wire.one_of,
                default: wire.default,
                array_of: wire.array_of,
                scalar: wire.scalar,
                format: wire.format,
                compare: wire.compare,
                foreign_key: wire.foreign_key,
                unique: wire.unique,
                auto_now: wire.auto_now,
                auto_now_add: wire.auto_now_add,
            },
        }
    }
}

/// Constraint fields carried alongside a [`FieldRuleDto`].
///
/// All fields are optional; absent = unconstrained.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintsDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nullable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsigned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<NumDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<NumDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_len: Option<u64>,
    /// Enum constraint: the value must be one of these (literal DVal values).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::ops::write::operand::serialize_literal_dvals",
        deserialize_with = "crate::ops::write::operand::deserialize_literal_dvals"
    )]
    pub one_of: Option<Vec<DVal>>,
    /// Default value (literal or expression) stamped on INSERT for an absent
    /// field (③.2c: extended from Phase ②.4b literal-only to expression).
    ///
    /// - Literal `FilterValue` variants (Null/Bool/Int/Float/String/Binary)
    ///   are serde-untagged-compatible with `QueryValue`, so existing wire
    ///   schemas round-trip unchanged (②.4b regression: literal defaults
    ///   remain on the fast `apply_defaults` path).
    /// - Expression variants (`$fn`, `$ref`, `$expr`, `$cond`) are NEW (③.2c):
    ///   routed through `apply_transforms` as `ComputedDefault(expr)`.
    ///   Evaluated at admission-time through `builtin_scalars()` — the same
    ///   boundary as inline `$fn` fields (`resolve_computed_record`).
    ///   User-registered scalars are NOT available in computed-defaults
    ///   (future work, same boundary as inline-$fn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<FilterValue>,
    /// Array element type constraint (e.g. `"string"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_of: Option<String>,

    /// Phase B — scalar-bridge: name of a registered scalar (built-in
    /// funclib or user) used as a predicate over the field value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scalar: Option<String>,

    /// Phase B — named format check (`"email"` / `"url"` / `"uuid"` / `"date"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,

    /// Phase B — cross-field comparison against another path in the same
    /// record (e.g. `{ "other": ["end"], "op": ">=" }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare: Option<CompareDto>,

    /// Phase C2 — forward-only foreign-key reference.
    /// `{ "ref_table": "parent_table", "ref_field": "id" }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreign_key: Option<ForeignKeyDto>,

    /// Phase C3 — unique constraint.  The field value must not duplicate any
    /// existing row in the same table.  Requires an index on the column at
    /// DDL time (fail-closed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique: Option<bool>,

    /// ③.2d — server-stamping: stamp the server wall-clock nanoseconds onto
    /// this field on EVERY write (INSERT and UPDATE). The server clock is
    /// always authoritative — any caller-supplied value is overwritten.
    ///
    /// Semantic: `updated_at` pattern.  Corresponds to [`TransformSpec::AutoNow`].
    #[serde(
        default,
        skip_serializing_if = "crate::admin::types::schema_ops::is_false"
    )]
    pub auto_now: bool,

    /// ③.2d — server-stamping: stamp the server wall-clock nanoseconds onto
    /// this field on INSERT only, and only when the field is absent.
    /// An explicitly-supplied value (including explicit `Null`) is preserved.
    ///
    /// Semantic: `created_at` pattern.  Corresponds to [`TransformSpec::AutoNowAdd`].
    #[serde(
        default,
        skip_serializing_if = "crate::admin::types::schema_ops::is_false"
    )]
    pub auto_now_add: bool,
}

/// Serde helper: skip serializing a `bool` field when it is `false` (the default).
#[doc(hidden)]
pub fn is_false(v: &bool) -> bool {
    crate::admin::types::db_ops::is_false(v)
}

/// Foreign-key reference descriptor (wire form).
///
/// `ref_table` is text; `ref_field` is one repository-published field ID.
#[derive(Debug, Clone, PartialEq)]
pub struct ForeignKeyDto {
    /// The parent table name (flat, same repo).
    pub ref_table: String,
    /// The flat parent field as exactly one published field-ID segment.
    pub ref_field: IdPath,
    /// Referential action on parent delete (Phase D).
    ///
    /// Serde default is [`FkAction::NoAction`] (so legacy schemas stored
    /// without `on_delete` round-trip unchanged and do not alter delete
    /// behavior on reload). Omitted from the wire via
    /// `skip_serializing_if = "FkAction::is_no_action"`. The *builder* default
    /// for a new foreign key is `Restrict` (safe-by-default), set explicitly by
    /// the builder — not via this serde default.
    pub on_delete: FkAction,
    /// Referential action on parent update (Phase ②.2a — surface only;
    /// enforcement lands in ②.2b).
    ///
    /// Symmetric to [`on_delete`](Self::on_delete): same serde-default /
    /// `skip_serializing_if = "FkAction::is_no_action"` split so legacy schemas
    /// persisted without `on_update` deserialize to [`FkAction::NoAction`] and
    /// round-trip byte-identical. The builder default for a *new* foreign key
    /// is `NoAction` (additive — existing FK callers keep current behavior);
    /// callers wanting a non-default update action use
    /// [`foreign_key_on_update`](shamir_query_builder::ddl::schema::FieldBuilder::foreign_key_on_update)
    /// or
    /// [`foreign_key_with_actions`](shamir_query_builder::ddl::schema::FieldBuilder::foreign_key_with_actions).
    pub on_update: FkAction,
}

/// Cross-field comparison descriptor (wire form).
///
/// `other` is the path of the field to compare against; `op` is the
/// comparison operator as a string (`"<"`, `"<="`, `"=="`, `"!="`,
/// `">="`, `">"`).
#[derive(Debug, Clone, PartialEq)]
pub struct CompareDto {
    /// The other field path as numeric repository-published IDs.
    pub other: IdPath,
    /// Comparison operator: `"<"` / `"<="` / `"=="` / `"!="` / `">="` / `">"`.
    pub op: String,
}

impl Serialize for ForeignKeyDto {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "ForeignKeyDto requires numeric wire encoding",
            ));
        }
        if self.ref_field.segments().len() != 1 {
            return Err(serde::ser::Error::custom(
                "foreign key reference path must contain exactly one segment",
            ));
        }
        #[derive(Serialize)]
        struct Wire<'a> {
            ref_table: &'a String,
            ref_field: &'a IdPath,
            #[serde(skip_serializing_if = "FkAction::is_no_action")]
            on_delete: FkAction,
            #[serde(skip_serializing_if = "FkAction::is_no_action")]
            on_update: FkAction,
        }
        Wire {
            ref_table: &self.ref_table,
            ref_field: &self.ref_field,
            on_delete: self.on_delete,
            on_update: self.on_update,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ForeignKeyDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::de::Error::custom(
                "ForeignKeyDto requires numeric wire decoding",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            ref_table: String,
            ref_field: IdPath,
            #[serde(default)]
            on_delete: FkAction,
            #[serde(default)]
            on_update: FkAction,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.ref_field.segments().len() != 1 {
            return Err(serde::de::Error::custom(
                "foreign key reference path must contain exactly one segment",
            ));
        }
        Ok(Self {
            ref_table: wire.ref_table,
            ref_field: wire.ref_field,
            on_delete: wire.on_delete,
            on_update: wire.on_update,
        })
    }
}

impl Serialize for CompareDto {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "CompareDto requires numeric wire encoding",
            ));
        }
        #[derive(Serialize)]
        struct Wire<'a> {
            other: &'a IdPath,
            op: &'a String,
        }
        Wire {
            other: &self.other,
            op: &self.op,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CompareDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::de::Error::custom(
                "CompareDto requires numeric wire decoding",
            ));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            other: IdPath,
            op: String,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            other: wire.other,
            op: wire.op,
        })
    }
}

// ── Ops ────────────────────────────────────────────────────────────────

/// Whole-replace a table's declarative schema.
///
/// ```text
/// { "set_table_schema": "users", "repo": "main",
///   "schema": [ {path, type, ...} ], "expected_version": 3 }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetTableSchemaOp {
    pub set_table_schema: String,
    #[serde(default = "default_repo")]
    pub repo: String,
    /// The new schema (complete replacement).
    pub schema: Vec<FieldRuleDto>,
    /// Optimistic concurrency: if present, the server checks that the
    /// current `schema_version` matches before applying.  Mismatch
    /// produces `version_conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
}

/// Add (or replace) a single rule in a table's declarative schema.
///
/// Upsert by `path`: if a rule with the same path exists it is replaced,
/// otherwise appended.
///
/// ```text
/// { "add_schema_rule": "users", "repo": "main",
///   "rule": {path, type, ...} }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddSchemaRuleOp {
    pub add_schema_rule: String,
    #[serde(default = "default_repo")]
    pub repo: String,
    pub rule: FieldRuleDto,
}

/// Remove a single rule from a table's declarative schema by path.
///
/// ```text
/// { "remove_schema_rule": "users", "repo": "main",
///   "path": ["email"] }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveSchemaRuleOp {
    pub remove_schema_rule: String,
    #[serde(default = "default_repo")]
    pub repo: String,
    pub path: IdPath,
}

/// Read a table's declarative schema (introspection).
///
/// ```text
/// { "get_table_schema": "users", "repo": "main" }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetTableSchemaOp {
    pub get_table_schema: String,
    #[serde(default = "default_repo")]
    pub repo: String,
}
