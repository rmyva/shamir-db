//! Cursor lifecycle requests (FG-5a) — `CreateCursor` / `FetchNext` /
//! `CancelCursor`.
//!
//! # Why this module exists despite the crate's "no `DbRequest`" rule
//!
//! [`crate`]'s module doc states the builder deliberately does not construct
//! top-level [`DbRequest`] envelope variants (`Ping`, `TxBegin`, …) — those
//! are a transport/session-lifecycle concern owned by the client SDKs.
//! Cursor lifecycle ops are a narrow, deliberate exception to that rule:
//!
//! - [`create_cursor`] takes a [`ReadQuery`] — the SAME query shape
//!   [`Batch::query`](crate::batch::Batch::query) already builds — and folds
//!   it into a [`DbRequest::CreateCursor`]. Without this helper, callers
//!   would have to hand-assemble the `DbRequest` struct literal themselves,
//!   which is exactly the "no raw wire assembly" rule
//!   ("Query construction — builder only", `CLAUDE.md`) forbids.
//! - [`fetch_next`] / [`cancel_cursor`] reference an EXISTING cursor by
//!   opaque id — there is no query to build, so they are not `Batch` entries
//!   (a `Batch` accumulates `BatchOp`s that ride inside `Execute`; cursor
//!   ops are sibling top-level `DbRequest`s, the same tier as `TxCommit`/
//!   `TxRollback`). They are exposed here as small free functions so callers
//!   never need to write `DbRequest::FetchNext { .. }` by hand either.
//!
//! See `docs/guide-docs/client-server-protocol-spec/CURSORS.md` for the full
//! wire contract (this module builds exactly those three request shapes,
//! nothing more).

use shamir_query_types::read::{ReadQuery, ScopeTable};
use shamir_query_types::wire::{CursorId, DbRequest, CURRENT_QUERY_LANG_VERSION};

use super::query::QueryBuildError;

/// Refuse a query no cursor can read: one with a `limit`, `offset`, `page` or
/// `after` of its own. The server refuses it too.
pub fn check_cursor_query(query: &ReadQuery) -> Result<(), QueryBuildError> {
    if query.pagination.is_none() {
        Ok(())
    } else {
        Err(QueryBuildError::PageOnCursor)
    }
}

/// [`create_cursor`] after [`check_cursor_query`]: a query with a page of its
/// own is refused here instead of by the server.
pub fn try_create_cursor(
    db: impl Into<String>,
    query: impl Into<ReadQuery>,
    page_size: u32,
    repo: &str,
    incarnation: [u8; 16],
) -> Result<DbRequest, QueryBuildError> {
    let query = query.into();
    check_cursor_query(&query)?;
    Ok(create_cursor(db, query, page_size, repo, incarnation))
}

/// Build a [`DbRequest::CreateCursor`] — opens a server-side cursor over
/// `query` on database `db`, with `page_size` bounding the first (and, by
/// default, every subsequent) page.
///
/// Uses [`CURRENT_QUERY_LANG_VERSION`]; use [`create_cursor_with_version`]
/// to pin an explicit version.
///
/// The §B.6 scope fence is derived locally from `(repo, incarnation)` and
/// names exactly the read's target repo — the caller does not assemble the
/// scope list itself.
///
/// The query is taken as it is; [`try_create_cursor`] refuses one with a page
/// of its own.
pub fn create_cursor(
    db: impl Into<String>,
    query: impl Into<ReadQuery>,
    page_size: u32,
    repo: &str,
    incarnation: [u8; 16],
) -> DbRequest {
    create_cursor_with_version(
        CURRENT_QUERY_LANG_VERSION,
        db,
        query,
        page_size,
        repo,
        incarnation,
    )
}

/// Like [`create_cursor`] but with an explicit `query_version`.
///
/// The §B.6 scope fence is derived locally from `(repo, incarnation)` and
/// names exactly the read's target repo — the caller does not assemble the
/// scope list itself.
pub fn create_cursor_with_version(
    query_version: u32,
    db: impl Into<String>,
    query: impl Into<ReadQuery>,
    page_size: u32,
    repo: &str,
    incarnation: [u8; 16],
) -> DbRequest {
    DbRequest::CreateCursor {
        query_version,
        db: db.into(),
        query: query.into(),
        page_size,
        scopes: vec![ScopeTable {
            repo: repo.to_owned(),
            incarnation: incarnation.to_vec(),
        }],
    }
}

/// Build a [`DbRequest::FetchNext`] — fetch the next page from an
/// already-open cursor. `page_size: Some(n)` requests `n` records for this
/// page (may differ from the size used at `CreateCursor` time or any prior
/// `FetchNext` call — client-controlled per-call backpressure); `None` falls
/// back to the cursor's stored `CreateCursor`-time default.
pub fn fetch_next(cursor_id: impl Into<CursorId>, page_size: Option<u32>) -> DbRequest {
    DbRequest::FetchNext {
        cursor_id: cursor_id.into(),
        page_size,
    }
}

/// Build a [`DbRequest::CancelCursor`] — explicitly close an open cursor.
/// Idempotent: canceling an unknown or already-closed cursor is not an
/// error on the wire (see `CURSORS.md`).
pub fn cancel_cursor(cursor_id: impl Into<CursorId>) -> DbRequest {
    DbRequest::CancelCursor {
        cursor_id: cursor_id.into(),
    }
}

#[cfg(test)]
#[path = "cursor/tests/mod.rs"]
mod tests;
