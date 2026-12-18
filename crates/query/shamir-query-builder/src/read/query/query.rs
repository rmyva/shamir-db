use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    At, FieldTarget, GroupBy, IdPath, OrderBy, OrderByItem, OrderDirection, OutputSlot, Pagination,
    ReadQuery, Select, SelectItem, Temporal,
};
use shamir_query_types::TableRef;
use shamir_types::types::record_id::RecordId;

use shamir_query_types::write::DVal;

use crate::dict::{self, DictError, FieldResolver};
use crate::filter::{self as f};
use crate::val::IntoFieldPath;

use super::conds::{where_methods, Conds};
use super::into_select_item::IntoSelectItem;
use super::QueryBuildError;

/// Fluent builder for [`ReadQuery`].
///
/// Construct via [`Query::from`] or [`Query::with_repo`], chain
/// projections / filters / grouping / ordering / pagination, then call
/// [`.build()`](Query::build). Field paths are **textual** (ergonomic) and
/// are lowered to `IdPath`/`FieldTarget` through the dictionary scope
/// supplied via [`Query::with_scope`]; an unknown spelling is a typed
/// refusal at build time — the builder never allocates or fetches an ID.
#[derive(Clone)]
pub struct Query {
    from: TableRef,
    select: Select,
    /// Local display labels, one per non-star select item (`None` = derive
    /// the default label: last path segment, `count`, `sum_<path>`, …).
    labels: Vec<Option<String>>,
    conds: Conds,
    group_by_fields: Vec<IdPath>,
    having: Option<Filter>,
    order_by_items: Vec<OrderByItem>,
    pagination: Pagination,
    count_total: bool,
    temporal: Temporal,
    with_version: bool,
    explain: bool,
}

impl core::fmt::Debug for Query {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Query")
            .field("from", &self.from)
            .field("select", &self.select)
            .field("labels", &self.labels)
            .field("conds", &self.conds)
            .field("group_by_fields", &self.group_by_fields)
            .field("having", &self.having)
            .field("order_by_items", &self.order_by_items)
            .field("pagination", &self.pagination)
            .field("count_total", &self.count_total)
            .field("temporal", &self.temporal)
            .field("with_version", &self.with_version)
            .field("explain", &self.explain)
            .finish()
    }
}

impl Query {
    /// Start a query targeting `table` in the default repo.
    ///
    /// The dictionary scope starts empty — every textual field refuses until
    /// [`Query::with_scope`] supplies one.
    pub fn from(table: impl Into<String>) -> Self {
        Self {
            from: TableRef::new(table),
            select: Select::all(),
            labels: Vec::new(),
            conds: Conds::default(),
            group_by_fields: Vec::new(),
            having: None,
            order_by_items: Vec::new(),
            pagination: Pagination::None,
            count_total: false,
            temporal: Temporal::Latest,
            with_version: false,
            explain: false,
        }
    }

