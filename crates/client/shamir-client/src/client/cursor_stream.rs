//! FG-5c — idiomatic [`futures::Stream`] wrapper over the server-side
//! cursor wire protocol (FG-5a/FG-5b).
//!
//! [`Client::stream_cursor`](crate::Client::stream_cursor) opens a cursor
//! and returns a [`CursorStream`] that yields one [`QueryRecord`] at a time,
//! internally issuing `FetchNext` calls as the consumer polls — results no
//! longer need to materialize as one big `Vec` on the CLIENT side either
//! (mirroring FG-5b's server-side fix for the same underlying problem).
//!
//! Rows arrive keyed by names (`QueryRecord::Direct`).
//! [`Client::open_cursor_named`](crate::Client::open_cursor_named) also takes
//! the query by name and supplies the scope fence itself.
//!
//! # Cleanup — no network call in `Drop`
//!
//! Unlike [`SubscriptionHandle`](crate::subscription::SubscriptionHandle),
//! there is no client-side registry entry to clean up locally when a
//! `CursorStream` is dropped — the only thing that would help the server
//! reclaim the cursor early is a network round-trip (`CancelCursor`), and
//! `Drop` cannot run one: `Client` is `!Clone`, and a fire-and-forget
//! `tokio::spawn` at drop time would need an ambient Tokio runtime (no
//! guarantee one exists) with no error-reporting path if it failed. So
//! `CursorStream` does **not** implement `Drop` for network cleanup:
//!
//! - Draining the stream to completion (`has_more == false` on the last
//!   page) needs no explicit close — the server already auto-closes an
//!   exhausted cursor (FG-5b: `fetch_next` removes it from the registry on
//!   the last page).
//! - Calling [`CursorStream::close`] sends `CancelCursor` deterministically
//!   for early, intentional release — including while the opening
//!   `CreateCursor` is still in flight (the opening is awaited to its reply
//!   first; see `close`).
//! - Dropping the stream early WITHOUT calling `close()` leaves the cursor
//!   open server-side until the idle-timeout reaper reclaims it (FG-5b
//!   default: 60s) — the SAME backstop-for-abandoned-resources philosophy
//!   FG-5b's own design already documents, not an afterthought here either.

use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use futures::stream::{self, Stream};

use shamir_query_types::read::{QueryRecord, QueryResult, ReadQuery, ScopeTable};
use shamir_query_types::wire::{CursorId, DbResponse};

use crate::builder::cursor::{
    cancel_cursor, check_cursor_query, create_cursor_with_version, fetch_next,
};
use crate::interner_cache::naming::{Absent, ReadNaming, SlotPlan};
use crate::{Client, ClientError};

/// Evolving state driving the `unfold`-based inner stream.
///
/// `Buffered` holds the current page's not-yet-yielded records plus whether
/// another `FetchNext` should be attempted once the buffer drains.
/// `Exhausted` is the terminal state — once reached, `unfold` returns `None`
/// forever after (no further network calls, no panics on re-poll).
///
/// The opening `CreateCursor` is NOT part of this state machine: it lives in
/// its own future on [`CursorStream`] so that a consumer abandoning a poll
/// mid-opening (the future is dropped, and with `stream::unfold` the state
/// inside it would be lost too) cannot orphan an in-flight create — `close()`
/// can still await that very future and cancel what the server created.
enum State<'a> {
    Buffered {
        client: &'a Client,
        db: String,
        naming: Arc<ReadNaming>,
        cursor_id: CursorId,
        page_size: u32,
        remaining: std::vec::IntoIter<QueryRecord>,
        has_more: bool,
    },
    Exhausted,
}

