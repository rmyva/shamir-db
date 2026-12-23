//! FilterValue — value types supported in filters.

use serde::{Deserialize, Serialize};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use super::filter_enum::validate_row10_navigation_step;
use super::{Cond, FilterExpr, FilterExprOp, FnCall};
use crate::ops::write::operand::DVal;
use crate::read::FieldId;
use crate::read::{BindingSlot, FieldTarget, NavStep, OpSlot, RefStep};

#[path = "../filter_value_decoder.rs"]
mod decoder;

/// Value types supported in filters
#[derive(Debug, Clone, PartialEq)]
pub enum FilterValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Binary(Vec<u8>),
    String(String),
    Array(Vec<FilterValue>),
    /// Reference to another field in the same document
    FieldRef {
        path: FieldTarget,
    },
    /// Reference to another query's result in the same batch
    QueryRef {
        reference: RefStep,
    },
    /// System function call ($fn)
    FnCall {
        call: FnCall,
    },
    /// Expression ($expr)
    Expr {
        expr: FilterExpr,
    },
    /// Conditional ($cond)
    Cond {
        cond: Box<Cond>,
    },
    /// Parameter reference to a request-local binding slot.
    Param {
        slot: BindingSlot,
    },
    /// Literal document key (row 10 reflection): `{13: {0: F}}`.
    LiteralKey {
        key: FieldId,
    },
    /// Value navigation (row 10 reflection): `{14: {0: [step, ...]}}`.
    /// An empty step list is the identity navigation.
    Navigation {
        steps: Vec<NavStep>,
    },
    /// Admitted literal document argument (row 10): `{15: {0: DVal}}`,
    /// never an executable map. Boxed to break the `DVal::Executable`
    /// recursion cycle.
    LiteralDocument {
        value: Box<DVal>,
    },
    /// Reactive builtin event field (wire tag 16): `16: {0: U}` where the
    /// unsigned member `U` in `0..=3` selects the built-in event member.
    /// A distinct variant from [`FilterValue::Param`]: it is never a user
    /// binding slot.
    Reactive {
        field: ReactiveEventField,
    },
}

/// Built-in event member selector for [`FilterValue::Reactive`].
///
/// Wire indices: `0` = table, `1` = op, `2` = key, `3` = commit_version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReactiveEventField {
    /// Event member index 0.
    Table,
    /// Event member index 1.
    Op,
    /// Event member index 2.
    Key,
    /// Event member index 3.
    CommitVersion,
}

impl ReactiveEventField {
    /// Wire member index for this field.
    pub fn index(self) -> u64 {
        match self {
            ReactiveEventField::Table => 0,
            ReactiveEventField::Op => 1,
            ReactiveEventField::Key => 2,
            ReactiveEventField::CommitVersion => 3,
        }
    }

    /// Strict, range-checked conversion from a wire member index.
    pub fn from_index(value: u64) -> Option<Self> {
        match value {
            0 => Some(ReactiveEventField::Table),
            1 => Some(ReactiveEventField::Op),
            2 => Some(ReactiveEventField::Key),
            3 => Some(ReactiveEventField::CommitVersion),
            _ => None,
        }
    }
}

impl Serialize for FilterValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let FilterValue::FnCall { call } = self {
            call.validate_arguments()
                .map_err(serde::ser::Error::custom)?;
        }
        wire::serialize_numeric_filter_value(self, serializer)
    }
}

impl<'de> Deserialize<'de> for FilterValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = decoder::deserialize_wire(deserializer)?;
        if let FilterValue::FnCall { call } = &value {
            call.validate_arguments()
                .map_err(serde::de::Error::custom)?;
        }
        Ok(value)
    }
}

mod wire {
    use serde::ser::SerializeMap;
    use serde::{Serialize, Serializer};

    use super::super::filter_enum::Row10NavSteps;
    use super::{validate_literal_document, validate_row10_navigation_step};
    use super::{Cond, FilterExpr, FilterExprOp, FilterValue};