    /// Start a query targeting `table` in an explicit `repo`.
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        let table = table.into();
        Self {
            from: TableRef::with_repo(repo, table.clone()),
            ..Self::from(table)
        }
    }

    /// Bind the dictionary scope used to lower textual field paths.
    ///
    /// Explicit step by design: the client SDK obtains the dictionary via a
    /// dump/touch (BatchOps 60/61) and hands the resolved view here. Pure
    /// builders perform no network I/O.
    pub fn with_scope(mut self, scope: Rc<dyn FieldResolver>) -> Self {
        self.conds = Conds::with_scope(Rc::clone(&scope));
        self
    }

    /// The dictionary scope in use.
    pub fn scope(&self) -> Rc<dyn FieldResolver> {
        Rc::clone(&self.conds.scope)
    }

    // ── projection ──────────────────────────────────────────────

    /// Set the projection (replaces any previous select).
    ///
    /// Accepts an iterator of anything implementing [`IntoSelectItem`]:
    /// `&str` / `String` map to `SelectItem::Field` (resolved in this
    /// query's scope), and pre-built `SelectItem`s pass through. Output
    /// slots are re-assigned to the declaration ordinal (FK1 row 6);
    /// duplicate derived display labels are refused.
    pub fn select(mut self, items: impl IntoIterator<Item = impl IntoSelectItem>) -> Self {
        let mut out = Vec::new();
        let mut labels = Vec::new();
        let scope = self.conds.scope.clone();
        for item in items {
            match item.into_select_item(scope.as_ref()) {
                Ok((select_item, label)) => {
                    out.push(select_item);
                    labels.push(label);
                }
                Err(e) => self.conds.record(e),
            }
        }
        self.select = Select {
            items: assign_ordinals(out),
            distinct: self.select.distinct,
        };
        self.labels = labels;
        self
    }

    /// Enable `SELECT DISTINCT`.
    pub fn distinct(mut self) -> Self {
        self.select.distinct = true;
        self
    }

    // ── WHERE (delegated to embedded Conds) ─────────────────────

    fn dict_scope(&self) -> &dyn FieldResolver {
        self.conds.scope.as_ref()
    }

    fn fresh(&self) -> Conds {
        self.conds.fresh()
    }

    fn record(&mut self, error: DictError) {
        self.conds.record(error);
    }

    fn push_dict(mut self, result: Result<Filter, DictError>) -> Self {
        match result {
            Ok(filter) => self.and_filter(filter),
            Err(e) => {
                self.record(e);
                self
            }
        }
    }

    fn push_or_dict(mut self, result: Result<Filter, DictError>) -> Self {
        match result {
            Ok(filter) => self.or_filter(filter),
            Err(e) => {
                self.record(e);
                self
            }
        }
    }

    /// Internal: AND-combine a filter.
    fn and_filter(mut self, new: Filter) -> Self {
        self.conds = self.conds.and_filter(new);
        self
    }

    /// Internal: OR-combine a filter.
    fn or_filter(mut self, new: Filter) -> Self {
        self.conds = self.conds.or_filter(new);
        self
    }

    where_methods!();

    // ── GROUP BY / HAVING ───────────────────────────────────────

    /// Append one field to the GROUP BY clause.
    pub fn group_by(mut self, field: impl IntoFieldPath) -> Self {
        match dict::id_path(self.conds.scope.as_ref(), field) {
            Ok(path) => self.group_by_fields.push(path),
            Err(e) => self.conds.record(e),
        }
        self
    }

    /// Append many fields to the GROUP BY clause.
    pub fn group_by_many(mut self, fields: impl IntoIterator<Item = impl IntoFieldPath>) -> Self {
        for f in fields {
            self = self.group_by(f);
        }
        self
    }

    /// Set the HAVING filter (requires GROUP BY for meaningful queries,
    /// but attaches even without — the engine may accept it).
    pub fn having(mut self, filter: Filter) -> Self {
        self.having = Some(filter);
        self
    }

    // ── ORDER BY ────────────────────────────────────────────────

    /// Append an ascending order-by item.
    pub fn order_by_asc(self, field: impl IntoFieldPath) -> Self {
        let target = dict::field_target(self.conds.scope.as_ref(), field);
        self.push_order(target, OrderDirection::Asc)
    }

    /// Append a descending order-by item.
    pub fn order_by_desc(self, field: impl IntoFieldPath) -> Self {
        let target = dict::field_target(self.conds.scope.as_ref(), field);
        self.push_order(target, OrderDirection::Desc)
    }

    fn push_order(
        mut self,
        field: Result<FieldTarget, DictError>,
        direction: OrderDirection,
    ) -> Self {
        match field {
            Ok(field) => self.order_by_items.push(OrderByItem {
                field,
                direction,
                nulls: None,
            }),
            Err(e) => self.conds.record(e),
        }
        self
    }

    /// Append a fully-specified order-by item (for nulls ordering etc.).
    pub fn order_by(mut self, item: OrderByItem) -> Self {
        self.order_by_items.push(item);
        self
    }

    // ── pagination ──────────────────────────────────────────────

    /// Set the maximum number of records to return (LIMIT).
    pub fn limit(mut self, n: u64) -> Self {
        match &mut self.pagination {
            Pagination::LimitOffset { limit, .. } => *limit = Some(n),
            _ => {
                self.pagination = Pagination::LimitOffset {
                    limit: Some(n),
                    offset: 0,
                };
            }
        }
        self
    }

    /// Set the number of records to skip (OFFSET).
    pub fn offset(mut self, n: u64) -> Self {
        match &mut self.pagination {
            Pagination::LimitOffset { offset, .. } => *offset = n,
            _ => {
                self.pagination = Pagination::LimitOffset {
                    limit: None,
                    offset: n,
                };
            }
        }
        self
    }

    /// Set page-based pagination.
    pub fn page(mut self, page: u64, size: u64) -> Self {
        self.pagination = Pagination::Page {
            page,
            page_size: size,
        };
        self
    }

    /// Keyset (seek) pagination: return up to `limit` rows ordered strictly
    /// after the seek tuple `key`.
    ///
    /// `key` is an ordered tuple with one literal [`DVal`] per ORDER BY column
    /// (typically the last row's values from the previous page). `limit`
    /// caps the page size (`None` = server default).
    ///
    /// The seek is **strictly greater** (ASC) or **strictly less** (DESC) than
    /// `key` — rows matching the seek tuple are excluded, so pages never
    /// overlap.
    ///
    /// Not to be confused with `Batch::after` (`crate::batch::Batch::after`)
    /// — that's inter-query DAG ordering (which batch entry runs after
    /// which); this is single-query result-set pagination. Two unrelated
    /// meanings sharing a method name on different types (`Query` vs
    /// `Batch`), kept as-is: the compiler already disambiguates by receiver
    /// type, and both docstrings cross-reference each other for humans.
    pub fn after(mut self, key: Vec<DVal>, limit: Option<u64>) -> Self {
        self.pagination = Pagination::after(key, limit);
        self
    }

    /// Keyset (seek) pagination WITH a record-id tie-breaker (task #537).
    ///
    /// Identical to [`after`](Self::after) but also carries `after_id` — the
    /// `_id` of the last row the client received on the previous page (read
    /// results surface `_id` for exactly this purpose). Passing it makes the
    /// seek resume STRICTLY after that specific row, so rows tied on the same
    /// ORDER BY value across a page boundary are no longer silently dropped.
    ///
    /// `after_id = None` is equivalent to `after(key, limit)` (the
    /// backward-compatible default — reproduces today's skip-all-ties
    /// behavior for callers that don't opt in).
    pub fn after_with_id(
        mut self,
        key: Vec<DVal>,
        limit: Option<u64>,
        after_id: Option<RecordId>,
    ) -> Self {
        self.pagination = Pagination::after_with_id(key, limit, after_id);
        self
    }

    /// Request total count computation (expensive).
    pub fn count_total(mut self, yes: bool) -> Self {
        self.count_total = yes;
        self
    }

    // ── temporal ────────────────────────────────────────────────

    /// Read the state of the table as it was at a specific version.
    ///
    /// Sets `temporal = AsOf { at: At::Version(version) }`.
    pub fn as_of_version(mut self, version: u64) -> Self {
        self.temporal = Temporal::AsOf {
            at: At::Version(version),
        };
        self
    }

    /// Read the state of the table as it was at a specific timestamp
    /// (epoch-milliseconds).
    ///
    /// Sets `temporal = AsOf { at: At::Timestamp(ts_millis) }`.
    pub fn as_of_timestamp(mut self, ts_millis: u64) -> Self {
        self.temporal = Temporal::AsOf {
            at: At::Timestamp(ts_millis),
        };
        self
    }

    /// Scan the full version history of the table (oldest → newest).
    pub fn history(mut self) -> Self {
        self.temporal = Temporal::History {
            from: None,
            to: None,
            limit: None,
            order: OrderDirection::Asc,
        };
        self
    }

    /// Scan a bounded window of the version history.
    ///
    /// All four arguments are optional at the type level; pass `None` for
    /// open bounds / no cap / default order (`Asc`).
    pub fn history_range(
        mut self,
        from: Option<At>,
        to: Option<At>,
        limit: Option<u64>,
        order: OrderDirection,
    ) -> Self {
        self.temporal = Temporal::History {
            from,
            to,
            limit,
            order,
        };
        self
    }

    /// Include the record version number in query results.
    ///
    /// Sets `with_version = true`.
    pub fn with_version(mut self) -> Self {
        self.with_version = true;
        self
    }

    /// EXPLAIN / dry-run: run only the planner and return a plan preview
    /// without materialising any rows.
    pub fn explain(mut self) -> Self {
        self.explain = true;
        self
    }

    // ── terminal ────────────────────────────────────────────────

    /// Consume the builder, run the client-side validation pass, and produce
    /// the wire-ready [`ReadQuery`].
    ///
    /// Refuses (never silently drops):
    /// - any pending dictionary refusal ([`QueryBuildError::Dictionary`]) —
    ///   an unresolved spelling must be refreshed (BatchOps 60/61) and the
    ///   lowering retried once; builders never mint an ID;
    /// - [`QueryBuildError::HavingWithoutGroupBy`];
    /// - [`QueryBuildError::InvalidPage`] / [`QueryBuildError::InvalidPageSize`].
    pub fn build(self) -> Result<ReadQuery, QueryBuildError> {
        if let Some(e) = &self.conds.error {
            return Err(QueryBuildError::Dictionary(e.clone()));
        }
        if self.having.is_some() && self.group_by_fields.is_empty() {
            return Err(QueryBuildError::HavingWithoutGroupBy);
        }
        if let Pagination::Page { page, page_size } = &self.pagination {
            if *page == 0 {
                return Err(QueryBuildError::InvalidPage { page: *page });
            }
            if *page_size == 0 {
                return Err(QueryBuildError::InvalidPageSize {
                    page_size: *page_size,
                });
            }
        }
        Ok(self.build_inner())
    }

    /// Backward-compatible alias kept for the many existing infallible call
    /// sites. Panics only on a dictionary refusal or validation failure —
    /// new code should prefer [`Query::build`].
    pub fn unwrap_build(self) -> ReadQuery {
        self.build().expect("query build")
    }

    /// Shared construction used by [`build`](Query::build).
    fn build_inner(self) -> ReadQuery {
        let group_by = if !self.group_by_fields.is_empty() || self.having.is_some() {
            Some(GroupBy {
                fields: self.group_by_fields.clone(),
                having: self.having,
                output_slots: group_output_slots(&self.select.items, &self.group_by_fields),
            })
        } else {
            None
        };

        let order_by = if self.order_by_items.is_empty() {
            None
        } else {
            Some(OrderBy {
                items: self.order_by_items,
            })
        };

        ReadQuery {
            from: self.from,
            select: self.select,
            r#where: self.conds.into_filter(),
            group_by,
            order_by,
            pagination: self.pagination,
            count_total: self.count_total,
            temporal: self.temporal,
            with_version: self.with_version,
            explain: self.explain,
        }
    }
}

