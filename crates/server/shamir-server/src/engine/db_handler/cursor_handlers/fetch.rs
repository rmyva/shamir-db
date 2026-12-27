//! Offset (row-count) bookmark fetching plus the `FetchNext` /
//! `CancelCursor` wire handlers.

use shamir_connect::server::session::Session;
use shamir_db::engine::query::filter::eval_context::FilterContext;
use shamir_db::engine::table::TableManager;
use shamir_db::query::batch::BatchError;
use shamir_db::query::read::{At, Pagination, QueryResult, ReadQuery, SelectItem, Temporal};
use shamir_query_types::wire::CursorId;
use shamir_query_types::write::DVal;
use shamir_server_security::background::JobKind;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::record_id::RecordId;

use crate::byte_budget::stash_serialized_response;
use crate::cursor_registry::{CursorRegistryError, PaginationMode};

use super::budget::{
    enforce_page_budget, error_response, reserve_page_budget_upfront, wrap_engine_err,
    wrap_table_lookup_err,
};
use super::keyset::{
    build_filter_context, fetch_keyset_page, order_by_field_value, row_record_id, KeysetOutcome,
};
use crate::db_handler::cursor_support::{authorize_cursor_read, resolve_repo};
use crate::db_handler::handler::{error_code, session_actor, DbResponse, ShamirDbHandler};
use crate::db_handler::operator_state::table_unavailable_response;
use crate::db_handler::scope_fence::{dictionary_is, dictionary_mismatch};
use crate::engine::db_handler::activity::server_busy_response;
use crate::engine::db_handler::repo_audit::enqueue_refused_read_audit;
use crate::engine::subscriptions::core::payload::dval_from_query_value;

use crate::db_handler::visibility_handlers::quarantine_cursor_error;

/// Outcome of [`fetch_offset_page`]: the up-to-`effective_page_size` rows
/// for this call, whether more remain, and the advanced row-count bookmark.
pub(super) struct OffsetPage {
    result: QueryResult,
    has_more: bool,
    new_offset: u64,
}

/// Row-count `Pagination::LimitOffset` fetch used by both a genuinely
/// `PaginationMode::Offset` cursor's every `FetchNext` AND, since CR-D1
/// (#782), a `Keyset`-mode cursor that just detected
/// [`KeysetOutcome::StuckAtCeiling`] and is falling back to this bookmark
/// for the REST of its lifetime (see `fetch_next`'s dispatch match for the
/// exactly-once correctness argument — `offset` was already being
/// maintained in parallel on the Keyset branch, tracking the TRUE
/// cumulative row count regardless of which mode was active).
///
/// Same peek-ahead-by-one-row trick as `create_cursor`'s first page: fetch
/// `effective_page_size + 1` internally so the true end-of-data can be told
/// apart from an exact multiple of `effective_page_size`. Widen to `u64`
/// before the `+1`; `Pagination::LimitOffset::limit` is `Option<u64>`, so
/// this cannot overflow.
///
/// With `after` (the last row id of the previous page, only for a query
/// [`resumes_by_id`] accepts) the pinned read continues past that row instead
/// of scanning and skipping `offset` rows again.
pub(super) async fn fetch_offset_page(
    table: &TableManager,
    ctx: &FilterContext<'_>,
    base_query: &ReadQuery,
    offset: u64,
    effective_page_size: u32,
    pinned_version: u64,
    after: Option<RecordId>,
) -> Result<OffsetPage, BatchError> {
    let internal_limit = (effective_page_size as u64).saturating_add(1);
    let mut next_query = base_query.clone();
    next_query.pagination = Pagination::LimitOffset {
        limit: Some(internal_limit),
        offset,
    };
    next_query.temporal = Temporal::AsOf {
        at: At::Version(pinned_version),
    };
    let mut fetched = match after {
        Some(after) => {
            next_query.pagination = Pagination::LimitOffset {
                limit: Some(internal_limit),
                offset: 0,
            };
            let mut page = table
                .read_snapshot_after(&next_query, ctx, after)
                .await
                .map_err(wrap_engine_err)?;
            // The page info speaks of the position in the whole result.
            if let Some(info) = page.pagination.as_mut() {
                info.has_prev = offset > 0;
            }
            page
        }
        None => table
            .read_with_encoding(&next_query, ctx, Default::default())
            .await
            .map_err(wrap_engine_err)?,
    };

    // The peek row (if present) proves at least one more record remains
    // beyond `effective_page_size` — trim it off before it's handed to the
    // client or counted toward the returned stats, and advance the offset
    // bookmark by the RETURNED count only (advancing by the peek-inflated
    // fetched count would skip a row on the next page).
    let has_more = fetched.records.len() as u64 > effective_page_size as u64;
    if has_more {
        fetched.records.truncate(effective_page_size as usize);
        if let Some(stats) = fetched.stats.as_mut() {
            stats.records_returned = fetched.records.len() as u64;
        }
    }
    let new_offset = offset + fetched.records.len() as u64;
    Ok(OffsetPage {
        result: fetched,
        has_more,
        new_offset,
    })
}

