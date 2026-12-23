//! Ergonomic constructors for [`SelectItem`].
//!
//! FK1: every non-star select item carries a numeric output slot in its
//! `alias` member (slot = item ordinal, assigned by the query builder when
//! items are collected); textual display labels are presentation-only and
//! stay client-side (default label = last path segment, `count`, `sum_<path>`,
//! function name, `expr`, …). Field paths are textual and resolved to
//! `IdPath`/`FieldTarget` through a [`FieldResolver`] scope.

use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{
    AggFunc, AggregateField, FieldTarget, IdPath, OutputSlot, SelectExpr, SelectItem,
};

use crate::dict::{self, DictError, FieldResolver};
use crate::query::{IntoSelectItem, PendingSelectItem};
use crate::val::IntoFieldPath;

// ── wildcard ────────────────────────────────────────────────────────

/// Select all fields (`SELECT *`). Never carries a slot.
pub fn all() -> SelectItem {
    SelectItem::All
}

// ── output labels ───────────────────────────────────────────────────

/// `item AS label`. The label stays on the client: the wire carries output
/// slots, and the SDK names projected rows with it.
///
/// All items of one `select([..])` share a type, so mix named and unnamed
/// ones with [`unnamed`].
pub fn named(label: impl Into<String>, item: impl IntoSelectItem) -> PendingSelectItem {
    PendingSelectItem::Named {
        item: Box::new(item.into_select_item()),
        label: label.into(),
    }
}

/// An item with its default label, for a list that also holds [`named`] ones.
pub fn unnamed(item: impl IntoSelectItem) -> PendingSelectItem {
    item.into_select_item()
}

// ── field ───────────────────────────────────────────────────────────

/// Select a single field (slot placeholder; re-assigned to the item
/// ordinal by the query builder).
pub fn field(scope: &dyn FieldResolver, path: impl IntoFieldPath) -> Result<SelectItem, DictError> {
    Ok(SelectItem::Field {
        path: dict::field_target(scope, path)?,
        alias: OutputSlot(0),
    })
}

/// Select a single field with an explicit output column slot. The slot is
/// normally the declaration ordinal; the query builder re-checks and
/// re-assigns it when items are collected.
pub fn field_as(
    scope: &dyn FieldResolver,
    path: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    Ok(SelectItem::Field {
        path: dict::field_target(scope, path)?,
        alias: OutputSlot(slot),
    })
}

/// Build a field select item from an already-resolved [`FieldTarget`].
pub fn field_target_item(path: FieldTarget, slot: u64) -> SelectItem {
    SelectItem::Field {
        path,
        alias: OutputSlot(slot),
    }
}

// ── scalar function in projection ───────────────────────────────────

/// Scalar function call in the projection (`SelectItem::Function`).
///
/// `name` is the folder-qualified scalar function name (e.g.
/// `"strings/upper"`). `args` reuse [`FilterValue`] — field refs,
/// literals, and nested `$fn` calls.
pub fn func(
    name: impl Into<String>,
    args: impl IntoIterator<Item = FilterValue>,
    slot: u64,
) -> SelectItem {
    SelectItem::Function {
        name: name.into(),
        args: args.into_iter().collect(),
        alias: OutputSlot(slot),
    }
}

// ── computed expression (SelectItem::Expression) ────────────────────

/// Computed SELECT expression (`SelectItem::Expression`) with an explicit
/// output slot.
///
/// `expr` is a [`SelectExpr`] tree (`Add`/`Sub`/`Mul`/`Div` over field refs
/// and literals — see `shamir_query_types::read::select_expr`); build one
/// directly via `SelectExpr`'s variants.
pub fn expr_as(expr: SelectExpr, slot: u64) -> SelectItem {
    SelectItem::Expression {
        expr,
        alias: OutputSlot(slot),
    }
}

/// Computed SELECT expression (`SelectItem::Expression`) — slot placeholder,
/// re-assigned to the item ordinal by the query builder.
pub fn expr(expr: SelectExpr) -> SelectItem {
    SelectItem::Expression {
        expr,
        alias: OutputSlot(0),
    }
}

// ── count_all ───────────────────────────────────────────────────────

/// `COUNT(*)` — counts all records.
pub fn count_all(slot: u64) -> SelectItem {
    SelectItem::CountAll {
        alias: OutputSlot(slot),
    }
}

// ── built-in aggregates (fast-path: Count/Sum/Avg/Min/Max) ─────────

fn agg_item(func: AggFunc, field: AggregateField, slot: u64, distinct: bool) -> SelectItem {
    SelectItem::Aggregate {
        func,
        field,
        input: None,
        alias: OutputSlot(slot),
        distinct,
    }
}

/// Generic built-in aggregate (non-distinct).
pub fn agg(
    scope: &dyn FieldResolver,
    func: AggFunc,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    Ok(agg_item(
        func,
        AggregateField::Field(dict::id_path(scope, field)?),
        slot,
        false,
    ))
}

/// Generic built-in aggregate with `DISTINCT`.
pub fn agg_distinct(
    scope: &dyn FieldResolver,
    func: AggFunc,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    Ok(agg_item(
        func,
        AggregateField::Field(dict::id_path(scope, field)?),
        slot,
        true,
    ))
}

