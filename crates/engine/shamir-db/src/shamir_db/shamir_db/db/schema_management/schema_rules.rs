//! Declarative schema parsing: persisted catalogue `List[Map]` rules →
//! typed `FieldRule`s. Split from the former `schema_management.rs`.

use crate::{DbError, DbResult};
use shamir_engine::query::filter::{query_value_to_filter_value as qv_to_fv_literal, FilterValue};
use shamir_engine::validator::schema::constraints::{Constraints, Num};
use shamir_engine::validator::schema::type_tag::TypeTag;
use shamir_engine::validator::schema::{CompareOp, CrossFieldCompare, FieldRule, FkAction};
use shamir_types::core::interner::Interner;
use shamir_types::types::value::QueryValue;

use super::stored_literals::holds_param;

// ── Catalogue field names (stable on-disk contract) ─────────────────────

/// Catalogue field: the declarative schema (List of Map rules).
pub const SCHEMA_FIELD: &str = "schema";
/// Catalogue field: persistent RecordId of the schema validator.
pub const SCHEMA_VALIDATOR_ID_FIELD: &str = "schema_validator_id";
/// Catalogue field: monotonic schema version for optimistic concurrency.
/// Used by ALTER DDL (Phase A — DDL sub-unit); defined here as the stable
/// on-disk contract so both boot-pass and DDL share the same constant.
#[allow(dead_code)]
pub const SCHEMA_VERSION_FIELD: &str = "schema_version";

/// Auto-binding priority for declarative schema validators.
/// Below user-range [1000, 9999] so schema checks run first.
pub const SCHEMA_VALIDATOR_PRIORITY: u16 = 500;

// ── parse_schema ────────────────────────────────────────────────────────

/// De-intern a persisted schema `List[Map]` into `Vec<FieldRule>`.
///
/// Each map entry has the shape:
/// ```text
/// { "path": List[Int(id), ...], "type": Str, "required": Bool,
///   "min": Int|F64, "max": Int|F64, "len": Int, "max_len": Int,
///   "min_len": Int, "unsigned": Bool, "nullable": Bool,
///   "one_of": List[...], "array_of": Str }
/// ```
///
/// `path` values are interned field-name ids; they are resolved against
/// `interner` to produce string names.  A missing/unknown id is a hard
/// error (indicates catalogue corruption or interner desync).
pub fn parse_schema(schema: &QueryValue, interner: &Interner) -> DbResult<Vec<FieldRule>> {
    let items = match schema {
        QueryValue::List(items) => items,
        _ => {
            return Err(DbError::Validation("schema must be a List".to_string()));
        }
    };

    let mut rules = Vec::with_capacity(items.len());
    for item in items {
        rules.push(parse_one_rule(item, interner)?);
    }
    Ok(rules)
}

/// Convert a catalogue [`QueryValue`] `default` field back to a [`FilterValue`].
///
/// Strategy (boot-path READ):
/// 1. Literal variants → direct match via [`qv_to_fv_literal`] (no lowering).
/// 2. Marker maps (`{"$fn": ...}`/`{"$expr": ...}`) and exotic types
///    (Dec/Big/Set) → typed lowering via
///    [`FilterValue::try_from_query_value_ref`].
/// 3. Genuine failure → `log::warn!` with the rule path for context; returns
///    `None` so the boot-pass continues (boot-resilience) but the failure is
///    now visible rather than silently discarded.
fn parse_one_rule_default(qv: &QueryValue, item: &QueryValue) -> Option<FilterValue> {
    // Tier 1: direct literal match (no allocation).
    if let Some(fv) = qv_to_fv_literal(qv) {
        return Some(fv);
    }
    // Tier 2: typed lowering for marker maps and exotic types (Dec/Big/Set).
    if let Ok(fv) = FilterValue::try_from_query_value_ref(qv) {
        return Some(fv);
    }
    // A parameter of an earlier version: never stamped, reported at start.
    if holds_param(qv) {
        return None;
    }
    // Tier 3: genuine decode failure — log visibly, drop gracefully.
    let path_hint = item
        .get("path")
        .map(|p| format!("{:?}", p))
        .unwrap_or_else(|| "<unknown>".to_string());
    log::warn!(
        "schema_management::parse_one_rule: catalogue default decode failed \
         for field path {} — default dropped. qv = {:?}",
        path_hint,
        qv
    );
    None
}