/// Whether the rows of `query` come in record-id order, so a later page can
/// resume after the last id of the previous one.
pub(super) fn resumes_by_id(query: &ReadQuery) -> bool {
    query.order_by.is_none()
        && query.group_by.is_none()
        && !query.select.distinct
        && !query.count_total
        && !query.select.items.iter().any(|item| {
            matches!(
                item,
                SelectItem::Aggregate { .. }
                    | SelectItem::CountAll { .. }
                    | SelectItem::AggregateFn { .. }
            )
        })
}

fn is_seek_scalar(value: &DVal) -> bool {
    match value {
        DVal::Float(float) => !float.is_nan(),
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::String(_)
        | DVal::Binary(_) => true,
        _ => false,
    }
}

impl ShamirDbHandler {
    pub(in crate::engine::db_handler) async fn remove_cursor_identity(
        &self,
        id: u64,
        cursor: &std::sync::Arc<crate::cursor_registry::Cursor>,
    ) -> bool {
        self.remove_cursor_terminal(id, cursor, None).await
    }

    pub(in crate::engine::db_handler) async fn remove_cursor_activity_identity(
        &self,
        id: u64,
        cursor: &std::sync::Arc<crate::cursor_registry::Cursor>,
        activity: &std::sync::Arc<crate::cursor_registry::CursorActivity>,
    ) -> bool {
        self.remove_cursor_terminal(id, cursor, Some(activity))
            .await
    }

    async fn remove_cursor_terminal(
        &self,
        id: u64,
        cursor: &std::sync::Arc<crate::cursor_registry::Cursor>,
        activity: Option<&std::sync::Arc<crate::cursor_registry::CursorActivity>>,
    ) -> bool {
        let arbitration = cursor.terminal_arbitration().lock().await;
        if !cursor.begin_terminal_close() {
            return false;
        }
        // Release publication arbitration before waiting on state: a fetch
        // may hold state while waiting to observe this terminal claim.
        drop(arbitration);
        let cursor = std::sync::Arc::clone(cursor);
        let registry = std::sync::Arc::clone(&self.cursor_registry);
        let activity = activity.cloned();
        // This owned cleanup task is deliberately detached on request cancellation;
        // dropping the request's JoinHandle must not strand a claimed cursor.
        // Shutdown waits for it through the job registry.
        let job = self.background_jobs.start_cleanup(JobKind::CursorCleanup);
        let cleanup = tokio::spawn(job.cover(async move {
            let _state = cursor.state().lock().await;
            #[cfg(test)]
            registry.pause_before_remove(id).await;
            #[cfg(test)]
            cursor.note_terminal_cleanup_attempt();
            match activity {
                Some(activity) => registry.remove_activity_identity(id, &activity).is_some(),
                None => registry.remove_identity(id, &cursor).is_some(),
            }
        }));
        cleanup.await.unwrap_or(false)
    }

    async fn remove_cursor_identity_locked(
        &self,
        id: u64,
        cursor: &std::sync::Arc<crate::cursor_registry::Cursor>,
    ) -> bool {
        let _arbitration = cursor.terminal_arbitration().lock().await;
        if !cursor.begin_terminal_close() {
            return false;
        }
        #[cfg(test)]
        self.cursor_registry.pause_before_remove(id).await;
        #[cfg(test)]
        cursor.note_terminal_cleanup_attempt();
        self.cursor_registry.remove_identity(id, cursor).is_some()
    }

