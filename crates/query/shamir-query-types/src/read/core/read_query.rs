//! ReadQuery — complete read query definition.
//!
//! This is the main entry point for SDBQL SELECT queries.

use serde::{Deserialize, Serialize};

use crate::admin::types::db_ops::is_false;
use crate::filter::{Cond, Filter, FilterExpr, FilterValue, FnCall};
use crate::read::filter::filter_enum::numeric_serde::NumericKeys;
use crate::read::{
    FieldTarget, GroupBy, OrderBy, OutputSlot, Pagination, Select, SelectExpr, SelectItem, Temporal,
};
use crate::wire::codec::serialize_indexed;
use crate::TableRef;

/// Complete read query definition
#[derive(Debug, Clone, PartialEq)]
pub struct ReadQuery {
    /// Table to query (optionally qualified with repo)
    pub from: TableRef,
    /// What to select (fields, aggregations)
    pub select: Select,
    /// WHERE filter
    pub r#where: Option<Filter>,
    /// GROUP BY clause
    pub group_by: Option<GroupBy>,
    /// ORDER BY clause
    pub order_by: Option<OrderBy>,
    /// Pagination (LIMIT/OFFSET or page-based)
    pub pagination: Pagination,
    /// Whether to compute and return total count (expensive)
    pub count_total: bool,
    /// Temporal selector — defaults to `Latest` (today's read).
    pub temporal: Temporal,
    /// Opt-in: include each record's version in the result (for as_of
    /// cursors / optimistic CAS). The result-side wiring is a later
    /// slice; this is just the request flag.
    pub with_version: bool,
    /// EXPLAIN / dry-run: run only the planner (index selection, plan
    /// type) and return a plan preview WITHOUT materialising any rows.
    pub explain: bool,
}

fn default_select() -> Select {
    Select::all()
}

/// `skip_serializing_if` helper for referenced `Option` fields (serde passes
/// `&&Option<T>`).
fn opt_is_none<T>(value: &&Option<T>) -> bool {
    value.is_none()
}

/// `skip_serializing_if` helper for referenced `Pagination` fields.
fn pagination_is_none(value: &&Pagination) -> bool {
    value.is_none()
}

/// `skip_serializing_if` helper for referenced `Temporal` fields.
fn temporal_is_latest(value: &&Temporal) -> bool {
    value.is_latest()
}

impl<'de> Deserialize<'de> for ReadQuery {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Repr {
            from: TableRef,
            #[serde(default = "default_select")]
            select: Select,
            #[serde(default)]
            r#where: Option<Filter>,
            #[serde(default)]
            group_by: Option<GroupBy>,
            #[serde(default)]
            order_by: Option<OrderBy>,
            #[serde(default)]
            pagination: Pagination,
            #[serde(default)]
            count_total: bool,
            #[serde(default)]
            temporal: Temporal,
            #[serde(default)]
            with_version: bool,
            #[serde(default)]
            explain: bool,
        }
        let repr = Repr::deserialize(NumericKeys::new(deserializer))?;
        let query = ReadQuery {
            from: repr.from,
            select: repr.select,
            r#where: repr.r#where,
            group_by: repr.group_by,
            order_by: repr.order_by,
            pagination: repr.pagination,
            count_total: repr.count_total,
            temporal: repr.temporal,
            with_version: repr.with_version,
            explain: repr.explain,
        };
        validate_output_slots(&query).map_err(serde::de::Error::custom)?;
        Ok(query)
    }
}

/// Borrowing mirror of [`ReadQuery`] used by its hand-written `Serialize`
/// impl so the same output-slot validation runs on the serialize path.
#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct SerializeRepr<'a> {
    from: &'a TableRef,
    #[serde(default = "default_select")]
    select: &'a Select,
    #[serde(default, skip_serializing_if = "opt_is_none")]
    r#where: &'a Option<Filter>,
    #[serde(default, skip_serializing_if = "opt_is_none")]
    group_by: &'a Option<GroupBy>,
    #[serde(default, skip_serializing_if = "opt_is_none")]
    order_by: &'a Option<OrderBy>,
    #[serde(default, skip_serializing_if = "pagination_is_none")]
    pagination: &'a Pagination,
    #[serde(default, skip_serializing_if = "is_false")]
    count_total: bool,
    #[serde(default, skip_serializing_if = "temporal_is_latest")]
    temporal: &'a Temporal,
    #[serde(default, skip_serializing_if = "is_false")]
    with_version: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    explain: bool,
}

impl Serialize for ReadQuery {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_output_slots(self).map_err(serde::ser::Error::custom)?;
        let repr = SerializeRepr {
            from: &self.from,
            select: &self.select,
            r#where: &self.r#where,
            group_by: &self.group_by,
            order_by: &self.order_by,
            pagination: &self.pagination,
            count_total: self.count_total,
            temporal: &self.temporal,
            with_version: self.with_version,
            explain: self.explain,
        };
        serialize_indexed(&repr, serializer)
    }
}