    struct FieldMap<'a, T: ?Sized>(&'a T);

    impl<T: Serialize + ?Sized> Serialize for FieldMap<'_, T> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&0u64, self.0)?;
            map.end()
        }
    }

    struct CondFields<'a>(&'a Cond);

    impl Serialize for CondFields<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(3))?;
            map.serialize_entry(&0u64, &self.0.condition)?;
            map.serialize_entry(&1u64, &self.0.then)?;
            map.serialize_entry(&2u64, &self.0.or_else)?;
            map.end()
        }
    }

    struct ExprOpWire<'a>(&'a FilterExprOp);

    impl Serialize for ExprOpWire<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let index: u32 = match self.0 {
                FilterExprOp::Add => 0,
                FilterExprOp::Sub => 1,
                FilterExprOp::Mul => 2,
                FilterExprOp::Div => 3,
                FilterExprOp::Mod => 4,
                FilterExprOp::Neg => 5,
                FilterExprOp::Concat => 6,
                FilterExprOp::Lower => 7,
                FilterExprOp::Upper => 8,
                FilterExprOp::Trim => 9,
                FilterExprOp::Length => 10,
                FilterExprOp::And => 11,
                FilterExprOp::Or => 12,
                FilterExprOp::Not => 13,
                FilterExprOp::Eq => 14,
                FilterExprOp::Ne => 15,
                FilterExprOp::Gt => 16,
                FilterExprOp::Gte => 17,
                FilterExprOp::Lt => 18,
                FilterExprOp::Lte => 19,
            };
            serializer.serialize_u32(index)
        }
    }

    struct ExprFields<'a>(&'a FilterExpr);

    impl Serialize for ExprFields<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry(&0u64, &ExprOpWire(&self.0.op))?;
            map.serialize_entry(&1u64, &self.0.args)?;
            map.end()
        }
    }

    fn serialize_payload<S: Serializer, T: Serialize + ?Sized>(
        serializer: S,
        id: u64,
        payload: &T,
    ) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&id, payload)?;
        map.end()
    }

    pub(super) fn serialize_numeric_filter_value<S: Serializer>(
        value: &FilterValue,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            FilterValue::Null => serializer.serialize_u64(0),
            FilterValue::Bool(value) => serialize_payload(serializer, 1, value),
            FilterValue::Int(value) => serialize_payload(serializer, 2, value),
            FilterValue::Float(value) => serialize_payload(serializer, 3, value),
            FilterValue::Binary(value) => {
                serialize_payload(serializer, 4, &serde_bytes::Bytes::new(value))
            }
            FilterValue::String(value) => serialize_payload(serializer, 5, value),
            FilterValue::Array(value) => serialize_payload(serializer, 6, value),
            FilterValue::FieldRef { path } => serialize_payload(serializer, 7, &FieldMap(path)),
            FilterValue::QueryRef { reference } => serialize_payload(serializer, 8, reference),
            FilterValue::FnCall { call } => serialize_payload(serializer, 9, &FieldMap(call)),
            FilterValue::Expr { expr } => {
                serialize_payload(serializer, 10, &FieldMap(&ExprFields(expr)))
            }
            FilterValue::Cond { cond } => {
                serialize_payload(serializer, 11, &FieldMap(&CondFields(cond)))
            }
            FilterValue::Param { slot } => serialize_payload(serializer, 12, &FieldMap(slot)),
            FilterValue::LiteralKey { key } => serialize_payload(serializer, 13, &FieldMap(key)),
            FilterValue::Navigation { steps } => {
                for step in steps {
                    validate_row10_navigation_step(step).map_err(serde::ser::Error::custom)?;
                }
                serialize_payload(serializer, 14, &FieldMap(&Row10NavSteps(steps)))
            }
            FilterValue::LiteralDocument { value } => {
                validate_literal_document(value).map_err(serde::ser::Error::custom)?;
                serialize_payload(serializer, 15, &FieldMap(value.as_ref()))
            }
            FilterValue::Reactive { field } => {
                let index = field.index();
                serialize_payload(serializer, 16, &FieldMap(&index))
            }
        }
    }
}