    /// FG-5b FETCH_NEXT — look up the cursor, re-run the pinned read at the
    /// current bookmark, advance the bookmark, reply with the page.
    ///
    /// CR-B3 (#769): `page_size` is `Some(n)` for an explicit per-call
    /// override (unchanged, client-controlled backpressure) or `None` to
    /// fall back to the cursor's stored `CreateCursor`-time default
    /// (`Cursor::default_page_size`). The `Some(n)` case is still validated
    /// BEFORE the registry lookup (CR-A3's existing property — avoids a
    /// wasted registry hit and avoids ever reaching the `has_more`
    /// infinite-loop computation for a malformed request). The `None` case
    /// has nothing to validate yet at this point — the stored default is
    /// only known AFTER the registry lookup succeeds — so validation for
    /// that path is deferred to just after the lookup, below.
    ///
    /// CR-C1 (P-6): this re-resolves `db -> repo -> table`
    /// (`resolve_repo`/`repo.get_table`) and rebuilds the `FilterContext`/
    /// interner handle on EVERY call, rather than caching a `TableManager`
    /// handle on `Cursor`/`CursorState` across the cursor's lifetime. This
    /// is a deliberate, re-verified tradeoff, not an oversight:
    /// `RepoInstance::get_table` performs its "does this table still exist"
    /// check freshly on each call (see its doc comment: the existence check
    /// happens INSIDE the per-table `OnceCell` init closure, serialized
    /// against a concurrent `remove_table`) — so a `DropTable` that commits
    /// WHILE a cursor is open mid-scroll is observed on the very next
    /// `FetchNext` as a clean typed `unknown_table`
    /// (`wrap_table_lookup_err` — the SAME code an absent table answers, so
    /// the refusal is not an existence oracle), instead
    /// of silently continuing to serve reads against a conceptually-dropped
    /// table. A CACHED `TableManager` handle would paper over exactly that:
    /// the handle itself has no lifecycle hook that revalidates the table
    /// still exists in the current catalog, so a cursor holding one would
    /// keep succeeding indefinitely after the table was dropped, until
    /// something else (e.g. the underlying storage being torn down) finally
    /// broke it in a much less legible way. The per-page cost of
    /// re-resolution (a `DashMap`/`OnceCell` hit plus one interner fetch) is
    /// accepted in exchange for this correctness property; see
    /// `mid_scroll_drop_table_produces_clean_error_not_stale_reads` in
    /// `tests/cursor_handler_tests.rs` for the behavior this decision
    /// preserves.
    pub(in crate::engine::db_handler) async fn fetch_next(
        &self,
        session: &Session,
        cursor_id: CursorId,
        page_size: Option<u32>,
    ) -> DbResponse {
        let mut scope = (
            "unknown".to_owned(),
            "unknown".to_owned(),
            "unknown".to_owned(),
        );
        let response = self
            .fetch_next_inner(session, cursor_id, page_size, &mut scope)
            .await;
        if let (Some(audit), DbResponse::Error { fault }) = (&self.audit, &response) {
            let (code, _) = crate::db_handler::db_fault_parts(fault);
            drop(enqueue_refused_read_audit(
                &self.cancel_refusal_audit,
                audit,
                session,
                "fetch_next",
                (&scope.0, &scope.1, &scope.2),
                &code,
            ));
        }
        response
    }