/// Parse one rule map, de-interning the `path` field ids.
fn parse_one_rule(item: &QueryValue, interner: &Interner) -> DbResult<FieldRule> {
    // ── path (required) ────────────────────────────────────────────
    let path_ids = item
        .get("path")
        .and_then(|v| v.as_array())
        .ok_or_else(|| DbError::Validation("schema rule missing 'path' List".to_string()))?;

    let mut segments = Vec::with_capacity(path_ids.len());
    for id_val in path_ids {
        let id = id_val
            .as_i64()
            .ok_or_else(|| DbError::Validation("schema path element must be Int".to_string()))?;
        let field_id = shamir_query_types::read::FieldId::new(id as u64)
            .ok_or_else(|| DbError::Validation(format!("schema path: invalid field id {}", id)))?;
        segments.push(field_id);
    }
    let path = shamir_query_types::read::IdPath::new(segments)
        .ok_or_else(|| DbError::Validation("schema path must not be empty".to_string()))?;

    // ── type (required) ────────────────────────────────────────────
    let type_str = item
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| DbError::Validation("schema rule missing 'type' Str".to_string()))?;
    let ty = parse_type_tag(type_str)?;

    // ── constraints (all optional) ─────────────────────────────────
    let required = item
        .get("required")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let nullable = item
        .get("nullable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let unsigned = item
        .get("unsigned")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let min = parse_num_constraint(item, "min");
    let max = parse_num_constraint(item, "max");

    let len = item.get("len").and_then(|v| v.as_i64()).map(|v| v as u64);
    let max_len = item
        .get("max_len")
        .and_then(|v| v.as_i64())
        .map(|v| v as u64);
    let min_len = item
        .get("min_len")
        .and_then(|v| v.as_i64())
        .map(|v| v as u64);

    let one_of = item.get("one_of").and_then(|v| {
        if let QueryValue::List(items) = v {
            Some(items.clone())
        } else {
            None
        }
    });

    // ③.2c — default (literal or expression; extends ②.4b literal-only).
    // READ: QueryValue → FilterValue.
    // Literals use a direct match. Marker maps ({"$fn":...}/{"$expr":...})
    // and exotic types use the typed lowering. On genuine decode failure we
    // log a warning and drop the default so
    // the boot-pass continues — failure is visible, not silent.
    let default: Option<FilterValue> = item
        .get("default")
        .and_then(|qv| parse_one_rule_default(qv, item));

    // F-4: `array_of`/`format`/`compare`/`foreign_key` now distinguish "field
    // absent" (legitimate default / None) from "field present but does not
    // parse" (hard error). Previously a typo'd or malformed value silently
    // collapsed to `None` (or `NoAction` for FK actions), making the DDL
    // report success while dropping the constraint.

    // `array_of`: present-but-unparseable type tag → error (was silent None).
    let array_of = match item.get("array_of") {
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                DbError::Validation(format!("schema 'array_of' must be a Str, got {:?}", v))
            })?;
            Some(parse_type_tag(s).map_err(|_e: DbError| {
                DbError::Validation(format!("schema 'array_of' has unknown type tag: '{s}'"))
            })?)
        }
        None => None,
    };

    // Phase B — scalar-bridge, format, cross-field compare.
    let scalar = item
        .get("scalar")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    // `format`: present-but-unrecognised name → error (was silent None).
    let format = match item.get("format") {
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                DbError::Validation(format!("schema 'format' must be a Str, got {:?}", v))
            })?;
            Some(
                shamir_engine::validator::schema::FormatKind::parse(s).ok_or_else(|| {
                    DbError::Validation(format!("schema 'format' has unknown format: '{s}'"))
                })?,
            )
        }
        None => None,
    };
    // `compare`/`foreign_key`: outer key absent → Ok(None); present-but-
    // malformed inside → Err (was silent None).
    let compare = parse_cross_field_compare(item, interner)?;
    let foreign_key = parse_foreign_key_ref(item, interner)?;
    let unique = item
        .get("unique")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // ③.2d — server-stamping flags (absent in legacy catalogue rows = false).
    let auto_now = item
        .get("auto_now")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let auto_now_add = item
        .get("auto_now_add")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let constraints = Constraints {
        required,
        nullable,
        min,
        max,
        len,
        max_len,
        min_len,
        unsigned,
        one_of,
        default,
        array_of,
        scalar,
        format,
        compare,
        foreign_key,
        unique,
        auto_now,
        auto_now_add,
    };

    // F-17 (#810) — `keyset_safe` proof: absent in pre-fix catalogue rows
    // (serde/manual default = false = unproven). The DDL handlers stamp
    // `true` only when `table.count() == 0` at bind time.
    let keyset_safe = item
        .get("keyset_safe")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    Ok(FieldRule {
        path,
        ty,
        constraints,
        keyset_safe,
    })
}

