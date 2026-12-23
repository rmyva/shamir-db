//! Schema-catalogue codec helpers: DTO <-> `QueryValue` conversion.
//!
//! Split out of `admin_schema.rs` during the layout sweep. This module owns
//! the serialisation of `FieldRuleDto` rule sets into the catalogue record
//! form and the reverse parsing (catalogue `QueryValue` -> DTOs), plus the
//! `map_insert` utility used when assembling catalogue maps.
//!
//! Nothing is stored as something else: what has no catalogue form is refused.
//! The catalogue spells names; `one_of` map keys included.

use crate::query::admin::{
    CompareDto, ConstraintsDto, FieldRuleDto, FkAction, ForeignKeyDto, NumDto,
};
use crate::query::filter::{
    filter_value_to_query_value as fv_to_qv_literal,
    query_value_to_filter_value as qv_to_fv_literal, FilterExprOp, FilterValue, FnCall,
};
use crate::types::common::{new_map, TMap};
use crate::types::value::QueryValue;
use shamir_query_types::read::{BindingSlot, FieldId, IdPath};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_types::core::interner::{Interner, InternerKey};

use crate::shamir_db::shamir_db::schema_management::SCHEMA_VERSION_FIELD;

/// The table record's schema version; absent or non-integer reads as 0.
pub(super) fn schema_version_of(rec: &QueryValue) -> u64 {
    rec.get(SCHEMA_VERSION_FIELD)
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as u64
}

/// Insert a `(key, value)` pair into a `QueryValue::Map` in place.
///
/// `QueryValue` exposes `as_object` (immutable) but no `as_object_mut`;
/// this helper does the in-place mutation via pattern matching.
pub(super) fn map_insert(qv: &mut QueryValue, key: &str, value: QueryValue) {
    if let QueryValue::Map(m) = qv {
        m.insert(key.to_string(), value);
    }
}
// ── serialisation helpers ──────────────────────────────────────────────────

/// Serialise a list of DTO rules into the **catalogue form** (paths as
/// interned-id `List[Int]`, exactly the shape `parse_schema` reads).
/// Fails on a literal or a field id that has no catalogue form.
pub(super) fn serialise_rules(
    rules: &[FieldRuleDto],
    interner: &Interner,
) -> Result<QueryValue, DbError> {
    let items: Vec<QueryValue> = rules
        .iter()
        .map(|r| serialise_one_rule_catalogue(r, interner))
        .collect::<Result<_, DbError>>()?;
    Ok(QueryValue::List(items))
}

