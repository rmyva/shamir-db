use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};

use crate::dict::{DictError, FieldResolver, LocalFieldDictionary};
use crate::filter::{self as f, FilterExt};
use crate::val::IntoFieldPath;

// Macro to avoid duplicating every where_* method on both Conds and Query.
//
// FK1: leaf constructors lower textual field paths through the dictionary
// scope carried by the query. The textual leaves are recorded as pending
// operations and lowered against the eventual scope when the query is built,
// so a `where_*` call before `with_scope` produces the same filter as one
// after it (task #2387). A miss is recorded as a typed [`DictError`] — the
// chain still type-checks so callers can keep composing, but the terminal
// (`build`) refuses to emit a wire DTO while an unresolved spelling is
// pending. No error is ever swallowed.
macro_rules! where_methods {
    () => {
        // ── comparison ──────────────────────────────────────────

        /// AND-combine: `field == value`.
        pub fn where_eq(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Eq(value.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field != value`.
        pub fn where_ne(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Ne(value.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field > value`.
        pub fn where_gt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Gt(value.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field >= value`.
        pub fn where_gte(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Gte(value.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field < value`.
        pub fn where_lt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Lt(value.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field <= value`.
        pub fn where_lte(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Lte(value.into()),
                },
                Combine::And,
            )
        }

        // ── set membership ──────────────────────────────────────

        /// AND-combine: `field IN (values...)`.
        pub fn where_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::In(values.into_iter().map(Into::into).collect()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field NOT IN (values...)`.
        pub fn where_not_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::NotIn(values.into_iter().map(Into::into).collect()),
                },
                Combine::And,
            )
        }

        // ── pattern matching ────────────────────────────────────

        /// AND-combine: `field LIKE pattern`.
        pub fn like(self, field: impl IntoFieldPath, pattern: impl Into<String>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Like(pattern.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: case-insensitive `LIKE`.
        pub fn ilike(self, field: impl IntoFieldPath, pattern: impl Into<String>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::ILike(pattern.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: `field ~ regex`.
        pub fn regex(self, field: impl IntoFieldPath, pattern: impl Into<String>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Regex(pattern.into()),
                },
                Combine::And,
            )
        }

        // ── null / existence ────────────────────────────────────

        /// AND-combine: `field IS NULL`.
        pub fn where_null(self, field: impl IntoFieldPath) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::IsNull,
                },
                Combine::And,
            )
        }

        /// AND-combine: `field IS NOT NULL`.
        pub fn where_not_null(self, field: impl IntoFieldPath) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::IsNotNull,
                },
                Combine::And,
            )
        }

        /// AND-combine: field exists.
        pub fn where_exists(self, field: impl IntoFieldPath) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Exists,
                },
                Combine::And,
            )
        }

        /// AND-combine: field does not exist.
        pub fn where_not_exists(self, field: impl IntoFieldPath) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::NotExists,
                },
                Combine::And,
            )
        }

        // ── containment ─────────────────────────────────────────

        /// AND-combine: array field contains `value`.
        pub fn where_contains(
            self,
            field: impl IntoFieldPath,
            value: impl Into<FilterValue>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Contains(value.into()),
                },
                Combine::And,
            )
        }

        /// AND-combine: array field contains any of `values`.
        pub fn where_contains_any(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::ContainsAny(values.into_iter().map(Into::into).collect()),
                },
                Combine::And,
            )
        }

        /// AND-combine: array field contains all of `values`.
        pub fn where_contains_all(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::ContainsAll(values.into_iter().map(Into::into).collect()),
                },
                Combine::And,
            )
        }

        // ── range ───────────────────────────────────────────────

        /// AND-combine: `from <= field <= to`.
        pub fn where_between(
            self,
            field: impl IntoFieldPath,
            from: impl Into<FilterValue>,
            to: impl Into<FilterValue>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Between(from.into(), to.into()),
                },
                Combine::And,
            )
        }

        // ── full-text search ────────────────────────────────────

        /// AND-combine: full-text search.
        pub fn fts(
            self,
            field: impl IntoFieldPath,
            query: impl Into<String>,
            mode: impl Into<String>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Fts {
                        query: query.into(),
                        mode: mode.into(),
                    },
                },
                Combine::And,
            )
        }

        // ── drop-in filter ──────────────────────────────────────

        /// AND-combine a pre-built [`Filter`].
        pub fn where_(self, filter: Filter) -> Self {
            self.push_ready(filter, Combine::And)
        }

        // ── OR variants ─────────────────────────────────────────

        /// OR-combine: `field == value`.
        pub fn or_where_eq(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Eq(value.into()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field != value`.
        pub fn or_where_ne(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Ne(value.into()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field > value`.
        pub fn or_where_gt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Gt(value.into()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field >= value`.
        pub fn or_where_gte(
            self,
            field: impl IntoFieldPath,
            value: impl Into<FilterValue>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Gte(value.into()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field < value`.
        pub fn or_where_lt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Lt(value.into()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field <= value`.
        pub fn or_where_lte(
            self,
            field: impl IntoFieldPath,
            value: impl Into<FilterValue>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::Lte(value.into()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field IN (values...)`.
        pub fn or_where_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::In(values.into_iter().map(Into::into).collect()),
                },
                Combine::Or,
            )
        }

        /// OR-combine: `field NOT IN (values...)`.
        pub fn or_where_not_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            self.push_leaf(
                LeafOp {
                    field: field.into_field_path(),
                    kind: LeafKind::NotIn(values.into_iter().map(Into::into).collect()),
                },
                Combine::Or,
            )
        }

        /// OR-combine a pre-built [`Filter`].
        pub fn or_where_(self, filter: Filter) -> Self {
            self.push_ready(filter, Combine::Or)
        }

        // ── nested groups ───────────────────────────────────────

        /// AND-combine a nested filter group built via a closure.
        ///
        /// The closure receives a fresh [`Conds`] accumulator sharing this
        /// scope; its resulting filter (if any) is AND-combined with the
        /// current state, and any dictionary refusal inside the group is
        /// propagated.
        pub fn where_group(self, builder: impl FnOnce(Conds) -> Conds) -> Self {
            self.push_group(builder, Combine::And)
        }

        /// OR-combine a nested filter group built via a closure.
        pub fn where_group_or(self, builder: impl FnOnce(Conds) -> Conds) -> Self {
            self.push_group(builder, Combine::Or)
        }
    };
}