fn visible_output_slots(
    select: &Select,
    group_by: Option<&GroupBy>,
) -> Result<Vec<OutputSlot>, &'static str> {
    let mut visible: Vec<OutputSlot> = Vec::new();
    for item in &select.items {
        let alias = match item {
            SelectItem::All => continue,
            SelectItem::Field { alias, .. }
            | SelectItem::Aggregate { alias, .. }
            | SelectItem::CountAll { alias }
            | SelectItem::AggregateFn { alias, .. }
            | SelectItem::Function { alias, .. }
            | SelectItem::Expression { alias, .. } => *alias,
        };
        if !visible.contains(&alias) {
            visible.push(alias);
        }
        // SELECT input expressions are evaluated before projection and must
        // not see output slots (spec §A.6: projected output slots are only
        // permitted in HAVING / ORDER BY).
        match item {
            SelectItem::All | SelectItem::CountAll { .. } => {}
            SelectItem::Field { path, .. } => check_target(path, None)?,
            SelectItem::Aggregate { input, .. } => {
                if let Some(input) = input {
                    check_value(input, None)?;
                }
            }
            SelectItem::AggregateFn { input, args, .. } => {
                if let Some(input) = input {
                    check_value(input, None)?;
                }
                for value in args {
                    check_value(value, None)?;
                }
            }
            SelectItem::Function { args, .. } => {
                for value in args {
                    check_value(value, None)?;
                }
            }
            SelectItem::Expression { expr, .. } => check_select_expr(expr, None)?,
        }
    }
    if let Some(group) = group_by {
        // Validate received group output slots in field order. For each
        // grouped field, a matching selected `Field` item with an equal
        // `FieldTarget::Source(path)` may either reuse that item's alias or
        // take a fresh slot allocated after the select items (the wire DTO
        // cannot know whether the public alias was explicit); a field with
        // no matching source must take the next fresh slot. The fresh
        // counter advances only when a slot is actually freshly allocated.
        // Group slots are visible to HAVING/ORDER BY.
        if group.output_slots.len() != group.fields.len() {
            return Err("GroupBy output_slots length does not match grouped fields");
        }
        let mut next = select.items.len() as u64;
        for (field, &slot) in group.fields.iter().zip(group.output_slots.iter()) {
            let reuse_alias = select.items.iter().find_map(|item| match item {
                SelectItem::Field {
                    path: FieldTarget::Source(p),
                    alias,
                } if p == field => Some(*alias),
                _ => None,
            });
            let accepted = match reuse_alias {
                Some(alias) => slot == alias || slot == OutputSlot(next),
                None => slot == OutputSlot(next),
            };
            if !accepted {
                return Err("GroupBy output_slots do not match the expected slot assignment");
            }
            if reuse_alias != Some(slot) {
                next += 1;
            }
            if !visible.contains(&slot) {
                visible.push(slot);
            }
        }
    }
    Ok(visible)
}

/// Recursively validate a `SelectExpr` tree: field operands' targets are
/// checked against the clause's visible output slots (`None` forbids output
/// slot references); literals are always fine.
fn check_select_expr(
    expr: &SelectExpr,
    allowed: Option<&[OutputSlot]>,
) -> Result<(), &'static str> {
    match expr {
        SelectExpr::Add { left, right }
        | SelectExpr::Sub { left, right }
        | SelectExpr::Mul { left, right }
        | SelectExpr::Div { left, right } => {
            check_select_expr(left, allowed)?;
            check_select_expr(right, allowed)
        }
        SelectExpr::Field { path } => check_target(path, allowed),
        SelectExpr::Literal { .. } => Ok(()),
    }
}