/// Map a persisted type-tag string to [`TypeTag`].
fn parse_type_tag(s: &str) -> DbResult<shamir_engine::validator::schema::type_tag::TypeTag> {
    match s {
        "string" => Ok(TypeTag::String),
        "int" => Ok(TypeTag::Int),
        "f64" => Ok(TypeTag::F64),
        "dec" => Ok(TypeTag::Dec),
        "bool" => Ok(TypeTag::Bool),
        "bin" => Ok(TypeTag::Bin),
        "list" => Ok(TypeTag::List),
        "map" => Ok(TypeTag::Map),
        "set" => Ok(TypeTag::Set),
        "null" => Ok(TypeTag::Null),
        "any" => Ok(TypeTag::Any),
        other => Err(DbError::Validation(format!(
            "unknown schema type tag: '{}'",
            other
        ))),
    }
}

/// Parse a numeric constraint from a rule map.
fn parse_num_constraint(
    item: &QueryValue,
    field: &str,
) -> Option<shamir_engine::validator::schema::constraints::Num> {
    let v = item.get(field)?;
    if let Some(i) = v.as_i64() {
        Some(Num::Int(i))
    } else {
        v.as_f64().map(Num::F64)
    }
}

/// Parse a foreign-key reference from a catalogue rule Map.
///
/// Catalogue shape:
/// ```text
/// { "foreign_key": { "ref_table": "parent", "ref_field": "id" } }
/// ```
///
/// Returns:
/// - `Ok(None)` when the `"foreign_key"` key is absent (no FK constraint).
/// - `Err(DbError::Validation)` when the key is present but malformed (not a
///   Map, missing `ref_table`/`ref_field`, or an unrecognised `on_delete`/
///   `on_update` action string) — F-4: was previously silently collapsed to
///   `None`, conflating "garbled" with "absent".
/// - `Ok(Some(..))` on success.
fn parse_foreign_key_ref(
    item: &QueryValue,
    interner: &Interner,
) -> DbResult<Option<shamir_engine::validator::schema::ForeignKeyRef>> {
    // Outer key absent → no FK constraint.
    let v = match item.get("foreign_key") {
        Some(v) => v,
        None => return Ok(None),
    };
    let map = v
        .as_object()
        .ok_or_else(|| DbError::Validation("schema 'foreign_key' must be a Map".to_string()))?;
    let ref_table = map
        .get("ref_table")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            DbError::Validation("schema 'foreign_key.ref_table' must be a Str".to_string())
        })?
        .to_string();
    let ref_field_name = map
        .get("ref_field")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            DbError::Validation("schema 'foreign_key.ref_field' must be a Str".to_string())
        })?;
    let ref_key = interner.get_ind(ref_field_name).ok_or_else(|| {
        DbError::Validation(format!(
            "schema 'foreign_key.ref_field': unknown field spelling {ref_field_name:?}"
        ))
    })?;
    let ref_field = shamir_query_types::read::FieldId::new(ref_key.id()).ok_or_else(|| {
        DbError::Validation("schema 'foreign_key.ref_field': invalid field id".to_string())
    })?;
    // Phase D / ②.2a: parse on_delete / on_update actions. Legacy catalogue
    // rows without the fields get NoAction (the FkAction serde/wire default),
    // preserving backward compatibility. A PRESENT-but-unrecognised string is
    // now a hard error (F-4: was previously silently downgraded to NoAction).
    let on_delete = parse_fk_action(v, "on_delete")?;
    let on_update = parse_fk_action(v, "on_update")?;
    Ok(Some(
        shamir_engine::validator::schema::ForeignKeyRef::with_actions(
            ref_table, ref_field, on_delete, on_update,
        ),
    ))
}