    /// Refusal scope is captured from the original registry lookup, before any
    /// authorization/table decision can close and remove this cursor.
    async fn fetch_next_inner(
        &self,
        session: &Session,
        cursor_id: CursorId,
        page_size: Option<u32>,
        scope: &mut (String, String, String),
    ) -> DbResponse {
        let max_page_size = self.cursor_limits.max_cursor_page_size;
        if let Some(requested) = page_size {
            // CR-A3: validate an explicit page_size BEFORE the registry
            // lookup — it doesn't need the cursor, and this avoids a wasted
            // registry hit (and, critically, avoids ever running the
            // has_more == 0 >= 0 → true infinite-loop computation below) for
            // a malformed request. A bad page_size on one FetchNext call
            // must not corrupt or close the cursor — it isn't looked up at
            // all here, so it stays untouched.
            if requested == 0 || requested > max_page_size {
                return error_response(&BatchError::InvalidPageSize {
                    page_size: requested,
                    max: max_page_size,
                });
            }
        }

        // F-20 (#813): `get_owned_for_fetch`, not `get_owned` — marks the
        // cursor "in flight" for the reaper's `sweep_and_reap` for as long as
        // `_fetch_lease` stays in scope (the rest of this function's body,
        // across every early `return` below), closing the residual gap
        // documented on `CursorRegistry::sweep_and_reap` between "cursor
        // looked up" and "state() lock actually acquired".
        let (cursor, _fetch_lease) = match self
            .cursor_registry
            .get_owned_for_fetch(cursor_id.0, &session.session_id)
        {
            Ok(pair) => pair,
            Err(e) => return cursor_registry_error_response(cursor_id, e),
        };
        // Retain scope from the successful original lookup; a later refusal
        // may remove the cursor before the wrapper emits its audit event.
        *scope = (
            cursor.db().to_owned(),
            cursor.repo().to_owned(),
            cursor
                .activity()
                .map(|meta| meta.table.clone())
                .unwrap_or_default(),
        );

        // CR-B3: resolve the effective page size now that the cursor is
        // known — `None` falls back to the stored `CreateCursor`-time
        // default. Validate the resolved value again (defense-in-depth):
        // the default was already validated once at `CreateCursor` time via
        // CR-A3, so this should always pass in practice, but a stored value
        // is never silently trusted. A failure here is a normal
        // `InvalidPageSize` rejection — same shape as the `Some(n)` case
        // above — and must NOT mutate/close the cursor (the "a bad
        // page_size on one call must not corrupt the cursor" invariant
        // CR-A3 already established): the lookup above only cloned an
        // `Arc<Cursor>`, it did not touch registry/cursor state, so simply
        // returning here leaves everything untouched.
        let effective_page_size = page_size.unwrap_or_else(|| cursor.default_page_size());
        if effective_page_size == 0 || effective_page_size > max_page_size {
            return error_response(&BatchError::InvalidPageSize {
                page_size: effective_page_size,
                max: max_page_size,
            });
        }

        // Test-only pause lets a close win after this lookup but before state lock acquisition.
        #[cfg(test)]
        self.fetch_before_state_lock_pause().await;
        let mut state = cursor.state().lock().await;
        if cursor.is_terminal() || state.exhausted {
            drop(state);
            return crate::db_handler::db_error_response(
                "cursor_not_found",
                format!(
                    "cursor {} is already exhausted (no more pages) and has been closed",
                    cursor_id
                ),
            );
        }

        let table_name = state.query.from.table.clone();

        // N-9 (CR-D5, #786): authorize BEFORE resolving the repo, matching
        // `create_cursor`'s order (`authorize_cursor_read` then
        // `resolve_repo`) — this used to be the other way around here, a
        // gratuitous asymmetry between the two handlers with no behavior
        // difference (the session already owns the cursor by the time
        // `fetch_next` runs, so `resolve_repo`'s error path leaked no
        // additional information either order), but nothing stops a future
        // change from making the ORDER matter, so keeping the two handlers
        // consistent is worth the pure reshuffle.
        //
        // W-6 (#790) + read-refusal parity: a CLOSED table answers the same
        // typed `unknown_table` an absent one does, never `access_denied`,
        // which would tell the caller the table exists. A dropped database
        // takes its table ACLs with it and ends at `resolve_repo` below
        // (`unknown_db`).
        //
        // Re-authorize on every FetchNext, not just at CreateCursor time: a
        // pinned snapshot only bounds WHAT DATA a cursor can see, not
        // whether the actor SHOULD still be allowed to see it — a
        // permission revoked mid-scroll (between CreateCursor and a later
        // FetchNext) must close the read here, same class of gap as the
        // CreateCursor check above. Cheap: no I/O beyond the existing
        // `resource_meta` catalog reads every other authorize call already
        // does.
        let actor = session_actor(session);
        if let Err(e) =
            authorize_cursor_read(&self.db, &actor, cursor.db(), cursor.repo(), &table_name).await
        {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            if error_code(&e) == "unknown_table" {
                return table_unavailable_response();
            }
            return error_response(&e);
        }

        // Availability BEFORE any gate that can differ: resolve the parents
        // (typed `unknown_db`/`unknown_repo`) and require the table to still
        // be configured. An ABSENT table therefore answers the SAME fixed
        // refusal a CLOSED table answered at the ACL above, in the same
        // availability phase and before the quarantine probe can distinguish
        // them.
        let repo = match resolve_repo(&self.db, cursor.db(), cursor.repo()) {
            Ok(repo) => repo,
            Err(parent) => return error_response(&parent),
        };
        // A replaced repository has another dictionary: the cursor ends here,
        // before anything of the replacement can be read.
        if cursor
            .dictionary()
            .is_some_and(|bound| !dictionary_is(&repo, bound))
        {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return error_response(&dictionary_mismatch(cursor.repo()));
        }
        let Some(authorized_config) = repo.table_config(&table_name) else {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return table_unavailable_response();
        };
        let Some(authorized_registration) = repo.table_registration(&table_name) else {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return table_unavailable_response();
        };
        if !repo.has_table(&table_name) {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return table_unavailable_response();
        }
        // The cursor's table was dropped or renamed and another took the name:
        // the same refusal as for a name that holds none.
        if !cursor.is_on_table(authorized_config.store_id, &authorized_registration) {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return table_unavailable_response();
        }

        // S5c-X PR8b: a cursor created BEFORE its repo was quarantined must
        // fail closed on the next fetch — the quarantine is re-probed on
        // every page. This is a read-refusal, so the closest existing
        // convention is the access-denied path above: the cursor is removed
        // (closed) before returning the error.
        if let Some(e) = quarantine_cursor_error(&self.db, cursor.db(), cursor.repo()) {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return error_response(&e);
        }

        // F-1 (#792): `ShamirDb::get_table`, not `RepoInstance::get_table` —
        // see `create_cursor`'s matching call site for why (registry
        // injection). `state.mode` is pinned once at `create_cursor` and
        // never re-derived here, so this fix isn't exercised by the schema
        // gate itself on THIS path today, but keeping both handlers
        // consistent avoids reintroducing the same silent-`None`-registry
        // gap for any future `fetch_next` logic that needs it.
        let table = match self
            .db
            .get_table(cursor.db(), cursor.repo(), &table_name)
            .await
        {
            Ok(t) => t,
            // A table that vanished between the configured-table check and
            // this lookup is a terminal table miss: answer the SAME fixed
            // refusal and retire the cursor (like the revoked-Read path
            // above). A vanished PARENT keeps its typed `unknown_db`/
            // `unknown_repo` and is not a table miss.
            Err(e) => {
                let wrapped = wrap_table_lookup_err(&self.db, cursor.db(), cursor.repo(), e);
                if error_code(&wrapped) == "unknown_table" {
                    self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                        .await;
                    drop(state);
                    return table_unavailable_response();
                }
                return error_response(&wrapped);
            }
        };

        // Test-only pause after identity/table acquisition, before the registry re-check.
        #[cfg(test)]
        self.fetch_identity_pause().await;
        let repo = match resolve_repo(&self.db, cursor.db(), cursor.repo()) {
            Ok(repo) => repo,
            Err(_) => {
                self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                    .await;
                drop(state);
                return table_unavailable_response();
            }
        };
        // `get_table` resolved by name: the dictionary must still be the same.
        if cursor
            .dictionary()
            .is_some_and(|bound| !dictionary_is(&repo, bound))
        {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return error_response(&dictionary_mismatch(cursor.repo()));
        }
        let Some(current_config) = repo.table_config(&table_name) else {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return table_unavailable_response();
        };
        let Some(current_registration) = repo.table_registration(&table_name) else {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return table_unavailable_response();
        };
        if current_config.store_id != authorized_config.store_id
            || !authorized_registration.same_registration(&current_registration)
        {
            self.remove_cursor_identity_locked(cursor_id.0, &cursor)
                .await;
            drop(state);
            return error_response(&BatchError::query_coded(
                "",
                "access_denied",
                "the authorized table registration changed during the request",
            ));
        }

        let empty_refs: TMap<shamir_query_types::read::OpSlot, QueryResult> = new_map();
        let ctx = match build_filter_context(&table, &empty_refs).await {
            Ok(c) => c,
            Err(e) => return error_response(&e),
        };
        let interner = match table.info_store_read_view().interner_read_view().await {
            Ok(i) => i,
            Err(e) => {
                return error_response(&BatchError::query_coded("", "internal", e.to_string()))
            }
        };

        let base_query = state.query.clone();

        // CR-A4 (#764): `state.mode` was pinned once at `create_cursor`
        // time and never re-derived here — see `PaginationMode`'s doc
        // comment for why flip-flopping bookmark kinds mid-scroll is
        // unsafe. `Keyset` additionally requires a `seek_key` to seek
        // from; a `Keyset`-mode cursor with `seek_key == None` (e.g. the
        // ORDER BY field was absent from a page's projection, OR — W-2/W-3
        // (#789) — the last row's ORDER BY value was a `Dec`/`Big` value
        // with no `FilterValue` equivalent, or a `Bin`/`List` value that
        // converts fine but has no `compare_values` arm to ever match
        // against, see `safe_seek_key`) falls back to the row-count
        // bookmark for THIS call only, matching the pre-CR-A4 "can't build
        // a seek from this page" safety net.
        //
        // CR-D1 (#782, release blocker): there is now a SECOND, narrower
        // reason a Keyset-mode cursor ends up on the offset bookmark for a
        // call: `fetch_keyset_page` returning
        // `KeysetOutcome::StuckAtCeiling` (a tie run at the ORDER BY
        // boundary genuinely exceeds `max_cursor_page_size` — see that
        // type's doc comment for the exact livelock this avoids). Unlike
        // CR-A4's per-page "no seek_key, fall back for THIS call only"
        // case above, this fallback is PERMANENT for the cursor's REST OF
        // LIFETIME: `state.mode` itself flips to `PaginationMode::Offset`
        // below, so every FUTURE `FetchNext` goes straight through the
        // offset branch without re-detecting the stuck condition. This is
        // safe specifically because `state.offset` has been maintained in
        // parallel on the Keyset branch all along (see `new_offset`
        // below, both here and in the ordinary Keyset arm) — it already
        // holds the exact count of rows returned to the client so far
        // regardless of which mode produced them, so resuming a plain
        // `LimitOffset { offset: state.offset, .. }` scan from here
        // continues at exactly the right position: every row at or before
        // `state.offset` in the pinned snapshot's stable full-scan order
        // was already handed out (this call or an earlier one), and
        // nothing after it has been. This does NOT contradict CR-A4's "a
        // cursor's mode never flip-flops mid-scroll" invariant, which is
        // about never flipping OPPORTUNISTICALLY/repeatedly per page — this
        // is a ONE-TIME, detected-failure-condition transition, driven by a
        // bookmark that was correct under either coordinate system the
        // whole time.
        //
        // CR-B2: reserve an upfront, pessimistic slice of the RI-15 budget
        // BEFORE running the pinned-version read below (any arm) — bounds
        // execution-time memory for this page, not just write-path
        // residency. `None` when there's no natural upfront estimate
        // (unbounded budget or inactive per-page cap); `enforce_page_budget`
        // falls back to its post-hoc-only acquire in that case.
        let Ok(budget_guard) = reserve_page_budget_upfront(self, session).await else {
            return server_busy_response();
        };

        let (
            page,
            new_seek_key,
            new_tie_skip,
            has_more,
            new_offset,
            force_offset_mode,
            new_after_id,
        );
        match (state.mode, state.seek_key.clone()) {
            (PaginationMode::IndexSeek, seek_key_opt) => {
                // F-53b Step 4 (#880): reach `TableManager::read_as_of`'s
                // AsOf-aware sorted-index seek arm (`read_as_of_keyset_seek`,
                // F-53b Step 2/#878) directly via `Pagination::after_with_id`
                // — no boundary filter, no `where` at all (the eligibility
                // probe already proved the caller's original query has none;
                // see `probe_index_seek_eligible`'s doc comment).
                //
                // CR-B4-style peek: request ONE more row than
                // `effective_page_size` so the true end-of-data can be told
                // apart from an exact multiple of `effective_page_size` —
                // `read_as_of_keyset_seek`/`read_keyset_seek` both fetch
                // EXACTLY `limit` rows (bounded only by data availability),
                // they do not bake in a peek row themselves, so this call
                // site must apply the same +1 convention every other page
                // helper in this file (`fetch_keyset_page`,
                // `fetch_offset_page`) already uses.
                let internal_limit = (effective_page_size as u64).saturating_add(1);
                let mut q = base_query.clone();
                // A value the index cannot seek from (a list, a map, NaN)
                // is left out: the engine refuses it as a key, while an empty
                // key misses the seek arm and lands in the offset fallback.
                q.pagination = Pagination::after_with_id(
                    seek_key_opt
                        .map(|v| dval_from_query_value(&v, None))
                        .filter(is_seek_scalar)
                        .into_iter()
                        .collect(),
                    Some(internal_limit),
                    state.after_id,
                );
                q.temporal = Temporal::AsOf {
                    at: At::Version(cursor.pinned_version()),
                };
                let result = match table.read_with_encoding(&q, &ctx, Default::default()).await {
                    Ok(r) => r,
                    Err(e) => {
                        drop(state);
                        return error_response(&wrap_engine_err(e));
                    }
                };

                let took_seek_arm = result
                    .stats
                    .as_ref()
                    .and_then(|s| s.index_used.as_deref())
                    .is_some_and(|l| l.ends_with("_asof_keyset"));

                if took_seek_arm {
                    // Normal path: peek-row trim, advance the bookmark from
                    // the (now client-visible-sized) tail, and keep
                    // `state.offset` moving in parallel — the CR-D1
                    // precondition the fallback arm below depends on (every
                    // `FetchNext`, on ANY mode, keeps `offset` reflecting the
                    // true cumulative row count so far).
                    let mut result = result;
                    let returned_more = result.records.len() as u64 > effective_page_size as u64;
                    if returned_more {
                        result.records.truncate(effective_page_size as usize);
                        if let Some(stats) = result.stats.as_mut() {
                            stats.records_returned = result.records.len() as u64;
                        }
                    }
                    new_offset = state.offset + result.records.len() as u64;
                    new_after_id = if returned_more {
                        result.records.last().and_then(row_record_id)
                    } else {
                        None
                    };
                    new_seek_key = if returned_more {
                        result
                            .records
                            .last()
                            .and_then(|r| order_by_field_value(&base_query, r, &interner))
                    } else {
                        None
                    };
                    page = result;
                    has_more = returned_more;
                    new_tie_skip = 0;
                    force_offset_mode = false;
                } else {
                    // MANDATORY one-time fallback (design memo §1.4 / §2.3):
                    // mirrors CR-D1's `StuckAtCeiling -> Offset` handling
                    // exactly — re-run THIS SAME call via
                    // `fetch_offset_page(state.offset, ..)` so the caller
                    // still gets a CORRECT page back (not a silent repeat of
                    // an earlier page — see the design memo §1.4 for the
                    // concretely-proven hazard a naive always-`After` scheme
                    // would hit here), and defer the `state.mode` commit to
                    // `Offset` until AFTER this page clears the budget gate
                    // below (same ordering CR-D1 already documents).
                    let offset_outcome = match fetch_offset_page(
                        &table,
                        &ctx,
                        &base_query,
                        state.offset,
                        effective_page_size,
                        cursor.pinned_version(),
                        None,
                    )
                    .await
                    {
                        Ok(o) => o,
                        Err(e) => {
                            drop(state);
                            return error_response(&e);
                        }
                    };
                    new_offset = offset_outcome.new_offset;
                    page = offset_outcome.result;
                    has_more = offset_outcome.has_more;
                    new_seek_key = None;
                    new_tie_skip = 0;
                    new_after_id = None;
                    force_offset_mode = true;
                }
            }
            (PaginationMode::Keyset, Some(seek_key)) => {
                let outcome = match fetch_keyset_page(
                    &table,
                    &ctx,
                    &base_query,
                    &seek_key,
                    state.tie_skip,
                    effective_page_size,
                    cursor.pinned_version(),
                    max_page_size,
                    &interner,
                )
                .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        drop(state);
                        return error_response(&e);
                    }
                };
                match outcome {
                    KeysetOutcome::Page(outcome) => {
                        new_offset = state.offset + outcome.result.records.len() as u64;
                        page = outcome.result;
                        new_seek_key = outcome.next_seek_key;
                        new_tie_skip = outcome.next_tie_skip;
                        has_more = outcome.has_more;
                        force_offset_mode = false;
                        new_after_id = None;
                    }
                    KeysetOutcome::StuckAtCeiling => {
                        // CR-D1: permanently switch coordinate systems and
                        // re-run THIS SAME call via the offset bookmark —
                        // the caller must still get a real page back, not
                        // an error or an empty response, for the call that
                        // TRIGGERED the fallback.
                        let offset_outcome = match fetch_offset_page(
                            &table,
                            &ctx,
                            &base_query,
                            state.offset,
                            effective_page_size,
                            cursor.pinned_version(),
                            None,
                        )
                        .await
                        {
                            Ok(o) => o,
                            Err(e) => {
                                drop(state);
                                return error_response(&e);
                            }
                        };
                        new_offset = offset_outcome.new_offset;
                        page = offset_outcome.result;
                        has_more = offset_outcome.has_more;
                        new_seek_key = None;
                        new_tie_skip = 0;
                        force_offset_mode = true;
                        new_after_id = None;
                    }
                }
            }
            _ => {
                let resumes = resumes_by_id(&base_query);
                let outcome = match fetch_offset_page(
                    &table,
                    &ctx,
                    &base_query,
                    state.offset,
                    effective_page_size,
                    cursor.pinned_version(),
                    state.after_id.filter(|_| resumes),
                )
                .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        drop(state);
                        return error_response(&e);
                    }
                };
                new_offset = outcome.new_offset;
                new_after_id = outcome
                    .result
                    .records
                    .last()
                    .filter(|_| resumes && outcome.has_more)
                    .and_then(row_record_id);
                page = outcome.result;
                has_more = outcome.has_more;
                new_seek_key = None;
                new_tie_skip = 0;
                force_offset_mode = false;
            }
        }

        // CR-D4 (#785, N-4): build the FULL `DbResponse` now — `cursor_id`
        // (function parameter) and `has_more` are both already known at this
        // point. The only later branch that replaces it is the lost
        // terminal-removal race below (it answers `cursor_not_found` and
        // discards any stashed page), so this value is the final response
        // once it clears the budget gate below and wins that removal.
        let response = DbResponse::CursorPage {
            cursor_id,
            page: Box::new(page),
            has_more,
        };

        // CR-A5 (+ CR-B2, CR-D4): gate the FULL response BEFORE mutating the
        // cursor's bookmark state (seek_key/offset/exhausted/mode) or
        // removing it from the registry on exhaustion — a rejected page must
        // leave the cursor exactly as it was before this call, so the client
        // can retry `FetchNext` (e.g. with a smaller `page_size`) against an
        // untouched bookmark instead of one that silently advanced past
        // records it never received. This also protects CR-D1's mode flip
        // below: a page that gets rejected here must NOT have already
        // committed the cursor to `Offset` mode — the client retrying with a
        // smaller `page_size` should still see the same Keyset-mode stuck
        // condition (and get another chance at a real fallback page), not
        // an already-flipped cursor whose triggering page was thrown away.
        // `budget_guard` (reserved upfront, before the read above) is
        // shrunk to the actual size here rather than acquired fresh.
        let bytes = match enforce_page_budget(self, session, &response, budget_guard).await {
            Ok(bytes) => bytes,
            Err(e) => {
                drop(state);
                return error_response(&e);
            }
        };

        // The test-only seam parks the fetch after page construction and budget
        // enforcement, immediately before terminal arbitration.
        #[cfg(test)]
        self.fetch_before_publish_pause().await;
        // Final-page tests can pause here while explicit close or replacement
        // claims/removes the cursor; no terminal claim has been made yet.
        #[cfg(test)]
        if !has_more {
            self.cursor_registry.pause_before_remove(cursor_id.0).await;
        }
        let _arbitration = cursor.terminal_arbitration().lock().await;
        if cursor.is_terminal() {
            drop(_arbitration);
            drop(state);
            return error_response(&BatchError::CursorNotFound { cursor_id });
        }
        if !has_more {
            // A final-page fetch is itself a terminal transition. Claim under
            // the same gate as explicit close, then remove before publishing.
            // The state mutex remains held while waiting for publication
            // arbitration; explicit closes claim before taking that mutex.
            let won = cursor.begin_terminal_close();
            if !won {
                drop(_arbitration);
                drop(state);
                return error_response(&BatchError::CursorNotFound { cursor_id });
            }
            #[cfg(test)]
            cursor.note_terminal_cleanup_attempt();
            let removed = self
                .cursor_registry
                .remove_identity(cursor_id.0, &cursor)
                .is_some();
            if !removed {
                drop(_arbitration);
                drop(state);
                return error_response(&BatchError::CursorNotFound { cursor_id });
            }
        }

        // Commit the bookmark only after terminal arbitration wins. The bytes
        // remain local until this point, so losing pages cannot leak a stash.
        state.seek_key = new_seek_key;
        state.tie_skip = new_tie_skip;
        state.offset = new_offset;
        state.exhausted = !has_more;
        state.after_id = new_after_id;
        if force_offset_mode {
            state.mode = PaginationMode::Offset;
        }
        if let Some(bytes) = bytes {
            stash_serialized_response(bytes);
        }
        drop(state);
        drop(_arbitration);
        cursor.bump_activity();
        response
    }

    /// FG-5b CANCEL — idempotent close. Canceling an unknown/already-closed
    /// cursor is NOT an error (CURSORS.md) — reply `CursorClosed` either way.
    pub(in crate::engine::db_handler) async fn cancel_cursor(
        &self,
        session: &Session,
        cursor_id: CursorId,
    ) -> DbResponse {
        // Only remove when it's actually ours; a cross-session cancel
        // attempt is silently treated the same as "already closed" (no
        // information leak about another session's cursor existing).
        if let Ok(cursor) = self
            .cursor_registry
            .get_owned(cursor_id.0, &session.session_id)
        {
            self.remove_cursor_identity(cursor_id.0, &cursor).await;
        }
        DbResponse::CursorClosed { cursor_id }
    }
}

pub(super) fn cursor_registry_error_response(
    cursor_id: CursorId,
    e: CursorRegistryError,
) -> DbResponse {
    match e {
        CursorRegistryError::CursorExpired => {
            error_response(&BatchError::CursorExpired { cursor_id })
        }
        CursorRegistryError::CursorNotFound | CursorRegistryError::CursorOwnershipMismatch => {
            error_response(&BatchError::CursorNotFound { cursor_id })
        }
        CursorRegistryError::CursorLimitExceeded { limit } => {
            error_response(&BatchError::CursorLimitExceeded { limit })
        }
        // R4b-1: the id is already held by a live cursor. Stable,
        // machine-readable code; the message carries no private data
        // (no filter values, credentials or token material).
        CursorRegistryError::CursorIdAlreadyOpen => {
            crate::db_handler::db_error_response("cursor_id_conflict", "cursor id already open")
        }
    }
}
