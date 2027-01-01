use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    At, FieldTarget, GroupBy, IdPath, OrderBy, OrderByItem, OrderDirection, OutputSlot, Pagination,
    ReadQuery, Select, SelectItem, Temporal,
};
use shamir_query_types::TableRef;
use shamir_types::types::record_id::RecordId;

use shamir_query_types::write::DVal;

use crate::dict::{self, require_detached, Detached, FieldResolver};
use crate::val::IntoFieldPath;
use crate::write::finite::filter_is_finite;

use super::conds::{where_methods, Combine, Conds, LeafKind, LeafOp};
use super::into_select_item::{IntoSelectItem, PendingSelectItem};
use super::QueryBuildError;

/// One pending ORDER BY item: retained in call order so `with_scope` may
/// arrive after `order_by_asc` / `order_by_desc`.
#[derive(Clone, Debug)]
enum PendingOrderBy {
    Ready(OrderByItem),
    Text {
        path: Vec<String>,
        direction: OrderDirection,
    },
}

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
    /// Unlowered projection set by [`Query::select`] (replaces any previous
    /// select); lowered against the scope at build time.
    pending_select: Option<Vec<PendingSelectItem>>,
    /// Local display labels, one per non-star select item (`None` = derive
    /// the default label: last path segment, `count`, `sum_<path>`, …).
    labels: Vec<Option<String>>,
    conds: Conds,
    group_by_fields: Vec<IdPath>,
    /// Textual GROUP BY paths awaiting the dictionary scope.
    pending_group_by: Vec<Vec<String>>,
    having: Option<Filter>,
    order_by_items: Vec<OrderByItem>,
    /// ORDER BY items awaiting the dictionary scope.
    pending_order_by: Vec<PendingOrderBy>,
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
            .field("pending_select", &self.pending_select)
            .field("labels", &self.labels)
            .field("conds", &self.conds)
            .field("group_by_fields", &self.group_by_fields)
            .field("pending_group_by", &self.pending_group_by)
            .field("having", &self.having)
            .field("order_by_items", &self.order_by_items)
            .field("pending_order_by", &self.pending_order_by)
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
            pending_select: None,
            labels: Vec::new(),
            conds: Conds::default(),
            group_by_fields: Vec::new(),
            pending_group_by: Vec::new(),
            having: None,
            order_by_items: Vec::new(),
            pending_order_by: Vec::new(),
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
    ///
    /// Keeps every clause already accumulated — textual clauses are lowered
    /// against this scope at build time, so `where_eq`/`select`/`order_by`/
    /// `group_by` produce the same query whether they are called before or
    /// after `with_scope` (task #2387).
    pub fn with_scope(mut self, scope: Rc<dyn FieldResolver>) -> Self {
        self.conds.scope = Rc::clone(&scope);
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
    ///
    /// Textual items are lowered against the eventual scope at build time,
    /// so `select` before [`Query::with_scope`] equals `select` after it.
    pub fn select(mut self, items: impl IntoIterator<Item = impl IntoSelectItem>) -> Self {
        self.pending_select = Some(
            items
                .into_iter()
                .map(IntoSelectItem::into_select_item)
                .collect(),
        );
        self
    }

    /// Enable `SELECT DISTINCT`.
    pub fn distinct(mut self) -> Self {
        self.select.distinct = true;
        self
    }

    // ── WHERE (delegated to embedded Conds) ─────────────────────

    fn push_leaf(mut self, leaf: LeafOp, combine: Combine) -> Self {
        self.conds = self.conds.push_leaf(leaf, combine);
        self
    }

    fn push_ready(mut self, filter: Filter, combine: Combine) -> Self {
        self.conds = self.conds.push_ready(filter, combine);
        self
    }

    fn push_group(mut self, builder: impl FnOnce(Conds) -> Conds, combine: Combine) -> Self {
        self.conds = self.conds.push_group(builder, combine);
        self
    }

    where_methods!();

    // ── GROUP BY / HAVING ───────────────────────────────────────

    /// Append one field to the GROUP BY clause.
    ///
    /// The textual path is lowered at build time, so `group_by` before
    /// [`Query::with_scope`] equals `group_by` after it.
    pub fn group_by(mut self, field: impl IntoFieldPath) -> Self {
        self.pending_group_by.push(field.into_field_path());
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
    ///
    /// The textual path is lowered at build time, so `order_by_asc` before
    /// [`Query::with_scope`] equals `order_by_asc` after it.
    pub fn order_by_asc(mut self, field: impl IntoFieldPath) -> Self {
        self.pending_order_by.push(PendingOrderBy::Text {
            path: field.into_field_path(),
            direction: OrderDirection::Asc,
        });
        self
    }

    /// Append a descending order-by item.
    ///
    /// The textual path is lowered at build time, so `order_by_desc` before
    /// [`Query::with_scope`] equals `order_by_desc` after it.
    pub fn order_by_desc(mut self, field: impl IntoFieldPath) -> Self {
        self.pending_order_by.push(PendingOrderBy::Text {
            path: field.into_field_path(),
            direction: OrderDirection::Desc,
        });
        self
    }

    /// Append a fully-specified order-by item (for nulls ordering etc.).
    pub fn order_by(mut self, item: OrderByItem) -> Self {
        self.pending_order_by.push(PendingOrderBy::Ready(item));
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
    /// Sets `temporal = AsOf { at: At::Version(version) }`. The server refuses
    /// `with_version` and `explain` on an as-of read.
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
    ///
    /// The server refuses `order_by`, `group_by`, aggregates, `distinct`,
    /// `after` and `explain` on a history read.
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

    /// Lower every pending textual clause against the bound scope (or the
    /// empty default scope when [`Query::with_scope`] was never called,
    /// which refuses every spelling).
    fn resolve_pending(&mut self) {
        let scope = Rc::clone(&self.conds.scope);
        let scope_ref = scope.as_ref();

        if let Some(items) = self.pending_select.take() {
            let mut out = Vec::new();
            let mut labels = Vec::new();
            for item in items {
                let (item, named) = item.unwrap_named();
                match item {
                    PendingSelectItem::Named { .. } => unreachable!("unwrap_named strips names"),
                    PendingSelectItem::Ready(item) => {
                        out.push(*item);
                        labels.push(named);
                    }
                    PendingSelectItem::Text { path, label } => {
                        match dict::field_target(scope_ref, path) {
                            Ok(path) => {
                                out.push(SelectItem::Field {
                                    path,
                                    alias: OutputSlot(0),
                                });
                                labels.push(Some(named.unwrap_or(label)));
                            }
                            Err(e) => self.conds.record(e),
                        }
                    }
                }
            }
            self.select = Select {
                items: assign_ordinals(out),
                distinct: self.select.distinct,
            };
            self.labels = labels;
        }

        for path in std::mem::take(&mut self.pending_group_by) {
            match dict::id_path(scope_ref, path) {
                Ok(id) => self.group_by_fields.push(id),
                Err(e) => self.conds.record(e),
            }
        }

        for item in std::mem::take(&mut self.pending_order_by) {
            match item {
                PendingOrderBy::Ready(item) => self.order_by_items.push(item),
                PendingOrderBy::Text { path, direction } => {
                    match dict::field_target(scope_ref, path) {
                        Ok(field) => self.order_by_items.push(OrderByItem {
                            field,
                            direction,
                            nulls: None,
                        }),
                        Err(e) => self.conds.record(e),
                    }
                }
            }
        }

        self.conds.resolve();
    }

    /// Consume the builder, run the client-side validation pass, and produce
    /// the wire-ready [`ReadQuery`].
    ///
    /// Refuses (never silently drops):
    /// - a bound dictionary that declares a repository
    ///   ([`DictError::ScopeWouldBeDropped`](crate::dict::DictError)): register
    ///   such a query with [`crate::batch::Batch::try_query`], or bind
    ///   [`crate::dict::Detached`] and declare the repository yourself;
    /// - any pending dictionary refusal ([`QueryBuildError::Dictionary`]) —
    ///   an unresolved spelling must be refreshed (BatchOps 60/61) and the
    ///   lowering retried once; builders never mint an ID;
    /// - [`QueryBuildError::HavingWithoutGroupBy`];
    /// - [`QueryBuildError::InvalidPage`] / [`QueryBuildError::InvalidPageSize`].
    pub fn build(self) -> Result<ReadQuery, QueryBuildError> {
        Ok(self.build_labelled()?.0)
    }

    /// [`Query::build`] and the declared labels of the output columns, one per
    /// select item: the wire has only their slots.
    pub(crate) fn build_labelled(
        mut self,
    ) -> Result<(ReadQuery, Vec<Option<String>>), QueryBuildError> {
        require_detached(&*self.conds.scope)?;
        self.resolve_pending();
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
        let scope = Rc::clone(&self.conds.scope);
        let labels = std::mem::take(&mut self.labels);
        let query = self.build_inner();
        let having = query
            .group_by
            .as_ref()
            .and_then(|group| group.having.as_ref());
        if !query.r#where.iter().chain(having).all(filter_is_finite) {
            return Err(QueryBuildError::NonFiniteFloat);
        }
        if !labels.is_empty() {
            scope.declare_labels(&query, &labels);
        }
        Ok((query, labels))
    }

    /// Backward-compatible alias kept for the many existing infallible call
    /// sites; new code should prefer [`Query::build`].
    ///
    /// # Panics
    ///
    /// On a dictionary refusal or validation failure, and when the bound scope
    /// declares a repository: a bare [`ReadQuery`] would drop that
    /// declaration and a server would refuse its field ids. Register such a
    /// query with [`crate::batch::Batch::try_query`].
    pub fn unwrap_build(self) -> ReadQuery {
        assert!(
            self.conds.scope.scope_tables().is_empty(),
            "unwrap_build drops the query's dictionary scope: use Batch::try_query"
        );
        self.build().expect("query build")
    }

    /// The same query over a [`Detached`] scope, for a caller that declares
    /// the repository itself.
    pub(crate) fn detached(mut self) -> Self {
        self.conds.scope = Rc::new(Detached(Rc::clone(&self.conds.scope)));
        self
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