/// Re-assign every non-star select item's output slot to its declaration
/// ordinal (FK1 row 6: slot = item ordinal).
fn assign_ordinals(items: Vec<SelectItem>) -> Vec<SelectItem> {
    items
        .into_iter()
        .enumerate()
        .map(|(ordinal, mut item)| {
            let slot = OutputSlot(ordinal as u64);
            match &mut item {
                SelectItem::All => {}
                SelectItem::Field { alias, .. }
                | SelectItem::Aggregate { alias, .. }
                | SelectItem::CountAll { alias }
                | SelectItem::AggregateFn { alias, .. }
                | SelectItem::Function { alias, .. }
                | SelectItem::Expression { alias, .. } => *alias = slot,
            }
            item
        })
        .collect()
}

/// GROUP BY output slots (FK1 row 6): each group key reuses the selected
/// slot for the same unaliased source field, otherwise gets the next slot
/// starting at `items.len()` in GROUP BY order.
fn group_output_slots(items: &[SelectItem], fields: &[IdPath]) -> Vec<OutputSlot> {
    let mut next = items.len() as u64;
    fields
        .iter()
        .map(|field| {
            for (ordinal, item) in items.iter().enumerate() {
                if let SelectItem::Field {
                    path: FieldTarget::Source(path),
                    ..
                } = item
                {
                    if path == field {
                        return OutputSlot(ordinal as u64);
                    }
                }
            }
            let slot = OutputSlot(next);
            next += 1;
            slot
        })
        .collect()
}