/// CR-C1 (R-11): best-effort `CancelCursor` fired right before a
/// mid-pagination `FetchNext` failure collapses the stream to
/// `State::Exhausted`. Without this, a server cursor whose `FetchNext` failed
/// (a wire error, or an unexpected response variant) stays pinned — the MVCC
/// snapshot it holds is only reclaimed once the idle-timeout reaper sweeps it
/// (up to `idle_timeout_secs`, FG-5b default 60s) — rather than being
/// released immediately, the same way an explicit [`CursorStream::close`]
/// would release it. `cursor_page_too_large` is recoverable: it leaves the
/// same empty buffered state active so the caller can retry with a smaller
/// page size.
///
/// Deliberately swallows any error from the cancel round-trip itself (log
/// only, never propagated) — the ORIGINAL error is what the caller asked
/// for and must not be masked/replaced by a secondary cleanup failure, same
/// "don't lose the real error" principle the module doc comment and R-10
/// (the TS SDK's analogous fix) both apply. Does not block the stream on a
/// slow cancel any longer than the single round-trip itself; there is no
/// separate "don't wait" mechanism here since `step` (and therefore the
/// whole stream) is already `await`-driven end to end — the caller only
/// waits as long as it already does for any other in-flight request.
async fn best_effort_cancel(client: &Client, cursor_id: CursorId) {
    let req = cancel_cursor(cursor_id);
    if let Err(e) = client.roundtrip(&req).await {
        tracing::debug!(
            ?e,
            cursor_id = cursor_id.0,
            "CursorStream: best-effort CancelCursor after a mid-pagination error failed \
             (the cursor will still be reclaimed by the idle-timeout reaper)"
        );
    }
}

/// The size of the next page: the one set on the stream, else the opening one.
fn asked_size(resized: &AtomicU32, page_size: u32) -> u32 {
    match resized.load(Ordering::Relaxed) {
        0 => page_size,
        set => set,
    }
}

/// The opening half of the stream: send `CreateCursor`, name the first page,
/// and hand back the buffered state it produced.
///
/// `Err` means the opening failed and the stream must yield that error once
/// and end; the server cursor (when one was created before the failure, e.g.
/// a page-naming failure) has already been canceled best-effort.
async fn open_and_name<'a>(
    client: &'a Client,
    db: String,
    query: Box<ReadQuery>,
    page_size: u32,
    scopes: Vec<ScopeTable>,
    cursor_cell: Arc<OnceLock<CursorId>>,
    resized: Arc<AtomicU32>,
) -> Result<State<'a>, ClientError> {
    check_cursor_query(&query).map_err(|error| ClientError::not_sent(error.to_string()))?;
    // The caller supplies the §B.6 scope fence (the client has no
    // independent incarnation source — owner decision pending); the builder
    // derives the wire scopes from the fence's first (repo, incarnation)
    // pair.
    let Some(fence) = scopes.first() else {
        return Err(ClientError::not_sent(
            "scope fence must name at least one repo",
        ));
    };
    let Ok(incarnation) = <[u8; 16]>::try_from(fence.incarnation.as_slice()) else {
        return Err(ClientError::not_sent(
            "scope fence incarnation must be 16 bytes",
        ));
    };
    let plan = SlotPlan::read(&query, &[])?;
    let naming = Arc::new(ReadNaming {
        plan,
        absent: Absent::default(),
        pinned: vec![(fence.repo.clone(), incarnation)],
    });
    let repo = fence.repo.clone();
    let asked = asked_size(&resized, page_size);
    // The negotiated major rides on the request, never a constant.
    let req = create_cursor_with_version(
        u32::from(client.server_query_version()),
        db.as_str(),
        *query,
        asked,
        &repo,
        incarnation,
    );
    match client.roundtrip(&req).await {
        Ok(DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        }) => {
            let _ = cursor_cell.set(cursor_id);
            let page = match client.name_page(&db, &naming, &page).await {
                Ok(page) => page,
                Err(e) => {
                    best_effort_cancel(client, cursor_id).await;
                    return Err(e);
                }
            };
            Ok(State::Buffered {
                client,
                db,
                naming,
                cursor_id,
                page_size,
                remaining: page.records.into_iter(),
                has_more,
            })
        }
        Ok(other) => Err(ClientError::Protocol(format!(
            "expected CursorPage, got {other:?}"
        ))),
        Err(e) => Err(e),
    }
}

