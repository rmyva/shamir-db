//! Client-side validation error from [`super::Query::try_build`].
//!
//! Mirrors the infallible-vs-fallible split already established by
//! `crate::batch::BuildError` / `crate::batch::Batch::try_build`: the legacy
//! [`super::Query::build`] stays infallible and permissive (backward
//! compatibility for the many existing call sites), while [`super::Query::try_build`]
//! performs the same construction plus a validation pass and returns this error
//! on a semantically ill-formed query.

use shamir_query_types::read::Pagination;

/// Validation error returned by [`super::Query::try_build`].
///
/// [`super::Query::build`] (the legacy infallible path) does NOT surface these —
/// it remains permissive for backward compatibility. Use `try_build()` to opt
/// into the same checks the TS builder (`shamir-client-ts`) enforces in
/// `build()`.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum QueryBuildError {
    /// A textual field spelling could not be resolved against the query's
    /// dictionary scope. Refresh (BatchOps 60/61) and retry the lowering;
    /// builders never allocate implicitly.
    #[error("{0}")]
    Dictionary(#[from] crate::dict::DictError),
    /// `.having(f)` was called without a prior `.group_by(...)`.
    ///
    /// HAVING is only meaningful over an aggregation; without GROUP BY the
    /// built `ReadQuery` carries an empty-group `GroupBy { fields: vec![],
    /// having: Some(f) }` that is shaped-valid but semantically empty. The TS
    /// builder rejects this case in `build()`; `try_build()` mirrors that.
    #[error("having() requires a preceding group_by(); a HAVING filter without GROUP BY produces an empty-group query")]
    HavingWithoutGroupBy,
    /// A `where` or `having` filter holds `NaN` or an infinity.
    #[error("a filter cannot hold a non-finite float (NaN or infinity)")]
    NonFiniteFloat,
    /// `page()` was called with `page == 0`. Pages are 1-based; `0` is
    /// silently treated as page 1 by the wire `Pagination::resolve()`
    /// (`saturating_sub`), so it is almost always a caller mistake.
    #[error("page() requires a 1-based page number, got {page}; the wire Pagination treats page=0 as page=1 (saturating_sub), so 0 is almost always a caller mistake")]
    InvalidPage {
        /// The offending (zero) page number.
        page: u64,
    },
    /// `page()` was called with `page_size == 0`. A zero-size page returns no
    /// rows and is almost always a caller mistake.
    #[error(
        "page() requires a non-zero page size, got {page_size}; a zero-size page returns no rows"
    )]
    InvalidPageSize {
        /// The offending (zero) page size.
        page_size: u64,
    },
    /// The query of a cursor has a `limit`, `offset`, `page` or `after`. The
    /// cursor makes the pages itself, and the server refuses such a query.
    #[error("{}", Pagination::REFUSED_ON_A_CURSOR)]
    PageOnCursor,
}