/// Serialise one rule into the catalogue Map form (interned path ids).
fn serialise_one_rule_catalogue(
    rule: &FieldRuleDto,
    interner: &Interner,
) -> Result<QueryValue, DbError> {
    let mut m = new_map();

    // path: List[Int] — the numeric DTO already carries published field ids.
    let path_ids: Vec<QueryValue> = rule
        .path
        .segments()
        .iter()
        .map(|seg| QueryValue::Int(seg.get() as i64))
        .collect();
    m.insert("path".to_string(), QueryValue::List(path_ids));

    // type: Str.
    m.insert("type".to_string(), QueryValue::Str(rule.r#type.clone()));

    // Constraints (optional fields, only inserted when present).
    insert_constraint_fields(&mut m, &rule.constraints, interner)?;

    // F-17 (#810) — persist `keyset_safe` only when true (omit when false
    // so legacy catalogue rows stay byte-identical).
    if rule.keyset_safe {
        m.insert("keyset_safe".to_string(), QueryValue::Bool(true));
    }

    Ok(QueryValue::Map(m))
}

/// Reverse-resolve one published field id to its spelling (flat wire form).
fn id_str(interner: &Interner, id: u64) -> Option<String> {
    interner
        .get_str(&InternerKey::new(id))
        .map(|s| s.to_string())
}

/// The refusal of rules [`serialise_rules`] cannot store.
pub(super) fn serialise_refusal(error: DbError) -> crate::query::batch::BatchError {
    let code = match &error {
        DbError::Validation(_) => "bad_schema",
        other => other.code().unwrap_or("internal_error"),
    };
    crate::query::batch::BatchError::QueryError {
        alias: String::new(),
        message: error.to_string(),
        code: Some(code.to_string()),
    }
}

fn unstorable(what: impl Into<String>) -> DbError {
    DbError::Validation(what.into())
}

/// The name behind a field id a rule mentions.
fn spelled(interner: &Interner, id: u64) -> Result<String, DbError> {
    id_str(interner, id).ok_or_else(|| unstorable(format!("unknown field id {id}")))
}

/// A `one_of` member in the catalogue form. Map keys are spelled by name, as
/// records hold them, at every depth.
fn member_to_catalogue(member: &DVal, interner: &Interner) -> Result<QueryValue, DbError> {
    Ok(match member {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Uint(v) => QueryValue::from(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(
            items
                .iter()
                .map(|item| member_to_catalogue(item, interner))
                .collect::<Result<_, _>>()?,
        ),
        DVal::Map(members) => {
            let mut out = new_map();
            for (field, value) in members {
                out.insert(
                    spelled(interner, field.get())?,
                    member_to_catalogue(value, interner)?,
                );
            }
            QueryValue::Map(out)
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => {
            return Err(unstorable("one_of takes literal values only"))
        }
    })
}

/// The inverse of [`member_to_catalogue`].
fn member_from_catalogue(value: &QueryValue, interner: &Interner) -> Result<DVal, String> {
    Ok(match value {
        QueryValue::Null => DVal::Null,
        QueryValue::Bool(b) => DVal::Bool(*b),
        QueryValue::Int(i) => DVal::Int(*i),
        QueryValue::F64(f) => DVal::Float(*f),
        QueryValue::Str(s) => DVal::String(s.clone()),
        QueryValue::Bin(b) => DVal::Binary(b.clone()),
        QueryValue::Big(big) => match (i64::try_from(big.clone()), u64::try_from(big.clone())) {
            (Ok(v), _) => DVal::Int(v),
            (_, Ok(v)) => DVal::Uint(v),
            _ => return Err(format!("one_of holds an integer out of range: {big}")),
        },
        QueryValue::List(items) => DVal::Array(
            items
                .iter()
                .map(|item| member_from_catalogue(item, interner))
                .collect::<Result<_, _>>()?,
        ),
        QueryValue::Map(members) => {
            let mut out = TMap::default();
            for (name, value) in members {
                let field = interner
                    .get_ind(name)
                    .and_then(|key| FieldId::new(key.id()))
                    .ok_or_else(|| {
                        format!(
                            "one_of names a field the repository does not know: {name:?}; \
                             set the schema again"
                        )
                    })?;
                out.insert(field, member_from_catalogue(value, interner)?);
            }
            DVal::Map(out)
        }
        QueryValue::Dec(_) | QueryValue::Set(_) => {
            return Err("one_of holds a decimal or a set".to_string())
        }
    })
}

/// Register the names a map stored in `one_of` uses.
fn intern_member_names(value: &QueryValue, interner: &Interner) -> Result<(), String> {
    match value {
        QueryValue::List(items) => {
            for item in items {
                intern_member_names(item, interner)?;
            }
        }
        QueryValue::Map(members) => {
            for (name, value) in members {
                interner.touch_ind(name).map_err(|e| e.to_string())?;
                intern_member_names(value, interner)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Insert the optional constraint fields from a DTO into a catalogue/flat
/// Map. Shared by both serialisers — the constraint fields are identical in
/// both forms (only `path` differs).
fn insert_constraint_fields(
    m: &mut TMap<String, QueryValue>,
    c: &ConstraintsDto,
    interner: &Interner,
) -> Result<(), DbError> {
    if let Some(v) = c.required {
        m.insert("required".to_string(), QueryValue::Bool(v));
    }
    if let Some(v) = c.nullable {
        m.insert("nullable".to_string(), QueryValue::Bool(v));
    }
    if let Some(v) = c.unsigned {
        m.insert("unsigned".to_string(), QueryValue::Bool(v));
    }
    if let Some(n) = &c.min {
        m.insert(
            "min".to_string(),
            match n {
                NumDto::Int(i) => QueryValue::Int(*i),
                NumDto::F64(f) => QueryValue::F64(*f),
            },
        );
    }
    if let Some(n) = &c.max {
        m.insert(
            "max".to_string(),
            match n {
                NumDto::Int(i) => QueryValue::Int(*i),
                NumDto::F64(f) => QueryValue::F64(*f),
            },
        );
    }
    if let Some(v) = c.len {
        m.insert("len".to_string(), QueryValue::Int(v as i64));
    }
    if let Some(v) = c.max_len {
        m.insert("max_len".to_string(), QueryValue::Int(v as i64));
    }
    if let Some(v) = c.min_len {
        m.insert("min_len".to_string(), QueryValue::Int(v as i64));
    }
    if let Some(items) = &c.one_of {
        let members = items
            .iter()
            .map(|item| member_to_catalogue(item, interner))
            .collect::<Result<_, _>>()?;
        m.insert("one_of".to_string(), QueryValue::List(members));
    }
    // ③.2c — default: literals directly, expressions as named marker maps.
    if let Some(fv) = &c.default {
        let qv = filter_value_to_catalogue_qv(fv).ok_or_else(|| {
            unstorable(format!(
                "default takes a literal, or $fn over literals: {fv:?}"
            ))
        })?;
        m.insert("default".to_string(), qv);
    }
    if let Some(s) = &c.array_of {
        m.insert("array_of".to_string(), QueryValue::Str(s.clone()));
    }
    // Phase B fields.
    if let Some(s) = &c.scalar {
        m.insert("scalar".to_string(), QueryValue::Str(s.clone()));
    }
    if let Some(s) = &c.format {
        m.insert("format".to_string(), QueryValue::Str(s.clone()));
    }
    if let Some(cmp) = &c.compare {
        let mut cmp_m = new_map();
        let other_list: Vec<QueryValue> = cmp
            .other
            .segments()
            .iter()
            .map(|seg| spelled(interner, seg.get()).map(QueryValue::Str))
            .collect::<Result<_, _>>()?;
        cmp_m.insert("other".to_string(), QueryValue::List(other_list));
        cmp_m.insert("op".to_string(), QueryValue::Str(cmp.op.clone()));
        m.insert("compare".to_string(), QueryValue::Map(cmp_m));
    }
    // Phase C3 — unique.
    if let Some(v) = c.unique {
        m.insert("unique".to_string(), QueryValue::Bool(v));
    }
    // ③.2d — server-stamping flags (omit when false — legacy rows stay unchanged).
    if c.auto_now {
        m.insert("auto_now".to_string(), QueryValue::Bool(true));
    }
    if c.auto_now_add {
        m.insert("auto_now_add".to_string(), QueryValue::Bool(true));
    }
    // Phase C2 — foreign_key.
    if let Some(fk) = &c.foreign_key {
        let mut fk_m = new_map();
        fk_m.insert(
            "ref_table".to_string(),
            QueryValue::Str(fk.ref_table.clone()),
        );
        let [ref_field] = fk.ref_field.segments() else {
            return Err(unstorable("foreign_key references one field"));
        };
        fk_m.insert(
            "ref_field".to_string(),
            QueryValue::Str(spelled(interner, ref_field.get())?),
        );
        // Phase D — persist the ON DELETE action so reverse-FK discovery
        // (RESTRICT / CASCADE / SET NULL) survives the catalogue round-trip.
        // Mirrors `foreign_key_dto_from_qv` read mapping. NoAction is omitted
        // so legacy rows (and the common default) stay byte-identical.
        let on_delete = match fk.on_delete {
            FkAction::Restrict => Some("restrict"),
            FkAction::Cascade => Some("cascade"),
            FkAction::SetNull => Some("set_null"),
            FkAction::NoAction => None,
        };
        if let Some(action) = on_delete {
            fk_m.insert("on_delete".to_string(), QueryValue::Str(action.to_string()));
        }
        // Phase ②.2a — persist the ON UPDATE action (surface only; enforcement
        // lands in ②.2b). Symmetric to `on_delete` above; NoAction is omitted
        // so legacy rows (and the default) stay byte-identical.
        let on_update = match fk.on_update {
            FkAction::Restrict => Some("restrict"),
            FkAction::Cascade => Some("cascade"),
            FkAction::SetNull => Some("set_null"),
            FkAction::NoAction => None,
        };
        if let Some(action) = on_update {
            fk_m.insert("on_update".to_string(), QueryValue::Str(action.to_string()));
        }
        m.insert("foreign_key".to_string(), QueryValue::Map(fk_m));
    }
    Ok(())
}

/// Lowercase wire spelling for each [`FilterExprOp`] (matches the op names
/// `parse_expr_op` accepts on the read path).
fn expr_op_name(op: FilterExprOp) -> &'static str {
    match op {
        FilterExprOp::Add => "add",
        FilterExprOp::Sub => "sub",
        FilterExprOp::Mul => "mul",
        FilterExprOp::Div => "div",
        FilterExprOp::Mod => "mod",
        FilterExprOp::Neg => "neg",
        FilterExprOp::Concat => "concat",
        FilterExprOp::Lower => "lower",
        FilterExprOp::Upper => "upper",
        FilterExprOp::Trim => "trim",
        FilterExprOp::Length => "length",
        FilterExprOp::And => "and",
        FilterExprOp::Or => "or",
        FilterExprOp::Not => "not",
        FilterExprOp::Eq => "eq",
        FilterExprOp::Ne => "ne",
        FilterExprOp::Gt => "gt",
        FilterExprOp::Gte => "gte",
        FilterExprOp::Lt => "lt",
        FilterExprOp::Lte => "lte",
    }
}

/// Project a default [`FilterValue`] into its catalogue [`QueryValue`] form:
/// literals directly, expression variants as the historical named marker
/// maps (`{"$fn": ...}`, `{"$expr": ...}`, `{"$param": slot}`). `Cond` has
/// no catalogue form the read path accepts, so it returns `None`.
fn filter_value_to_catalogue_qv(fv: &FilterValue) -> Option<QueryValue> {
    // Literal path: direct, zero-copy conversion.
    if let Some(qv) = fv_to_qv_literal(fv) {
        return Some(qv);
    }
    match fv {
        FilterValue::Param { slot } => i64::try_from(slot.0).ok().map(|slot| {
            let mut param = new_map();
            param.insert("$param".to_string(), QueryValue::Int(slot));
            QueryValue::Map(param)
        }),
        FilterValue::FnCall { call } => {
            let body = match call {
                FnCall::Simple(name) => QueryValue::Str(name.clone()),
                FnCall::Complex { name, args } => {
                    let mut m = new_map();
                    m.insert("name".to_string(), QueryValue::Str(name.clone()));
                    if !args.is_empty() {
                        let projected: Option<Vec<QueryValue>> =
                            args.iter().map(filter_value_to_catalogue_qv).collect();
                        m.insert("args".to_string(), QueryValue::List(projected?));
                    }
                    QueryValue::Map(m)
                }
            };
            let mut m = new_map();
            m.insert("$fn".to_string(), body);
            Some(QueryValue::Map(m))
        }
        FilterValue::Expr { expr } => {
            let mut body = new_map();
            body.insert(
                "op".to_string(),
                QueryValue::Str(expr_op_name(expr.op).to_string()),
            );
            let args: Option<Vec<QueryValue>> =
                expr.args.iter().map(filter_value_to_catalogue_qv).collect();
            body.insert("args".to_string(), QueryValue::List(args?));
            let mut m = new_map();
            m.insert("$expr".to_string(), QueryValue::Map(body));
            Some(QueryValue::Map(m))
        }
        // The reader's typed lowering refuses `$cond` marker maps.
        _ => None,
    }
}

// ── deserialisation helper (catalogue → DTO, de-interned) ──────────────────

pub(super) fn checked_catalogue_rules(
    value: Option<&QueryValue>,
    interner: &Interner,
) -> Result<Vec<FieldRuleDto>, crate::query::batch::BatchError> {
    match value {
        Some(qv) => dto_list_from_catalogue(qv, interner).map_err(|message| {
            crate::query::batch::BatchError::QueryError {
                alias: String::new(),
                message,
                code: Some("bad_schema".to_string()),
            }
        }),
        None => Ok(Vec::new()),
    }
}

/// Parse a catalogue-form schema (`List[Map]` with interned path ids) back
/// into the wire DTO form (flat string paths). Used by add/remove/get.
pub(super) fn dto_list_from_catalogue(
    qv: &QueryValue,
    interner: &Interner,
) -> Result<Vec<FieldRuleDto>, String> {
    let items = match qv {
        QueryValue::List(l) => l,
        _ => return Ok(Vec::new()),
    };
    for item in items {
        if let Some(fk) = item.get("foreign_key") {
            let map = fk.as_object().ok_or("invalid foreign key record")?;
            for field in ["on_delete", "on_update"] {
                if let Some(value) = map.get(field) {
                    match value.as_str() {
                        Some("no_action" | "restrict" | "cascade" | "set_null") => {}
                        _ => return Err(format!("invalid foreign key {field}: {value:?}")),
                    }
                }
            }
        }
    }
    items
        .iter()
        .filter_map(|item| {
            let one_of = match item.get("one_of") {
                Some(QueryValue::List(members)) => match members
                    .iter()
                    .map(|member| member_from_catalogue(member, interner))
                    .collect::<Result<Vec<_>, _>>()
                {
                    Ok(members) => Some(members),
                    Err(error) => return Some(Err(error)),
                },
                _ => None,
            };
            dto_one_from_catalogue(item, one_of, interner).map(Ok)
        })
        .collect()
}

/// The stored rules a mutation is about to rewrite. A map stored by name,
/// before field ids, may use a name the dictionary lacks: register it, so the
/// rule is kept.
pub(super) fn rules_to_rewrite(
    value: Option<&QueryValue>,
    interner: &Interner,
) -> Result<Vec<FieldRuleDto>, crate::query::batch::BatchError> {
    if let Some(QueryValue::List(rules)) = value {
        for members in rules.iter().filter_map(|rule| rule.get("one_of")) {
            intern_member_names(members, interner).map_err(|message| {
                crate::query::batch::BatchError::QueryError {
                    alias: String::new(),
                    message,
                    code: Some("bad_schema".to_string()),
                }
            })?;
        }
    }
    checked_catalogue_rules(value, interner)
}

/// Parse one catalogue rule Map into a DTO (de-interning the path).
fn dto_one_from_catalogue(
    item: &QueryValue,
    one_of: Option<Vec<DVal>>,
    interner: &Interner,
) -> Option<FieldRuleDto> {
    let m = item.as_object()?;

    // path: List[Int] of published field ids → IdPath (no dictionary lookups).
    let path_ids = m.get("path")?.as_array()?;
    let segments: Vec<FieldId> = path_ids
        .iter()
        .map(|id_val| id_val.as_i64().and_then(|id| FieldId::new(id as u64)))
        .collect::<Option<Vec<_>>>()?;
    let path = IdPath::new(segments)?;

    let r#type = m.get("type")?.as_str()?.to_string();

    let constraints = ConstraintsDto {
        required: m.get("required").and_then(|v| v.as_bool()),
        nullable: m.get("nullable").and_then(|v| v.as_bool()),
        unsigned: m.get("unsigned").and_then(|v| v.as_bool()),
        min: m.get("min").and_then(num_dto_from_qv),
        max: m.get("max").and_then(num_dto_from_qv),
        len: m.get("len").and_then(|v| v.as_i64()).map(|v| v as u64),
        max_len: m.get("max_len").and_then(|v| v.as_i64()).map(|v| v as u64),
        min_len: m.get("min_len").and_then(|v| v.as_i64()).map(|v| v as u64),
        one_of,
        // ③.2c — default (literal or expression; extends ②.4b literal-only).
        // READ: QueryValue → FilterValue.
        // Literals use a direct match. Marker maps ({"$fn":...}) fall back to
        // typed lowering. On genuine decode failure
        // we log a warning — the default is dropped (boot-resilience preserved),
        // but the failure is visible in the log instead of being silent.
        default: m
            .get("default")
            .and_then(|qv| catalogue_qv_to_filter_value(qv, "dto_one_from_catalogue", "default")),
        array_of: m.get("array_of").and_then(|v| v.as_str()).map(String::from),
        scalar: m.get("scalar").and_then(|v| v.as_str()).map(String::from),
        format: m.get("format").and_then(|v| v.as_str()).map(String::from),
        compare: m
            .get("compare")
            .and_then(|v| compare_dto_from_qv(v, interner)),
        foreign_key: m
            .get("foreign_key")
            .and_then(|v| foreign_key_dto_from_qv(v, interner)),
        unique: m.get("unique").and_then(|v| v.as_bool()),
        // ③.2d — server-stamping flags (absent = false for legacy rows).
        auto_now: m.get("auto_now").and_then(|v| v.as_bool()).unwrap_or(false),
        auto_now_add: m
            .get("auto_now_add")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    };

    Some(FieldRuleDto {
        path,
        r#type,
        constraints,
        // F-17 (#810) — absent in pre-fix rows = false (unproven).
        keyset_safe: m
            .get("keyset_safe")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    })
}

/// Extract a `NumDto` from a catalogue QueryValue.
fn num_dto_from_qv(v: &QueryValue) -> Option<NumDto> {
    match v {
        QueryValue::Int(i) => Some(NumDto::Int(*i)),
        QueryValue::F64(f) => Some(NumDto::F64(*f)),
        _ => None,
    }
}

/// Extract a `ForeignKeyDto` from a catalogue Map.
fn foreign_key_dto_from_qv(v: &QueryValue, interner: &Interner) -> Option<ForeignKeyDto> {
    let m = v.as_object()?;
    let ref_table = m.get("ref_table")?.as_str()?.to_string();
    let ref_field_name = m.get("ref_field")?.as_str()?;
    let ref_key = interner.get_ind(ref_field_name)?;
    let ref_field = IdPath::new(vec![FieldId::new(ref_key.id())?])?;
    // Legacy catalogue rows written before on_delete exist — default to
    // NoAction (the serde/wire default) so they round-trip unchanged.
    let on_delete = match m.get("on_delete").and_then(|v| v.as_str()) {
        Some("no_action") => FkAction::NoAction,
        Some("restrict") => FkAction::Restrict,
        Some("cascade") => FkAction::Cascade,
        Some("set_null") => FkAction::SetNull,
        _ => FkAction::default(),
    };
    // Phase ②.2a — read on_update (surface only; enforcement lands in ②.2b).
    // Legacy rows without the field default to NoAction, mirroring on_delete.
    let on_update = match m.get("on_update").and_then(|v| v.as_str()) {
        Some("no_action") => FkAction::NoAction,
        Some("restrict") => FkAction::Restrict,
        Some("cascade") => FkAction::Cascade,
        Some("set_null") => FkAction::SetNull,
        _ => FkAction::default(),
    };
    Some(ForeignKeyDto {
        ref_table,
        ref_field,
        on_delete,
        on_update,
    })
}

/// Decode a persisted `$param` (or legacy `Param`) catalogue default into its
/// numeric binding slot.
fn param_filter_value_from_catalogue(qv: &QueryValue) -> Option<FilterValue> {
    let m = qv.as_object()?;
    if m.len() != 1 {
        return None;
    }
    let slot = m.get("$param").or_else(|| m.get("Param"))?;
    let slot = match slot {
        QueryValue::Int(v) if *v >= 0 => *v as u64,
        QueryValue::Big(v) => u64::try_from(v.clone()).ok()?,
        _ => return None,
    };
    Some(FilterValue::Param {
        slot: BindingSlot(slot),
    })
}

/// Convert a catalogue [`QueryValue`] back to a [`FilterValue`].
///
/// Strategy (READ path):
/// 1. Literal variants (Null/Bool/Int/F64/Str/Bin/List) → direct match via
///    [`qv_to_fv_literal`] (no lowering, zero-copy for common case).
/// 2. `Map` (expression defaults such as `{"$fn": ...}`) and exotic types
///    (Dec/Big/Set) → typed lowering via
///    [`FilterValue::try_from_query_value_ref`].
/// 3. Genuine failure → `log::warn!` with context (caller + field name) and
///    `None` (default is dropped, boot-resilience preserved — no panic).
fn catalogue_qv_to_filter_value(qv: &QueryValue, caller: &str, field: &str) -> Option<FilterValue> {
    // Tier 1: direct literal match.
    if let Some(fv) = qv_to_fv_literal(qv) {
        return Some(fv);
    }
    // Tier 1b: persisted binding-slot default.
    if let Some(fv) = param_filter_value_from_catalogue(qv) {
        return Some(fv);
    }
    // Tier 2: typed lowering for Map (expression defaults) and exotic types.
    if let Ok(fv) = FilterValue::try_from_query_value_ref(qv) {
        return Some(fv);
    }
    // Tier 3: genuine decode failure — log visibly, drop gracefully.
    log::warn!(
        "admin_schema::{}: catalogue default decode failed for field '{}' — \
         dropped. qv = {:?}",
        caller,
        field,
        qv
    );
    None
}

/// Extract a `CompareDto` from a catalogue Map.
fn compare_dto_from_qv(v: &QueryValue, interner: &Interner) -> Option<CompareDto> {
    let m = v.as_object()?;
    let other_arr = m.get("other")?.as_array()?;
    let segments: Vec<FieldId> = other_arr
        .iter()
        .filter_map(|s| s.as_str())
        .map(|name| interner.get_ind(name))
        .map(|key| key.and_then(|k| FieldId::new(k.id())))
        .collect::<Option<Vec<_>>>()?;
    let other = IdPath::new(segments)?;
    let op = m.get("op")?.as_str()?.to_string();
    Some(CompareDto { other, op })
}