/// One step of the `unfold` state machine: `Some((item, next_state))` to
/// yield `item` and continue, or `None` to end the stream.
///
/// Loops (rather than recursing) over empty-but-`has_more` pages — a
/// pathological but legal server response shape (e.g. a page whose rows
/// were all filtered client-invisible) — until either a record is found or
/// the cursor genuinely exhausts.
///
/// On wire-level errors other than `cursor_page_too_large` (`ClientError`
/// from `roundtrip`, or an unexpected `DbResponse` variant) the step yields
/// `Err(..)` as the stream's next (and final) item; the state collapses to
/// `Exhausted` so the stream ends cleanly afterward instead of retrying or
/// panicking. `cursor_page_too_large` yields its error but keeps the empty
/// buffered state so a caller can lower the page size and retry.
async fn step<'a>(
    mut state: State<'a>,
    resized: &AtomicU32,
) -> Option<(Result<QueryRecord, ClientError>, State<'a>)> {
    loop {
        let State::Buffered {
            client,
            db,
            naming,
            cursor_id,
            page_size,
            mut remaining,
            has_more,
        } = state
        else {
            return None;
        };
        if let Some(rec) = remaining.next() {
            state = State::Buffered {
                client,
                db,
                naming,
                cursor_id,
                page_size,
                remaining,
                has_more,
            };
            return Some((Ok(rec), state));
        }
        if !has_more {
            return None;
        }
        let req = fetch_next(cursor_id, Some(asked_size(resized, page_size)));
        state = match client.roundtrip(&req).await {
            Ok(DbResponse::CursorPage { page, has_more, .. }) => {
                let page = match client.name_page(&db, &naming, &page).await {
                    Ok(page) => page,
                    Err(e) => {
                        best_effort_cancel(client, cursor_id).await;
                        return Some((Err(e), State::Exhausted));
                    }
                };
                State::Buffered {
                    client,
                    db,
                    naming,
                    cursor_id,
                    page_size,
                    remaining: page.records.into_iter(),
                    has_more,
                }
            }
            Ok(other) => {
                best_effort_cancel(client, cursor_id).await;
                return Some((
                    Err(ClientError::Protocol(format!(
                        "expected CursorPage, got {other:?}"
                    ))),
                    State::Exhausted,
                ));
            }
            Err(e)
                if matches!(
                    &e,
                    ClientError::Db { code, .. } if code == "cursor_page_too_large"
                ) =>
            {
                // The server refused this page size without advancing the
                // cursor. Keep the same empty buffer and cursor so the caller
                // can set a smaller page size and retry without skipping rows.
                return Some((
                    Err(e),
                    State::Buffered {
                        client,
                        db,
                        naming,
                        cursor_id,
                        page_size,
                        remaining,
                        has_more,
                    },
                ));
            }
            Err(e) => {
                best_effort_cancel(client, cursor_id).await;
                return Some((Err(e), State::Exhausted));
            }
        };
    }
}

/// A [`Stream`] of [`QueryRecord`]s backed by a server-side cursor
/// (FG-5a/FG-5b), obtained via
/// [`Client::stream_cursor`](crate::Client::stream_cursor).
///
/// Yields records one at a time, issuing `FetchNext` internally as the
/// buffer of the current page drains. See the module doc comment for the
/// cleanup contract (`close()` vs. bare `drop`).
///
/// The inner stream is boxed (`Pin<Box<dyn Stream<...> + 'a>>`) purely so
/// this type can carry `close()` as an inherent method alongside `Stream` —
/// `impl Stream<Item=...>` returned from a function is otherwise opaque
/// with no room for extra methods. Boxing one stream per cursor is a
/// negligible cost.
/// The in-flight `CreateCursor` half, boxed so it can live on the struct.
type Opening<'a> = Pin<Box<dyn Future<Output = Result<State<'a>, ClientError>> + 'a>>;