/// A literal document never contains executable or reflective values.
pub(super) fn validate_literal_document(value: &DVal) -> Result<(), &'static str> {
    match value {
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => {
            Err("literal document cannot contain executable or reflective values")
        }
        DVal::Array(values) => {
            for value in values {
                validate_literal_document(value)?;
            }
            Ok(())
        }
        DVal::Map(values) => {
            for value in values.values() {
                validate_literal_document(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl FilterValue {
    /// Convert a query value, rejecting values that cannot be decoded as a filter.
    pub fn try_from_query_value(value: QueryValue) -> Result<Self, FilterValueConversionError> {
        Self::try_from_query_value_ref(&value)
    }

    /// Decode a borrowed query value using explicit typed lowering of
    /// literals, decimal/big-integer strings, sets, and `$fn`/`$expr` maps.
    pub fn try_from_query_value_ref(
        value: &QueryValue,
    ) -> Result<Self, FilterValueConversionError> {
        lower_query_value(value).map_err(FilterValueConversionError::Decode)
    }

    pub fn is_null(&self) -> bool {
        matches!(self, FilterValue::Null)
    }

    pub fn field_ref(path: FieldTarget) -> Self {
        FilterValue::FieldRef { path }
    }

    /// Create a query reference (references another query's result in a batch)
    pub fn query_ref(op: OpSlot) -> Self {
        FilterValue::QueryRef {
            reference: RefStep {
                op,
                steps: Vec::new(),
            },
        }
    }

    pub fn query_ref_with_path(op: OpSlot, steps: Vec<NavStep>) -> Self {
        FilterValue::QueryRef {
            reference: RefStep { op, steps },
        }
    }
}

impl From<i8> for FilterValue {
    fn from(v: i8) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<i16> for FilterValue {
    fn from(v: i16) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<i32> for FilterValue {
    fn from(v: i32) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<i64> for FilterValue {
    fn from(v: i64) -> Self {
        FilterValue::Int(v)
    }
}

impl From<u8> for FilterValue {
    fn from(v: u8) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<u16> for FilterValue {
    fn from(v: u16) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<u32> for FilterValue {
    fn from(v: u32) -> Self {
        FilterValue::Int(i64::from(v))
    }
}

impl From<f32> for FilterValue {
    fn from(v: f32) -> Self {
        FilterValue::Float(f64::from(v))
    }
}

impl From<f64> for FilterValue {
    fn from(v: f64) -> Self {
        FilterValue::Float(v)
    }
}

impl From<bool> for FilterValue {
    fn from(v: bool) -> Self {
        FilterValue::Bool(v)
    }
}

impl From<String> for FilterValue {
    fn from(v: String) -> Self {
        FilterValue::String(v)
    }
}

impl From<&str> for FilterValue {
    fn from(v: &str) -> Self {
        FilterValue::String(v.to_string())
    }
}

impl<T: Into<FilterValue>> From<Vec<T>> for FilterValue {
    fn from(v: Vec<T>) -> Self {
        FilterValue::Array(v.into_iter().map(|x| x.into()).collect())
    }
}

/// Failure to decode a query value as a filter value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterValueConversionError {
    /// The encoded query value is not a supported filter value.
    Decode(String),
}

impl std::fmt::Display for FilterValueConversionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(message) => write!(f, "filter value decoding failed: {message}"),
        }
    }
}

impl std::error::Error for FilterValueConversionError {}

impl From<QueryValue> for FilterValue {
    /// Legacy lossy compatibility adapter: invalid values panic in debug builds
    /// and become `Null` in release builds. Prefer `try_from_query_value`.
    fn from(qv: QueryValue) -> Self {
        // Tier 1: direct literal conversion (no allocation for common case).
        if let Some(fv) = query_value_to_filter_value(&qv) {
            return fv;
        }
        // Tier 2: typed lowering for Map (expression defaults) and exotic
        // types (Dec/Big/Set) via `try_from_query_value_ref`.
        if let Ok(fv) = Self::try_from_query_value_ref(&qv) {
            return fv;
        }
        // Tier 3: genuine decode failure — developer error at build time.
        // debug_assert! makes this visible in test runs without panicking in prod.
        debug_assert!(
            false,
            "FilterValue::from(QueryValue): both direct and typed conversion failed \
             for {:?} — defaulting to Null",
            qv
        );
        FilterValue::Null
    }
}

/// Lower a [`QueryValue`] into a [`FilterValue`]: literals directly, marker
/// maps (`$fn`/`$expr`) via explicit typed construction. Named field, query,
/// and parameter references are refused; ordinary maps are refused.
fn lower_query_value(value: &QueryValue) -> Result<FilterValue, String> {
    if let Some(literal) = query_value_to_filter_value(value) {
        return Ok(literal);
    }
    match value {
        QueryValue::Dec(decimal) => Ok(FilterValue::String(decimal.to_string())),
        QueryValue::Big(bigint) => Ok(FilterValue::String(bigint.to_string())),
        QueryValue::Set(set) => set
            .iter()
            .map(lower_query_value)
            .collect::<Result<Vec<_>, _>>()
            .map(FilterValue::Array),
        QueryValue::List(items) => items
            .iter()
            .map(lower_query_value)
            .collect::<Result<Vec<_>, _>>()
            .map(FilterValue::Array),
        QueryValue::Map(map) => lower_marker_map(map),
        // Literals were already handled above; nothing else is admitted.
        QueryValue::Null
        | QueryValue::Bool(_)
        | QueryValue::Int(_)
        | QueryValue::F64(_)
        | QueryValue::Str(_)
        | QueryValue::Bin(_) => {
            unreachable!("literal query values are handled by query_value_to_filter_value")
        }
    }
}

/// Lower a stored-order marker map: at most one recognized marker, with
/// first-key refusal semantics for `$ref`/`$query`/`$param` and unknown keys.
fn lower_marker_map(map: &TMap<String, QueryValue>) -> Result<FilterValue, String> {
    let mut marker: Option<FilterValue> = None;
    for (key, value) in map.iter() {
        match key.as_str() {
            "$ref" => return Err("named field references are not supported".to_owned()),
            "$query" => return Err("named query references are local-only".to_owned()),
            "$param" => return Err("named parameter references are local-only".to_owned()),
            "$fn" => {
                if marker.is_some() {
                    return Err(conflict(marker_key(marker)?, "$fn"));
                }
                marker = Some(lower_fn_call(value)?);
            }
            "$expr" => {
                if marker.is_some() {
                    return Err(conflict(marker_key(marker)?, "$expr"));
                }
                marker = Some(lower_expr(value)?);
            }
            "$cond" => {
                if marker.is_some() {
                    return Err(conflict(marker_key(marker)?, "$cond"));
                }
                return Err("invalid $cond: conditional markers require typed \
                     FilterValue::Cond construction"
                    .to_owned());
            }
            other => return Err(format!("unexpected key {other}")),
        }
    }
    marker.ok_or_else(|| "missing filter value discriminator".to_owned())
}

fn marker_key(marker: Option<FilterValue>) -> Result<&'static str, String> {
    match marker {
        Some(FilterValue::FnCall { .. }) => Ok("$fn"),
        Some(FilterValue::Expr { .. }) => Ok("$expr"),
        _ => Err("invalid discriminator".to_owned()),
    }
}

fn conflict(previous: &str, name: &str) -> String {
    format!("conflicting keys {previous} and {name}")
}

fn string_field<'a>(map: &'a TMap<String, QueryValue>, key: &str) -> Option<&'a str> {
    match map.get(key) {
        Some(QueryValue::Str(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn list_field<'a>(map: &'a TMap<String, QueryValue>, key: &str) -> Option<&'a [QueryValue]> {
    match map.get(key) {
        Some(QueryValue::List(items)) => Some(items),
        Some(_) | None => None,
    }
}

fn lower_fn_call(value: &QueryValue) -> Result<FilterValue, String> {
    let call = match value {
        QueryValue::Str(name) => FnCall::Simple(name.clone()),
        QueryValue::Map(map) => {
            let Some(name) = string_field(map, "name") else {
                return Err("invalid $fn: missing string name".to_owned());
            };
            let args = match map.get("args") {
                None => Vec::new(),
                Some(QueryValue::List(items)) => items
                    .iter()
                    .map(lower_query_value)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| format!("invalid $fn: {error}"))?,
                Some(_) => return Err("invalid $fn: args must be a list".to_owned()),
            };
            for key in map.keys() {
                if key != "name" && key != "args" {
                    return Err(format!("invalid $fn: unexpected key {key}"));
                }
            }
            FnCall::Complex {
                name: name.to_owned(),
                args,
            }
        }
        _ => return Err("invalid $fn: expected name or name/args map".to_owned()),
    };
    call.validate_arguments()
        .map_err(|error| format!("invalid $fn: {error}"))?;
    Ok(FilterValue::FnCall { call })
}

fn parse_expr_op(name: &str) -> Option<FilterExprOp> {
    match name {
        "add" => Some(FilterExprOp::Add),
        "sub" => Some(FilterExprOp::Sub),
        "mul" => Some(FilterExprOp::Mul),
        "div" => Some(FilterExprOp::Div),
        "mod" => Some(FilterExprOp::Mod),
        "neg" => Some(FilterExprOp::Neg),
        "concat" => Some(FilterExprOp::Concat),
        "lower" => Some(FilterExprOp::Lower),
        "upper" => Some(FilterExprOp::Upper),
        "trim" => Some(FilterExprOp::Trim),
        "length" => Some(FilterExprOp::Length),
        "and" => Some(FilterExprOp::And),
        "or" => Some(FilterExprOp::Or),
        "not" => Some(FilterExprOp::Not),
        "eq" => Some(FilterExprOp::Eq),
        "ne" => Some(FilterExprOp::Ne),
        "gt" => Some(FilterExprOp::Gt),
        "gte" => Some(FilterExprOp::Gte),
        "lt" => Some(FilterExprOp::Lt),
        "lte" => Some(FilterExprOp::Lte),
        _ => None,
    }
}

fn lower_expr(value: &QueryValue) -> Result<FilterValue, String> {
    let QueryValue::Map(map) = value else {
        return Err("invalid $expr: expected op/args map".to_owned());
    };
    for key in map.keys() {
        if key != "op" && key != "args" {
            return Err(format!("invalid $expr: unexpected key {key}"));
        }
    }
    let Some(op_name) = string_field(map, "op") else {
        return Err("invalid $expr: missing string op".to_owned());
    };
    let Some(op) = parse_expr_op(op_name) else {
        return Err(format!("invalid $expr: unknown op {op_name}"));
    };
    let Some(args) = list_field(map, "args") else {
        return Err("invalid $expr: missing args list".to_owned());
    };
    let args = args
        .iter()
        .map(lower_query_value)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("invalid $expr: {error}"))?;
    Ok(FilterValue::Expr {
        expr: FilterExpr::new(op, args),
    })
}

/// Convert a literal [`QueryValue`] to its [`FilterValue`] equivalent.
///
/// Handles the scalar literals and `List` (recursively). Variants with no
/// `FilterValue` counterpart (`Map`, `Set`, `Dec`, `Big`) return `None`
/// — callers that need expression-default support should use
/// `try_from_query_value`'s typed lowering for those cases.
///
/// This is the mirror of [`filter_value_to_query_value`]: for every literal
/// variant the round-trip is lossless.
///
/// Note: `QueryValue::F64` maps to `FilterValue::Float` (the f64 wrapper).
pub fn query_value_to_filter_value(qv: &QueryValue) -> Option<FilterValue> {
    match qv {
        QueryValue::Null => Some(FilterValue::Null),
        QueryValue::Bool(b) => Some(FilterValue::Bool(*b)),
        QueryValue::Int(i) => Some(FilterValue::Int(*i)),
        QueryValue::F64(f) => Some(FilterValue::Float(*f)),
        QueryValue::Str(s) => Some(FilterValue::String(s.clone())),
        QueryValue::Bin(b) => Some(FilterValue::Binary(b.clone())),
        QueryValue::List(items) => {
            let fv_items: Option<Vec<FilterValue>> =
                items.iter().map(query_value_to_filter_value).collect();
            fv_items.map(FilterValue::Array)
        }
        // Map, Set, Dec, Big — no direct FilterValue equivalent.
        // Callers should use the typed lowering in `try_from_query_value`.
        _ => None,
    }
}

/// Convert a literal [`FilterValue`] to its [`QueryValue`] equivalent.
///
/// Handles the scalar literals and `Array` (recursively). Expression
/// variants (`FieldRef`, `QueryRef`, `FnCall`, `Expr`, `Cond`, `Param`)
/// return `None` — there is no direct `QueryValue` counterpart.
///
/// This is a copy of the `pub(crate)` function in `shamir-engine`'s
/// `schema_validator` module, lifted here so that `shamir-db` (which
/// depends on `shamir-query-types` but not on engine internals) can use it
/// directly on the write path without a cross-crate private-visibility reach.
pub fn filter_value_to_query_value(fv: &FilterValue) -> Option<QueryValue> {
    match fv {
        FilterValue::Null => Some(QueryValue::Null),
        FilterValue::Bool(b) => Some(QueryValue::Bool(*b)),
        FilterValue::Int(i) => Some(QueryValue::Int(*i)),
        FilterValue::Float(f) => Some(QueryValue::F64(*f)),
        FilterValue::String(s) => Some(QueryValue::Str(s.clone())),
        FilterValue::Binary(b) => Some(QueryValue::Bin(b.clone())),
        FilterValue::Array(items) => {
            let qv_items: Option<Vec<QueryValue>> =
                items.iter().map(filter_value_to_query_value).collect();
            qv_items.map(QueryValue::List)
        }
        // Expression variants — not literals.
        _ => None,
    }
}