/// Parse an `on_delete` / `on_update` referential action from a foreign-key
/// Map value.
///
/// - Field **absent** → `FkAction::NoAction` (documented backward-compat
///   default for legacy rows; do not change — see `parse_foreign_key_ref`).
/// - Field **present** but not a `Str`, or an unrecognised action string →
///   hard `DbError::Validation` (F-4: was previously silently downgraded to
///   `NoAction`, conflating "garbled" with "absent").
fn parse_fk_action(
    fk_map: &QueryValue,
    field: &str,
) -> DbResult<shamir_engine::validator::schema::FkAction> {
    let Some(v) = fk_map.get(field) else {
        return Ok(FkAction::NoAction);
    };
    let s = v.as_str().ok_or_else(|| {
        DbError::Validation(format!(
            "schema 'foreign_key.{field}' must be a Str, got {:?}",
            v
        ))
    })?;
    let action = match s {
        "no_action" => FkAction::NoAction,
        "restrict" => FkAction::Restrict,
        "cascade" => FkAction::Cascade,
        "set_null" => FkAction::SetNull,
        _ => {
            return Err(DbError::Validation(format!(
                "schema 'foreign_key.{field}' has unknown action: '{s}'"
            )));
        }
    };
    Ok(action)
}

/// Parse a cross-field compare constraint from a catalogue rule Map.
///
/// Catalogue shape:
/// ```text
/// { "compare": { "other": List[Str, ...], "op": "<" | "<=" | "==" | "!=" | ">=" | ">" } }
/// ```
/// The `other` path is a list of plain field-name strings (NOT interned ids —
/// cross-field paths are declarative and not stored on the interned hot path).
///
/// Returns:
/// - `Ok(None)` when the `"compare"` key is absent (no compare constraint).
/// - `Err(DbError::Validation)` when the key is present but malformed (not a
///   Map, `other` missing/not-a-List/empty/non-string elements, `op` missing/
///   not-a-Str/unrecognised) — F-4: was previously silently collapsed to
///   `None`.
/// - `Ok(Some(..))` on success.
fn parse_cross_field_compare(
    item: &QueryValue,
    interner: &Interner,
) -> DbResult<Option<shamir_engine::validator::schema::CrossFieldCompare>> {
    // Outer key absent → no compare constraint.
    let v = match item.get("compare") {
        Some(v) => v,
        None => return Ok(None),
    };
    let map = v
        .as_object()
        .ok_or_else(|| DbError::Validation("schema 'compare' must be a Map".to_string()))?;
    let other_arr = map.get("other").and_then(|v| v.as_array()).ok_or_else(|| {
        DbError::Validation("schema 'compare.other' must be a List[Str]".to_string())
    })?;
    let other: Vec<shamir_query_types::read::FieldId> = other_arr
        .iter()
        .map(|s| {
            let name = s.as_str().ok_or_else(|| {
                DbError::Validation("schema 'compare.other' must be a List[Str]".to_string())
            })?;
            let key = interner.get_ind(name).ok_or_else(|| {
                DbError::Validation(format!(
                    "schema 'compare.other': unknown field spelling {name:?}"
                ))
            })?;
            shamir_query_types::read::FieldId::new(key.id()).ok_or_else(|| {
                DbError::Validation("schema 'compare.other': invalid field id".to_string())
            })
        })
        .collect::<DbResult<Vec<_>>>()?;
    if other.is_empty() {
        return Err(DbError::Validation(
            "schema 'compare.other' must not be empty".to_string(),
        ));
    }
    let op_str = map
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or_else(|| DbError::Validation("schema 'compare.op' must be a Str".to_string()))?;
    let op = match op_str {
        "<" => CompareOp::Lt,
        "<=" => CompareOp::Le,
        "==" => CompareOp::Eq,
        "!=" => CompareOp::Ne,
        ">=" => CompareOp::Ge,
        ">" => CompareOp::Gt,
        _ => {
            return Err(DbError::Validation(format!(
                "schema 'compare.op' has unknown operator: '{op_str}'"
            )));
        }
    };
    let other = shamir_query_types::read::IdPath::new(other).ok_or_else(|| {
        DbError::Validation("schema 'compare.other' must not be empty".to_string())
    })?;
    Ok(Some(CrossFieldCompare::new(other, op)))
}

// ── Schema validator name ───────────────────────────────────────────────

/// Canonical name for a table's auto-generated schema validator.
/// Format: `"__schema__/<db>/<repo>/<table>"`.
pub fn schema_validator_name(db: &str, repo: &str, table: &str) -> String {
    format!("__schema__/{}/{}/{}", db, repo, table)
}

/// `name` after its route moved from prefix `from` to `to` (`db/` or
/// `db/repo/`); `None` for any other validator name.
pub(crate) fn moved_schema_validator_name(name: &str, from: &str, to: &str) -> Option<String> {
    let rest = name.strip_prefix("__schema__/")?.strip_prefix(from)?;
    Some(format!("__schema__/{to}{rest}"))
}

// ── ShamirDb integration ────────────────────────────────────────────────