pub struct CursorStream<'a> {
    client: &'a Client,
    /// Set the moment `CreateCursor` succeeds, even for an empty page.
    /// `close()` needs the id, but the in-flight opening lives in its own
    /// future (see `opening`), so it is mirrored out here via a shared cell.
    /// `None` until the first page has been fetched (a `close()` before any
    /// poll is then a no-op — nothing to cancel).
    cursor_id: Arc<OnceLock<CursorId>>,
    /// Set on the first poll — i.e. the `CreateCursor` has been STARTED
    /// (though it may still be in flight). `close()` uses this to
    /// distinguish "never opened anything" (a true no-op) from "opening is
    /// under way" (it must await the reply before it can cancel what the
    /// server created).
    started: AtomicBool,
    /// The page size set after opening; `0` while there is none.
    resized: Arc<AtomicU32>,
    /// The `CreateCursor` half, held OUTSIDE the inner stream so it
    /// survives a consumer dropping its poll future mid-opening. `None`
    /// once the opening has completed (successfully or not). The future
    /// itself does no work until first polled, so creation stays as lazy
    /// as it ever was.
    opening: Option<Opening<'a>>,
    /// Set when the opening FAILED and that failure was already surfaced to
    /// the consumer through `poll_next` — the original error cannot be kept
    /// (it was moved into the yielded item), so a TYPED reconstruction of it
    /// is persisted instead (`RequestTimeout(duration, outcome)` or
    /// `ConnectionClosed(cause, outcome)`; errors that say plainly what
    /// happened map to `None`). `close()` must re-report it: returning
    /// `Ok(())` would confirm a release that never happened, while the
    /// server may still hold a cursor this client never canceled.
    failed_opening: Option<ClientError>,
    inner: Pin<Box<dyn Stream<Item = Result<QueryRecord, ClientError>> + 'a>>,
}

impl<'a> CursorStream<'a> {
    pub(crate) fn new(
        client: &'a Client,
        db: &str,
        query: ReadQuery,
        page_size: u32,
        scopes: Vec<ScopeTable>,
    ) -> Self {
        let cursor_id = Arc::new(OnceLock::new());
        let started = AtomicBool::new(false);
        let resized = Arc::new(AtomicU32::new(0));
        let opening = Box::pin(open_and_name(
            client,
            db.to_string(),
            Box::new(query),
            page_size,
            scopes,
            cursor_id.clone(),
            resized.clone(),
        ));

        Self {
            client,
            cursor_id,
            started,
            resized,
            opening: Some(opening),
            failed_opening: None,
            inner: Box::pin(stream::empty()),
        }
    }