pub(super) use where_methods;

/// How a pending filter operation combines with the accumulator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Combine {
    And,
    Or,
}

impl Combine {
    /// Combine `new` with the already-accumulated filter.
    fn merge(self, existing: Option<Filter>, new: Filter) -> Filter {
        match (self, existing) {
            (Combine::And, Some(existing)) => existing.and(new),
            (Combine::Or, Some(existing)) => existing.or(new),
            (_, None) => new,
        }
    }
}

/// One textual WHERE leaf awaiting the dictionary scope.
#[derive(Clone, Debug)]
pub(super) struct LeafOp {
    pub(super) field: Vec<String>,
    pub(super) kind: LeafKind,
}

/// The comparison shape of a deferred textual WHERE leaf.
#[derive(Clone, Debug)]
pub(super) enum LeafKind {
    Eq(FilterValue),
    Ne(FilterValue),
    Gt(FilterValue),
    Gte(FilterValue),
    Lt(FilterValue),
    Lte(FilterValue),
    In(Vec<FilterValue>),
    NotIn(Vec<FilterValue>),
    Like(String),
    ILike(String),
    Regex(String),
    IsNull,
    IsNotNull,
    Exists,
    NotExists,
    Contains(FilterValue),
    ContainsAny(Vec<FilterValue>),
    ContainsAll(Vec<FilterValue>),
    Between(FilterValue, FilterValue),
    Fts { query: String, mode: String },
}

impl LeafOp {
    /// Lower this leaf against `scope`.
    fn lower(self, scope: &dyn FieldResolver) -> Result<Filter, DictError> {
        let LeafOp { field, kind } = self;
        match kind {
            LeafKind::Eq(value) => f::eq(scope, field, value),
            LeafKind::Ne(value) => f::ne(scope, field, value),
            LeafKind::Gt(value) => f::gt(scope, field, value),
            LeafKind::Gte(value) => f::gte(scope, field, value),
            LeafKind::Lt(value) => f::lt(scope, field, value),
            LeafKind::Lte(value) => f::lte(scope, field, value),
            LeafKind::In(values) => f::in_(scope, field, values),
            LeafKind::NotIn(values) => f::not_in(scope, field, values),
            LeafKind::Like(pattern) => f::like(scope, field, pattern),
            LeafKind::ILike(pattern) => f::ilike(scope, field, pattern),
            LeafKind::Regex(pattern) => f::regex(scope, field, pattern),
            LeafKind::IsNull => f::is_null(scope, field),
            LeafKind::IsNotNull => f::is_not_null(scope, field),
            LeafKind::Exists => f::exists(scope, field),
            LeafKind::NotExists => f::not_exists(scope, field),
            LeafKind::Contains(value) => f::contains(scope, field, value),
            LeafKind::ContainsAny(values) => f::contains_any(scope, field, values),
            LeafKind::ContainsAll(values) => f::contains_all(scope, field, values),
            LeafKind::Between(from, to) => f::between(scope, field, from, to),
            LeafKind::Fts { query, mode } => f::fts(scope, field, query, mode),
        }
    }
}

/// One pending WHERE operation, retained in call order so `with_scope` may
/// arrive at any point in the chain.
#[derive(Clone, Debug)]
pub(super) enum PendingFilter {
    Ready {
        filter: Filter,
        combine: Combine,
    },
    Leaf {
        leaf: LeafOp,
        combine: Combine,
    },
    Group {
        ops: Vec<PendingFilter>,
        combine: Combine,
    },
}

