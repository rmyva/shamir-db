//! `BatchError` to wire `code` classification.

use shamir_db::query::batch::BatchError;

/// Classification of a [`BatchError`] for the wire `code` tag.
///
/// When the error carries a structured `code` (DDL / admin errors set one
/// since §5 error-codes; the engine's implicit-commit receipt mapping sets
/// the commit-admission codes `wal_requires_reopen` /
/// `wal_retention_exceeded`), that code is returned verbatim. Untagged
/// errors use the safe generic fallback (`"query"` or `"access_denied"`),
/// never a new dedicated code inferred from prose.
pub(in crate::engine::db_handler) fn error_code(e: &BatchError) -> &str {
    match e {
        BatchError::LimitExceeded { kind, .. } => match kind {
            shamir_query_types::batch::LimitKind::PageSize
            | shamir_query_types::batch::LimitKind::Offset => "pagination_too_large",
            shamir_query_types::batch::LimitKind::Work
            | shamir_query_types::batch::LimitKind::TotalQueries => "work_budget_exceeded",
            shamir_query_types::batch::LimitKind::ResultBytes => "result_too_large",
            shamir_query_types::batch::LimitKind::Depth => "nesting_too_deep",
            shamir_query_types::batch::LimitKind::Iterations => "too_many_iterations",
        },
        BatchError::Cancelled => shamir_query_types::wire::error_code::CANCELLED,
        BatchError::TooManyIterations { .. } => "too_many_iterations",
        BatchError::TooManyQueries { .. } | BatchError::TooDeep { .. } => "limits",
        BatchError::CircularDependency { .. }
        | BatchError::UnknownAlias { .. }
        | BatchError::InvalidWhenFilter { .. }
        | BatchError::InvalidCondCondition { .. } => "validation",
        BatchError::Timeout { .. } | BatchError::ExecutionTimedOut { .. } => "timeout",
        BatchError::LockTimeout { .. } => "lock_timeout",
        BatchError::QueryError { message, code, .. } => {
            // Prefer structured code when present.
            if let Some(c) = code {
                return c.as_str();
            }
            // Safe generic fallback for untagged errors; never a dedicated
            // code inferred from prose.
            if message.starts_with("access denied:") {
                "access_denied"
            } else {
                "query"
            }
        }
        BatchError::Rejected { fault, .. } => fault.code.label(),
        BatchError::CrossRepoNotSupported { .. } => "tx_cross_repo_not_supported",
        BatchError::NestingTooDeep { .. } => "nesting_too_deep",
        // FG-5b: wire error codes for the cursor protocol.
        BatchError::CursorNotFound { .. } => "cursor_not_found",
        BatchError::CursorExpired { .. } => "cursor_expired",
        BatchError::CursorLimitExceeded { .. } => "cursor_limit_exceeded",
        // FG-5b: `CreateCursor` rejects AsOf/History queries outright (see
        // the variant's doc comment for the scope-cut rationale).
        BatchError::CursorTemporalNotSupported => "cursor_temporal_not_supported",
        // CR-B5: `CreateCursor` rejects `with_version = true` outright (see
        // the variant's doc comment — a cursor's AsOf-pinned reads hard-code
        // `versions: None`, so honoring the flag would silently drop it).
        BatchError::CursorWithVersionNotSupported => "cursor_with_version_not_supported",
        // CR-A3: `page_size == 0` (infinite-loop hazard) or `page_size` above
        // `max_cursor_page_size` (unbounded materialization hazard).
        BatchError::InvalidPageSize { .. } => "invalid_page_size",
        // CR-A5: a cursor page's serialized size exceeded
        // `max_result_size_bytes`; rejected outright, never truncated.
        BatchError::CursorPageTooLarge { .. } => "cursor_page_too_large",
        BatchError::AsOfVisibilityTimeout { .. } => "as_of_visibility_timeout",
        // RV-WAL-3B29232E: implicit single-op commit whose WAL outcome was
        // unknown after queueing — stable code; the attempted commit_version
        // rides in the typed error payload, no success claim.
        BatchError::WalOutcomeUnknown { .. } => "wal_requires_reopen",
        // S5c-X PR8b: read refused — replication destination in
        // `resync_required` quarantine; non-retryable until reseed.
        BatchError::ResyncRequired { .. } => "resync_required",
    }
}