    /// A stream over an already opened cursor, naming its first page.
    pub(crate) async fn resumed(
        client: &'a Client,
        db: &str,
        naming: Arc<ReadNaming>,
        page_size: u32,
        cursor_id: CursorId,
        page: QueryResult,
        has_more: bool,
    ) -> Result<CursorStream<'a>, ClientError> {
        let page = match client.name_page(db, &naming, &page).await {
            Ok(page) => page,
            Err(e) => {
                best_effort_cancel(client, cursor_id).await;
                return Err(e);
            }
        };
        let state = State::Buffered {
            client,
            db: db.to_string(),
            naming,
            cursor_id,
            page_size,
            remaining: page.records.into_iter(),
            has_more,
        };
        Ok(Self::from_state(
            client,
            Arc::new(OnceLock::from(cursor_id)),
            state,
        ))
    }

    fn from_state(
        client: &'a Client,
        cursor_id: Arc<OnceLock<CursorId>>,
        initial: State<'a>,
    ) -> Self {
        let started = AtomicBool::new(true);
        let resized = Arc::new(AtomicU32::new(0));
        let resized_for_stream = resized.clone();
        let inner = stream::unfold(initial, move |state| {
            let resized = resized_for_stream.clone();
            async move { step(state, &resized).await }
        });

        Self {
            client,
            cursor_id,
            started,
            resized,
            opening: None,
            failed_opening: None,
            inner: Box::pin(inner),
        }
    }

    /// Drive the opening future to completion, if it has started.
    ///
    /// On success the cursor id cell is filled and the buffered first page
    /// is dropped (the caller wants closure, not rows); on failure the
    /// opening's error is propagated — it either means nothing was created
    /// or (a naming failure) the cursor was already canceled best-effort,
    /// so there is no id left to cancel.
    async fn finish_opening(&mut self) -> Result<(), ClientError> {
        let Some(opening) = self.opening.take() else {
            return Ok(());
        };
        opening.await.map(|_| ())
    }

    /// Records per page for every fetch from now on; a page already buffered
    /// is handed out first.
    pub fn set_page_size(&self, page_size: NonZeroU32) {
        self.resized.store(page_size.get(), Ordering::Relaxed);
    }

    /// The server-assigned cursor id, once known.
    ///
    /// `None` until the first page has been fetched (the underlying
    /// `CreateCursor` round-trip has not completed yet — e.g. the stream
    /// has never been polled, or the very first poll is still in flight).
    /// Exposed primarily for tests that need to drive a raw follow-up
    /// request against the same id; ordinary callers don't need it —
    /// `close()` already knows it internally.
    pub fn cursor_id(&self) -> Option<CursorId> {
        self.cursor_id.get().copied()
    }

    /// Explicitly release the server-side cursor early.
    ///
    /// Sends `CancelCursor` deterministically — the intentional-release
    /// counterpart to letting an abandoned stream idle-timeout server-side
    /// (see the module doc comment). A no-op (`Ok(())`, no network call) if
    /// the stream was never polled (the cursor was never created).
    ///
    /// If the opening `CreateCursor` is still in flight, `close()` first
    /// drives it to its reply — a missing local cursor id does not prove
    /// the server has not registered a cursor: the server registers it
    /// BEFORE the reply leaves, and a dropped in-flight poller only tears
    /// down the local registration, leaving the server cursor pinned to
    /// the idle-timeout reaper. Once the id is known the cursor is canceled
    /// and the cancel reply is propagated; if the create itself failed, that
    /// error is propagated instead (nothing was left to cancel).
    ///
    /// If the opening already failed AND that failure was yielded to the
    /// consumer (e.g. the opening `CreateCursor` timed out), the outcome is
    /// unknown — the server may have registered a cursor nobody will ever
    /// cancel — so `close()` re-reports an error carrying that unknown
    /// outcome instead of returning `Ok(())`.
    pub async fn close(mut self) -> Result<(), ClientError> {
        if self.started.load(Ordering::Relaxed) {
            self.finish_opening().await?;
        }

        if let Some(reported) = self.failed_opening.take() {
            return Err(reported);
        }

        let Some(cursor_id) = self.cursor_id() else {
            return Ok(());
        };

        // Stop polling for further pages before canceling — the caller is
        // done with this stream.
        self.inner = Box::pin(stream::empty());

        let req = cancel_cursor(cursor_id);
        match self.client.roundtrip(&req).await? {
            DbResponse::CursorClosed { .. } => Ok(()),
            other => Err(ClientError::Protocol(format!(
                "expected CursorClosed, got {other:?}"
            ))),
        }
    }
}

impl<'a> Stream for CursorStream<'a> {
    type Item = Result<QueryRecord, ClientError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(mut opening) = self.opening.take() {
            self.started.store(true, Ordering::Relaxed);
            match opening.as_mut().poll(cx) {
                Poll::Pending => {
                    self.opening = Some(opening);
                    return Poll::Pending;
                }
                Poll::Ready(Ok(state)) => {
                    let resized = self.resized.clone();
                    self.inner = Box::pin(stream::unfold(state, move |state| {
                        let resized = resized.clone();
                        async move { step(state, &resized).await }
                    }));
                }
                Poll::Ready(Err(e)) => {
                    // The error moves into the yielded item, so a typed
                    // reconstruction of it is kept for a later `close()`
                    // (see the field doc on `failed_opening`).
                    self.failed_opening = match &e {
                        ClientError::RequestTimeout(duration, outcome) => {
                            Some(ClientError::RequestTimeout(*duration, *outcome))
                        }
                        ClientError::ConnectionClosed(cause, outcome) => {
                            Some(ClientError::ConnectionClosed(cause.clone(), *outcome))
                        }
                        _ => None,
                    };
                    return Poll::Ready(Some(Err(e)));
                }
            }
        }
        self.inner.as_mut().poll_next(cx)
    }
}