/// Generic built-in aggregate over a per-row expression.
/// `field: All` is a placeholder; `input` takes precedence at execution time.
pub fn agg_of(func: AggFunc, input: FilterValue, slot: u64) -> SelectItem {
    SelectItem::Aggregate {
        func,
        field: AggregateField::All,
        input: Some(input),
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// Generic built-in aggregate over expression results with a DISTINCT flag.
/// SUM/AVG/COUNT DISTINCT are rejected by fast-path validation; MIN/MAX
/// DISTINCT are accepted because deduplication cannot change extrema.
pub fn agg_distinct_of(func: AggFunc, input: FilterValue, slot: u64) -> SelectItem {
    let mut item = agg_of(func, input, slot);
    if let SelectItem::Aggregate { distinct, .. } = &mut item {
        *distinct = true;
    }
    item
}

/// `SUM(input)` over a per-row expression.
pub fn sum_of(input: FilterValue, slot: u64) -> SelectItem {
    agg_of(AggFunc::Sum, input, slot)
}

/// `AVG(input)` over a per-row expression.
pub fn avg_of(input: FilterValue, slot: u64) -> SelectItem {
    agg_of(AggFunc::Avg, input, slot)
}

/// `MIN(input)` over a per-row expression.
pub fn min_of(input: FilterValue, slot: u64) -> SelectItem {
    agg_of(AggFunc::Min, input, slot)
}

/// `MAX(input)` over a per-row expression.
pub fn max_of(input: FilterValue, slot: u64) -> SelectItem {
    agg_of(AggFunc::Max, input, slot)
}

/// `COUNT(input)` over a per-row expression (not `COUNT(*)`).
pub fn count_of(input: FilterValue, slot: u64) -> SelectItem {
    agg_of(AggFunc::Count, input, slot)
}

// ── convenience wrappers ────────────────────────────────────────────

/// `SUM(field)` aggregate.
pub fn sum(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    agg(scope, AggFunc::Sum, field, slot)
}

/// `AVG(field)` aggregate.
pub fn avg(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    agg(scope, AggFunc::Avg, field, slot)
}

/// `MIN(field)` aggregate.
pub fn min(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    agg(scope, AggFunc::Min, field, slot)
}

/// `MAX(field)` aggregate.
pub fn max(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    agg(scope, AggFunc::Max, field, slot)
}

/// `COUNT(field)` aggregate (per-field, NOT `COUNT(*)`).
///
/// For `COUNT(*)` use [`count_all`].
pub fn count(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    agg(scope, AggFunc::Count, field, slot)
}

/// Funclib aggregate over a per-row expression, without factory arguments.
pub fn agg_fn_of(name: impl Into<String>, input: FilterValue, slot: u64) -> SelectItem {
    agg_fn_with_args_of(name, input, slot, [])
}

/// Funclib aggregate over distinct expression results.
pub fn agg_fn_distinct_of(name: impl Into<String>, input: FilterValue, slot: u64) -> SelectItem {
    let mut item = agg_fn_of(name, input, slot);
    if let SelectItem::AggregateFn { distinct, .. } = &mut item {
        *distinct = true;
    }
    item
}

/// Funclib aggregate with separate per-row input and factory configuration.
pub fn agg_fn_with_args_of(
    name: impl Into<String>,
    input: FilterValue,
    slot: u64,
    args: impl IntoIterator<Item = FilterValue>,
) -> SelectItem {
    SelectItem::AggregateFn {
        name: name.into(),
        field: AggregateField::All,
        input: Some(input),
        args: args.into_iter().collect(),
        alias: OutputSlot(slot),
        distinct: false,
    }
}

// ── funclib aggregates (AggregateFn) ────────────────────────────────

fn agg_fn_item(
    name: String,
    field: AggregateField,
    args: Vec<FilterValue>,
    slot: u64,
    distinct: bool,
) -> SelectItem {
    SelectItem::AggregateFn {
        name,
        field,
        input: None,
        args,
        alias: OutputSlot(slot),
        distinct,
    }
}

/// Funclib aggregate dispatched by name (e.g. `"median"`, `"stddev"`).
///
/// Non-distinct variant with no static parameters.
pub fn agg_fn(
    scope: &dyn FieldResolver,
    name: impl Into<String>,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    Ok(agg_fn_item(
        name.into(),
        AggregateField::Field(dict::id_path(scope, field)?),
        Vec::new(),
        slot,
        false,
    ))
}

/// Funclib aggregate dispatched by name, with `DISTINCT`.
pub fn agg_fn_distinct(
    scope: &dyn FieldResolver,
    name: impl Into<String>,
    field: impl IntoFieldPath,
    slot: u64,
) -> Result<SelectItem, DictError> {
    Ok(agg_fn_item(
        name.into(),
        AggregateField::Field(dict::id_path(scope, field)?),
        Vec::new(),
        slot,
        true,
    ))
}

/// Funclib aggregate dispatched by name, with static parameters.
///
/// `args` carries literal parameters for parameterised aggregates
/// (e.g. `0.9` for `percentile`, `";"` for `string_agg`). Dynamic
/// refs/functions/etc. are rejected at execution time.
pub fn agg_fn_with_args(
    scope: &dyn FieldResolver,
    name: impl Into<String>,
    field: impl IntoFieldPath,
    slot: u64,
    args: impl IntoIterator<Item = FilterValue>,
) -> Result<SelectItem, DictError> {
    Ok(agg_fn_item(
        name.into(),
        AggregateField::Field(dict::id_path(scope, field)?),
        args.into_iter().collect(),
        slot,
        false,
    ))
}

/// Aggregate over an already-resolved [`IdPath`] (no textual resolution).
pub fn agg_id(func: AggFunc, field: IdPath, slot: u64) -> SelectItem {
    agg_item(func, AggregateField::Field(field), slot, false)
}
