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
//!   for early, intentional release.
//! - Dropping the stream early WITHOUT calling `close()` leaves the cursor
//!   open server-side until the idle-timeout reaper reclaims it (FG-5b
//!   default: 60s) — the SAME backstop-for-abandoned-resources philosophy
//!   FG-5b's own design already documents, not an afterthought here either.

use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use futures::stream::{self, Stream};

use shamir_query_types::read::{QueryRecord, QueryResult, ReadQuery, ScopeTable};
use shamir_query_types::wire::{CursorId, DbResponse};

use crate::builder::cursor::{cancel_cursor, create_cursor_with_version, fetch_next};
use crate::error::ClientError;
use crate::interner_cache::naming::{Absent, ReadNaming, SlotPlan};
use crate::Client;

/// Evolving state driving the `unfold`-based inner stream.
///
/// `Init` issues `CreateCursor` on the first poll (deferring the network
/// call until the stream is actually polled, rather than at
/// `Client::stream_cursor` call time). `Buffered` holds the current page's
/// not-yet-yielded records plus whether another `FetchNext` should be
/// attempted once the buffer drains. `Exhausted` is the terminal state —
/// once reached, `unfold` returns `None` forever after (no further network
/// calls, no panics on re-poll).
enum State<'a> {
    Init {
        client: &'a Client,
        db: String,
        // Boxed: `ReadQuery` is large (`clippy::large_enum_variant` fires
        // otherwise) — this variant is only ever alive for the single
        // `CreateCursor` round-trip, so the extra indirection is a
        // negligible, one-time cost.
        query: Box<ReadQuery>,
        page_size: u32,
        // §B.6 scope fence (repo name + server-issued dictionary
        // incarnation). The CLIENT does not yet learn the incarnation from
        // the dictionary-dump reply (record 21 member 1) — OWNER DECISION
        // pending — so callers must supply the scope table explicitly.
        scopes: Vec<ScopeTable>,
    },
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
/// would release it.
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

/// One step of the `unfold` state machine: `Some((item, next_state))` to
/// yield `item` and continue, or `None` to end the stream.
///
/// Loops (rather than recursing) over empty-but-`has_more` pages — a
/// pathological but legal server response shape (e.g. a page whose rows
/// were all filtered client-invisible) — until either a record is found or
/// the cursor genuinely exhausts.
///
/// On any wire-level error (`ClientError` from `roundtrip`, or an
/// unexpected `DbResponse` variant) the step yields `Err(..)` as the
/// stream's next (and final) item; the state collapses to `Exhausted` so
/// the stream ends cleanly afterward instead of retrying or panicking.
async fn step<'a>(
    mut state: State<'a>,
    cursor_cell: &OnceLock<CursorId>,
    resized: &AtomicU32,
) -> Option<(Result<QueryRecord, ClientError>, State<'a>)> {
    loop {
        state = match state {
            State::Init {
                client,
                db,
                query,
                page_size,
                scopes,
            } => {
                // The caller supplies the §B.6 scope fence (the client has no
                // independent incarnation source — owner decision pending);
                // the builder derives the wire scopes from the fence's
                // first (repo, incarnation) pair.
                let Some(fence) = scopes.first() else {
                    return Some((
                        Err(ClientError::Protocol(
                            "scope fence must name at least one repo".to_owned(),
                        )),
                        State::Exhausted,
                    ));
                };
                let Ok(incarnation) = <[u8; 16]>::try_from(fence.incarnation.as_slice()) else {
                    return Some((
                        Err(ClientError::Protocol(
                            "scope fence incarnation must be 16 bytes".to_owned(),
                        )),
                        State::Exhausted,
                    ));
                };
                let plan = match SlotPlan::read(&query, &[]) {
                    Ok(plan) => plan,
                    Err(e) => return Some((Err(e), State::Exhausted)),
                };
                let naming = Arc::new(ReadNaming {
                    plan,
                    absent: Absent::default(),
                    pinned: vec![(fence.repo.clone(), incarnation)],
                });
                let repo = fence.repo.clone();
                let asked = asked_size(resized, page_size);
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
                        return Some((
                            Err(ClientError::Protocol(format!(
                                "expected CursorPage, got {other:?}"
                            ))),
                            State::Exhausted,
                        ))
                    }
                    Err(e) => return Some((Err(e), State::Exhausted)),
                }
            }
            State::Buffered {
                client,
                db,
                naming,
                cursor_id,
                page_size,
                mut remaining,
                has_more,
            } => {
                if let Some(rec) = remaining.next() {
                    return Some((
                        Ok(rec),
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
                if !has_more {
                    return None;
                }
                let req = fetch_next(cursor_id, Some(asked_size(resized, page_size)));
                match client.roundtrip(&req).await {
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
                    Err(e) => {
                        best_effort_cancel(client, cursor_id).await;
                        return Some((Err(e), State::Exhausted));
                    }
                }
            }
            State::Exhausted => return None,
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
pub struct CursorStream<'a> {
    client: &'a Client,
    /// Set the moment `CreateCursor` succeeds, even for an empty page.
    /// `close()` needs the id, but `unfold`'s own state lives inside the
    /// opaque combinator, so it is mirrored out here via a shared cell.
    /// `None` until the first page has been fetched (a `close()` before
    /// any poll is then a no-op — nothing to cancel).
    cursor_id: Arc<OnceLock<CursorId>>,
    /// The page size set after opening; `0` while there is none.
    resized: Arc<AtomicU32>,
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
        let initial = State::Init {
            client,
            db: db.to_string(),
            query: Box::new(query),
            page_size,
            scopes,
        };

        Self::from_state(client, Arc::new(OnceLock::new()), initial)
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
        let cursor_id_for_stream = cursor_id.clone();
        let resized = Arc::new(AtomicU32::new(0));
        let resized_for_stream = resized.clone();
        let inner = stream::unfold(initial, move |state| {
            let cursor_id_cell = cursor_id_for_stream.clone();
            let resized = resized_for_stream.clone();
            async move { step(state, &cursor_id_cell, &resized).await }
        });

        Self {
            client,
            cursor_id,
            resized,
            inner: Box::pin(inner),
        }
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
    /// request against the same id (see
    /// `crates/devtools/shamir-e2e/tests/internals/cursor_stream_tests.rs`); ordinary callers don't need it —
    /// `close()` already knows it internally.
    pub fn cursor_id(&self) -> Option<CursorId> {
        self.cursor_id.get().copied()
    }

    /// Explicitly release the server-side cursor early.
    ///
    /// Sends `CancelCursor` deterministically — the intentional-release
    /// counterpart to letting an abandoned stream idle-timeout server-side
    /// (see the module doc comment). A no-op (`Ok(())`, no network call) if
    /// no page has been fetched yet (the cursor was never created).
    pub async fn close(mut self) -> Result<(), ClientError> {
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
        self.inner.as_mut().poll_next(cx)
    }
}