/// Lower a list of pending operations against `scope`.
fn resolve_ops(
    ops: Vec<PendingFilter>,
    scope: &dyn FieldResolver,
) -> (Option<Filter>, Option<DictError>) {
    let mut filter: Option<Filter> = None;
    let mut error: Option<DictError> = None;
    for op in ops {
        match op {
            PendingFilter::Ready {
                filter: new,
                combine,
            } => {
                filter = Some(combine.merge(filter, new));
            }
            PendingFilter::Leaf { leaf, combine } => match leaf.lower(scope) {
                Ok(new) => filter = Some(combine.merge(filter, new)),
                Err(e) => {
                    if error.is_none() {
                        error = Some(e);
                    }
                }
            },
            PendingFilter::Group {
                ops: inner_ops,
                combine,
            } => {
                let (inner_filter, inner_error) = resolve_ops(inner_ops, scope);
                if let Some(e) = inner_error {
                    if error.is_none() {
                        error = Some(e);
                    }
                }
                if let Some(new) = inner_filter {
                    filter = Some(combine.merge(filter, new));
                }
            }
        }
    }
    (filter, error)
}

/// A standalone WHERE-clause accumulator.
///
/// Used both as the internal filter state of [`super::Query`] and as the
/// argument to `where_group` / `where_group_or` closures. Supports the
/// same `where_*` / `or_where_*` / `where_group*` API as `Query`.
///
/// Textual clauses are held as pending operations and lowered against the
/// active scope when the query is built (or [`Conds::into_filter`] is
/// called), so clause placement relative to scope binding never matters.
#[derive(Clone)]
pub struct Conds {
    pub(super) filter: Option<Filter>,
    pub(super) ops: Vec<PendingFilter>,
    /// Dictionary scope used to lower textual field paths.
    pub(super) scope: Rc<dyn FieldResolver>,
    /// First dictionary refusal seen while accumulating or resolving.
    pub(super) error: Option<DictError>,
}

impl core::fmt::Debug for Conds {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Conds")
            .field("filter", &self.filter)
            .field("ops", &self.ops)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl Default for Conds {
    fn default() -> Self {
        Self {
            filter: None,
            ops: Vec::new(),
            scope: Rc::new(LocalFieldDictionary::new()),
            error: None,
        }
    }
}

impl Conds {
    /// Create a new empty conditions accumulator with an empty dictionary
    /// scope (every textual field refuses until a scope is supplied).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an accumulator bound to `scope`.
    pub fn with_scope(scope: Rc<dyn FieldResolver>) -> Self {
        Self {
            filter: None,
            ops: Vec::new(),
            scope,
            error: None,
        }
    }

    /// A fresh accumulator sharing this scope (for nested groups).
    pub(super) fn fresh(&self) -> Conds {
        Conds {
            filter: None,
            ops: Vec::new(),
            scope: Rc::clone(&self.scope),
            error: None,
        }
    }

    /// Record a textual WHERE leaf to lower once the scope is available.
    pub(super) fn push_leaf(mut self, leaf: LeafOp, combine: Combine) -> Self {
        self.ops.push(PendingFilter::Leaf { leaf, combine });
        self
    }

    /// Record an already-resolved filter to combine once the scope resolves.
    pub(super) fn push_ready(mut self, filter: Filter, combine: Combine) -> Self {
        self.ops.push(PendingFilter::Ready { filter, combine });
        self
    }

    /// Record a nested filter group built from a fresh inner accumulator.
    pub(super) fn push_group(
        mut self,
        builder: impl FnOnce(Conds) -> Conds,
        combine: Combine,
    ) -> Self {
        let inner = builder(self.fresh());
        if !inner.ops.is_empty() {
            self.ops.push(PendingFilter::Group {
                ops: inner.ops,
                combine,
            });
        }
        self
    }

    /// Record the first dictionary refusal (subsequent ones are secondary).
    pub(super) fn record(&mut self, error: DictError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    /// Lower every pending operation against the active scope and record the
    /// first refusal, if any.
    pub(super) fn resolve(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        let ops = std::mem::take(&mut self.ops);
        let scope = Rc::clone(&self.scope);
        let (resolved, error) = resolve_ops(ops, scope.as_ref());
        if let Some(new) = resolved {
            self.filter = Some(match self.filter.take() {
                Some(existing) => existing.and(new),
                None => new,
            });
        }
        if let Some(e) = error {
            self.record(e);
        }
    }

    /// Consume and return the accumulated filter (if any), lowering any
    /// pending textual clauses against the active scope.
    pub fn into_filter(mut self) -> Option<Filter> {
        self.resolve();
        self.filter
    }

    /// The pending dictionary refusal, if any.
    pub fn dict_error(&self) -> Option<&DictError> {
        self.error.as_ref()
    }

    where_methods!();
}
