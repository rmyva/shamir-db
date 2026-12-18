use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};

use crate::dict::{DictError, FieldResolver, LocalFieldDictionary};
use crate::filter::{self as f, FilterExt};
use crate::val::IntoFieldPath;

// Macro to avoid duplicating every where_* method on both Conds and Query.
//
// FK1: leaf constructors resolve textual field paths through the scope
// carried by the accumulator (`self.scope`). A miss is recorded as a typed
// [`DictError`] — the chain still type-checks so callers can keep composing,
// but every terminal (`build`/`try_build`) refuses to emit a wire DTO while
// an unresolved spelling is pending. No error is ever swallowed.
macro_rules! where_methods {
    () => {
        // ── comparison ──────────────────────────────────────────

        /// AND-combine: `field == value`.
        pub fn where_eq(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::eq(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        /// AND-combine: `field != value`.
        pub fn where_ne(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::ne(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        /// AND-combine: `field > value`.
        pub fn where_gt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::gt(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        /// AND-combine: `field >= value`.
        pub fn where_gte(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::gte(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        /// AND-combine: `field < value`.
        pub fn where_lt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::lt(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        /// AND-combine: `field <= value`.
        pub fn where_lte(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::lte(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        // ── set membership ──────────────────────────────────────

        /// AND-combine: `field IN (values...)`.
        pub fn where_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            let result = f::in_(self.dict_scope(), field, values);
            self.push_dict(result)
        }

        /// AND-combine: `field NOT IN (values...)`.
        pub fn where_not_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            let result = f::not_in(self.dict_scope(), field, values);
            self.push_dict(result)
        }

        // ── pattern matching ────────────────────────────────────

        /// AND-combine: `field LIKE pattern`.
        pub fn like(self, field: impl IntoFieldPath, pattern: impl Into<String>) -> Self {
            let result = f::like(self.dict_scope(), field, pattern);
            self.push_dict(result)
        }

        /// AND-combine: case-insensitive `LIKE`.
        pub fn ilike(self, field: impl IntoFieldPath, pattern: impl Into<String>) -> Self {
            let result = f::ilike(self.dict_scope(), field, pattern);
            self.push_dict(result)
        }

        /// AND-combine: `field ~ regex`.
        pub fn regex(self, field: impl IntoFieldPath, pattern: impl Into<String>) -> Self {
            let result = f::regex(self.dict_scope(), field, pattern);
            self.push_dict(result)
        }

        // ── null / existence ────────────────────────────────────

        /// AND-combine: `field IS NULL`.
        pub fn where_null(self, field: impl IntoFieldPath) -> Self {
            let result = f::is_null(self.dict_scope(), field);
            self.push_dict(result)
        }

        /// AND-combine: `field IS NOT NULL`.
        pub fn where_not_null(self, field: impl IntoFieldPath) -> Self {
            let result = f::is_not_null(self.dict_scope(), field);
            self.push_dict(result)
        }

        /// AND-combine: field exists.
        pub fn where_exists(self, field: impl IntoFieldPath) -> Self {
            let result = f::exists(self.dict_scope(), field);
            self.push_dict(result)
        }

        /// AND-combine: field does not exist.
        pub fn where_not_exists(self, field: impl IntoFieldPath) -> Self {
            let result = f::not_exists(self.dict_scope(), field);
            self.push_dict(result)
        }

        // ── containment ─────────────────────────────────────────

        /// AND-combine: array field contains `value`.
        pub fn where_contains(
            self,
            field: impl IntoFieldPath,
            value: impl Into<FilterValue>,
        ) -> Self {
            let result = f::contains(self.dict_scope(), field, value);
            self.push_dict(result)
        }

        /// AND-combine: array field contains any of `values`.
        pub fn where_contains_any(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            let result = f::contains_any(self.dict_scope(), field, values);
            self.push_dict(result)
        }

        /// AND-combine: array field contains all of `values`.
        pub fn where_contains_all(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            let result = f::contains_all(self.dict_scope(), field, values);
            self.push_dict(result)
        }

        // ── range ───────────────────────────────────────────────

        /// AND-combine: `from <= field <= to`.
        pub fn where_between(
            self,
            field: impl IntoFieldPath,
            from: impl Into<FilterValue>,
            to: impl Into<FilterValue>,
        ) -> Self {
            let result = f::between(self.dict_scope(), field, from, to);
            self.push_dict(result)
        }

        // ── full-text search ────────────────────────────────────

        /// AND-combine: full-text search.
        pub fn fts(
            self,
            field: impl IntoFieldPath,
            query: impl Into<String>,
            mode: impl Into<String>,
        ) -> Self {
            let result = f::fts(self.dict_scope(), field, query, mode);
            self.push_dict(result)
        }

        // ── drop-in filter ──────────────────────────────────────

        /// AND-combine a pre-built [`Filter`].
        pub fn where_(self, filter: Filter) -> Self {
            self.and_filter(filter)
        }

        // ── OR variants ─────────────────────────────────────────

        /// OR-combine: `field == value`.
        pub fn or_where_eq(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::eq(self.dict_scope(), field, value);
            self.push_or_dict(result)
        }

        /// OR-combine: `field != value`.
        pub fn or_where_ne(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::ne(self.dict_scope(), field, value);
            self.push_or_dict(result)
        }

        /// OR-combine: `field > value`.
        pub fn or_where_gt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::gt(self.dict_scope(), field, value);
            self.push_or_dict(result)
        }

        /// OR-combine: `field >= value`.
        pub fn or_where_gte(
            self,
            field: impl IntoFieldPath,
            value: impl Into<FilterValue>,
        ) -> Self {
            let result = f::gte(self.dict_scope(), field, value);
            self.push_or_dict(result)
        }

        /// OR-combine: `field < value`.
        pub fn or_where_lt(self, field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Self {
            let result = f::lt(self.dict_scope(), field, value);
            self.push_or_dict(result)
        }

        /// OR-combine: `field <= value`.
        pub fn or_where_lte(
            self,
            field: impl IntoFieldPath,
            value: impl Into<FilterValue>,
        ) -> Self {
            let result = f::lte(self.dict_scope(), field, value);
            self.push_or_dict(result)
        }

        /// OR-combine: `field IN (values...)`.
        pub fn or_where_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            let result = f::in_(self.dict_scope(), field, values);
            self.push_or_dict(result)
        }

        /// OR-combine: `field NOT IN (values...)`.
        pub fn or_where_not_in(
            self,
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<FilterValue>>,
        ) -> Self {
            let result = f::not_in(self.dict_scope(), field, values);
            self.push_or_dict(result)
        }

        /// OR-combine a pre-built [`Filter`].
        pub fn or_where_(self, filter: Filter) -> Self {
            self.or_filter(filter)
        }

        // ── nested groups ───────────────────────────────────────

        /// AND-combine a nested filter group built via a closure.
        ///
        /// The closure receives a fresh [`Conds`] accumulator sharing this
        /// scope; its resulting filter (if any) is AND-combined with the
        /// current state, and any dictionary refusal inside the group is
        /// propagated.
        pub fn where_group(self, builder: impl FnOnce(Conds) -> Conds) -> Self {
            let inner = builder(self.fresh());
            let Conds {
                filter: inner_filter,
                error: inner_error,
                ..
            } = inner;
            let mut this = self;
            if let Some(e) = inner_error {
                this.record(e);
            }
            if let Some(f) = inner_filter {
                this = this.and_filter(f);
            }
            this
        }

        /// OR-combine a nested filter group built via a closure.
        pub fn where_group_or(self, builder: impl FnOnce(Conds) -> Conds) -> Self {
            let inner = builder(self.fresh());
            let Conds {
                filter: inner_filter,
                error: inner_error,
                ..
            } = inner;
            let mut this = self;
            if let Some(e) = inner_error {
                this.record(e);
            }
            if let Some(f) = inner_filter {
                this = this.or_filter(f);
            }
            this
        }
    };
}

pub(super) use where_methods;

/// A standalone WHERE-clause accumulator.
///
/// Used both as the internal filter state of [`super::Query`] and as the
/// argument to `where_group` / `where_group_or` closures. Supports the
/// same `where_*` / `or_where_*` / `where_group*` API as `Query`.
#[derive(Clone)]
pub struct Conds {
    pub(super) filter: Option<Filter>,
    /// Dictionary scope used to lower textual field paths.
    pub(super) scope: Rc<dyn FieldResolver>,
    /// First dictionary refusal seen while accumulating (build refuses).
    pub(super) error: Option<DictError>,
}

impl core::fmt::Debug for Conds {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Conds")
            .field("filter", &self.filter)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl Default for Conds {
    fn default() -> Self {
        Self {
            filter: None,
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
            scope,
            error: None,
        }
    }

    /// A fresh accumulator sharing this scope (for nested groups).
    pub(super) fn fresh(&self) -> Conds {
        Conds {
            filter: None,
            scope: Rc::clone(&self.scope),
            error: None,
        }
    }

    /// The active dictionary scope.
    pub(super) fn dict_scope(&self) -> &dyn FieldResolver {
        self.scope.as_ref()
    }

    /// AND-append a fallible leaf; record a dictionary refusal.
    pub(super) fn push_dict(self, result: Result<Filter, DictError>) -> Self {
        self.push(result)
    }

    /// OR-append a fallible leaf; record a dictionary refusal.
    pub(super) fn push_or_dict(self, result: Result<Filter, DictError>) -> Self {
        self.push_or(result)
    }

    /// AND-append a fallible leaf; record a dictionary refusal.
    pub(super) fn push(mut self, result: Result<Filter, DictError>) -> Self {
        match result {
            Ok(filter) => self.and_filter(filter),
            Err(e) => {
                self.record(e);
                self
            }
        }
    }

    /// OR-append a fallible leaf; record a dictionary refusal.
    pub(super) fn push_or(mut self, result: Result<Filter, DictError>) -> Self {
        match result {
            Ok(filter) => self.or_filter(filter),
            Err(e) => {
                self.record(e);
                self
            }
        }
    }

    /// Record the first dictionary refusal (subsequent ones are secondary).
    pub(super) fn record(&mut self, error: DictError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    /// Consume and return the accumulated filter (if any).
    pub fn into_filter(self) -> Option<Filter> {
        self.filter
    }

    /// The pending dictionary refusal, if any.
    pub fn dict_error(&self) -> Option<&DictError> {
        self.error.as_ref()
    }

    /// AND-combine a filter into the accumulator (consumes + returns self).
    pub(super) fn and_filter(mut self, new: Filter) -> Self {
        self.filter = Some(match self.filter.take() {
            Some(existing) => existing.and(new),
            None => new,
        });
        self
    }

    /// OR-combine a filter into the accumulator (consumes + returns self).
    pub(super) fn or_filter(mut self, new: Filter) -> Self {
        self.filter = Some(match self.filter.take() {
            Some(existing) => existing.or(new),
            None => new,
        });
        self
    }

    where_methods!();
}