fn check_target(target: &FieldTarget, allowed: Option<&[OutputSlot]>) -> Result<(), &'static str> {
    if let FieldTarget::Output(slot) = target {
        match allowed {
            None => return Err("WHERE cannot reference output slots"),
            Some(visible) if !visible.contains(slot) => {
                return Err("output slot is not visible in this clause")
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn check_value(value: &FilterValue, allowed: Option<&[OutputSlot]>) -> Result<(), &'static str> {
    match value {
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::Param { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::LiteralDocument { .. }
        | FilterValue::Reactive { .. } => Ok(()),
        FilterValue::Array(values) => {
            for value in values {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        FilterValue::FieldRef { path } => check_target(path, allowed),
        FilterValue::QueryRef { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::FnCall {
            call: FnCall::Simple(_),
        } => Ok(()),
        FilterValue::FnCall {
            call: FnCall::Complex { args, .. },
        } => {
            for value in args {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        FilterValue::Expr { expr } => {
            let FilterExpr { args, .. } = expr;
            for value in args {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        FilterValue::Cond { cond } => {
            let Cond {
                condition,
                then,
                or_else,
            } = cond.as_ref();
            check_filter(condition, allowed)?;
            check_value(then, allowed)?;
            check_value(or_else, allowed)
        }
    }
}

fn check_filter(filter: &Filter, allowed: Option<&[OutputSlot]>) -> Result<(), &'static str> {
    match filter {
        Filter::Eq { field, value }
        | Filter::Ne { field, value }
        | Filter::Gt { field, value }
        | Filter::Gte { field, value }
        | Filter::Lt { field, value }
        | Filter::Lte { field, value }
        | Filter::FieldEq { field, value }
        | Filter::Contains { field, value } => {
            check_target(field, allowed)?;
            check_value(value, allowed)
        }
        Filter::Like { field, .. }
        | Filter::ILike { field, .. }
        | Filter::Regex { field, .. }
        | Filter::IsNull { field }
        | Filter::IsNotNull { field }
        | Filter::Exists { field }
        | Filter::NotExists { field }
        | Filter::Fts { field, .. }
        | Filter::VectorSimilarity { field, .. } => check_target(field, allowed),
        Filter::Computed {
            field,
            expr_args,
            value,
            ..
        } => {
            check_target(field, allowed)?;
            if let Some(args) = expr_args {
                for value in args {
                    check_value(value, allowed)?;
                }
            }
            check_value(value, allowed)
        }
        Filter::In { field, values }
        | Filter::NotIn { field, values }
        | Filter::ContainsAny { field, values }
        | Filter::ContainsAll { field, values } => {
            check_target(field, allowed)?;
            for value in values {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        Filter::Between { field, from, to } => {
            check_target(field, allowed)?;
            check_value(from, allowed)?;
            check_value(to, allowed)
        }
        Filter::And { filters } | Filter::Or { filters } => {
            for filter in filters {
                check_filter(filter, allowed)?;
            }
            Ok(())
        }
        Filter::Not { filter } => check_filter(filter, allowed),
        Filter::ValueCompare { left, right, .. } => {
            check_value(left, allowed)?;
            check_value(right, allowed)
        }
    }
}

fn validate_output_slots(query: &ReadQuery) -> Result<(), &'static str> {
    if let Some(filter) = &query.r#where {
        check_filter(filter, None)?;
    }
    let visible = visible_output_slots(&query.select, query.group_by.as_ref())?;
    if let Some(having) = query
        .group_by
        .as_ref()
        .and_then(|group| group.having.as_ref())
    {
        check_filter(having, Some(&visible))?;
    }
    if let Some(order_by) = &query.order_by {
        for item in &order_by.items {
            check_target(&item.field, Some(&visible))?;
        }
    }
    Ok(())
}

impl ReadQuery {
    /// Create a new query for the given table (default repo "main")
    pub fn new(table: impl Into<String>) -> Self {
        ReadQuery {
            from: TableRef::new(table),
            select: Select::all(),
            r#where: None,
            group_by: None,
            order_by: None,
            pagination: Pagination::None,
            count_total: false,
            temporal: Temporal::Latest,
            with_version: false,
            explain: false,
        }
    }

    /// Create a new query with explicit repo
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        ReadQuery {
            from: TableRef::with_repo(repo, table),
            select: Select::all(),
            r#where: None,
            group_by: None,
            order_by: None,
            pagination: Pagination::None,
            count_total: false,
            temporal: Temporal::Latest,
            with_version: false,
            explain: false,
        }
    }

    pub fn select(mut self, select: Select) -> Self {
        self.select = select;
        self
    }

    pub fn filter(mut self, filter: Filter) -> Self {
        self.r#where = Some(filter);
        self
    }

    pub fn group_by(mut self, group: GroupBy) -> Self {
        self.group_by = Some(group);
        self
    }

    pub fn order_by(mut self, order: OrderBy) -> Self {
        self.order_by = Some(order);
        self
    }

    pub fn limit(mut self, limit: u64) -> Self {
        match &mut self.pagination {
            Pagination::LimitOffset { limit: l, .. } => *l = Some(limit),
            _ => {
                self.pagination = Pagination::LimitOffset {
                    limit: Some(limit),
                    offset: 0,
                };
            }
        }
        self
    }

    pub fn offset(mut self, offset: u64) -> Self {
        match &mut self.pagination {
            Pagination::LimitOffset { offset: o, .. } => *o = offset,
            _ => {
                self.pagination = Pagination::LimitOffset {
                    limit: None,
                    offset,
                };
            }
        }
        self
    }

    pub fn pagination(mut self, pagination: Pagination) -> Self {
        self.pagination = pagination;
        self
    }

    pub fn count_total(mut self, count: bool) -> Self {
        self.count_total = count;
        self
    }
}
