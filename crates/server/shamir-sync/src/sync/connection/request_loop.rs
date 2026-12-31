//! Duplex post-handshake request loop — M1.
//!
//! Architecture overview:
//!
//!   ┌──────────────┐       mpsc (cap=max_in_flight)       ┌─────────────┐
//!   │  Reader task │──── WriterMsg::{Reply,AndClose} ────►│ Writer task │
//!   │  (this task) │                                       │  (spawned)  │
//!   └──────────────┘                                       └─────────────┘
//!         │                                                       │
//!         │  Semaphore (max_in_flight permits)                    │
//!         │  JoinSet<()>  (one entry per in-flight request)       │
//!         └────────────────────────────────────────────────────────┘
//!
//! Back-pressure chain:
//!   1. Semaphore exhausted → reader blocks on `acquire_owned()` → no new
//!      frames read.
//!   2. Writer channel full → dispatch tasks block on `tx.send()` → permits
//!      held → semaphore exhausted → reader stalls.
//!
//! Reply ordering:
//!   Replies arrive in dispatch-completion order (not wire order). Clients
//!   must correlate by `request_id` (rid). `max_in_flight = 1` gives
//!   lock-step ordering identical to the old sequential loop.
//!
//! A logout, kick or revocation of the session stops the reading; requests
//! already admitted get up to `ENDED_WORK_TIMEOUT` to answer, then the client
//! gets `ENDED_CLOSE_LINGER` to close first.
//!
//! Teardown on any exit path (client EOF/error, writer death, panic in
//! dispatch, or post-auth idle timeout — task #616 pt.3):
//!   - `join_set.abort_all()` cancels in-flight dispatch tasks.
//!   - `tx` (Sender) is dropped, closing the channel.
//!   - Writer task sees channel closed → calls `writer.shutdown().await` and
//!     exits. `writer_handle.await` waits for that to complete.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use shamir_connect::common::envelope::{
    ErrorEnvelope, RequestEnvelopeView, ROLE_ERROR, ROLE_RESPONSE,
};
use shamir_connect::common::proof_envelope::ProofRequestView;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{dispatch_request_view, DispatchOutcome};
use shamir_connect::server::family::cell::Detach;

use super::flow::request::{
    drop_session, validate_request_frame, ConnectionSession, RequestSequence,
};
use super::in_flight_guard::InFlightGuard;
use super::session::writer_task::run_writer_task;
use super::support::push_sink::MpscPushSink;
use super::support::reply_room::{refusal_without_room, room_in_frame, with_reply_room};
use super::ConnectionContext;

use shamir_transport_tcp::framing::MAX_FRAME_SIZE_DEFAULT;

use crate::byte_budget::{self, ByteBudgetGuard};
use crate::framer::{CloseIntent, FrameReader, FrameWriter};
use crate::subscriptions::SubscriptionRegistry;

const WRITER_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// How long admitted requests of an ended session may still run.
const ENDED_WORK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an ended session's client may take to close its side first.
const ENDED_CLOSE_LINGER: Duration = Duration::from_secs(1);

/// Serialize a positional numeric envelope directly into a length-prefixed buffer,
/// avoiding the extra memcpy that `write_frame_into` does to prepend the
/// 4-byte length prefix.
///
/// Layout: `[4-byte BE u32 length][msgpack payload]`.
///
/// The caller MUST pass the result to `write_frame_prereserved` (not
/// `write_frame_into`).
fn encode_prereserved<T: Serialize>(val: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(&[0u8; 4]);
    rmp_serde::encode::write(&mut buf, val)?;
    let payload_len = u32::try_from(buf.len() - 4)
        .map_err(|_| rmp_serde::encode::Error::Syntax("frame too large".to_owned()))?;
    buf[0..4].copy_from_slice(&payload_len.to_be_bytes());
    Ok(buf)
}

/// Dispatch tasks run in a `JoinSet`: `join_next` yields `None` when the
/// set is empty, `Some(Ok(()))` for a normal completion (which just frees
/// a slot) and `Some(Err(e))` for a failed task. A dispatch panic is fatal
/// for the connection; report it here (other completions are not panics
/// and need no action).
fn dispatch_task_panicked(
    joined: Option<Result<(), tokio::task::JoinError>>,
    context: &str,
) -> bool {
    let Some(Err(e)) = joined else {
        return false;
    };
    if !e.is_panic() {
        return false;
    }
    tracing::error!("dispatch task panicked while {context}: {:?}", e);
    true
}

/// Wrap an already-serialized payload into a length-prefixed buffer.
/// `None` when the payload does not fit the wire's `u32` prefix.
pub(crate) fn prereserve_frame(payload: &[u8]) -> Option<Vec<u8>> {
    let len = u32::try_from(payload.len()).ok()?;
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(payload);
    Some(buf)
}

/// Message sent from dispatch tasks to the writer task.
///
/// ALL variants carry a **prereserved** buffer: `[4-byte BE u32 length][payload]`.
/// The writer calls `write_frame_prereserved` directly — no internal memcpy
/// to prepend the length prefix (finding §3.4).
///
/// `Reply`/`ReplyAndClose` additionally carry an `Option<ByteBudgetGuard>`
/// (RI-15): the global in-flight response-byte budget reservation for this
/// response's serialized bytes, acquired inside `ShamirDbHandler::execute`.
/// The guard is dropped by the WRITER task — after the socket write
/// completes, on EITHER the success or the write-error path — never by the
/// dispatch task that produced the reply. That is what actually bounds
/// in-flight memory: the reservation stays live for exactly as long as the
/// bytes occupy memory on the write path, and releases unconditionally on
/// every exit from the writer's match arm. `None` when the budget is
/// unbounded or this reply never went through `execute` (e.g. `Ping`).
///
/// `Push` carries the SAME kind of reservation (always present, a no-op
/// guard when the budget is unbounded): the subscription bridge reserved
/// the push's exact framed bytes under the authenticated session's
/// reply-budget share BEFORE the message entered this queue, and the
/// writer drops the guard after the awaited write. Teardown drops any
/// still-queued message whole, so the guard releases the reserved bytes
/// even when the frame is never written.
pub(crate) enum WriterMsg {
    /// Write these bytes and keep running.
    Reply(Vec<u8>, Option<ByteBudgetGuard>),
    /// Write these bytes, then shut down the connection.
    ReplyAndClose(Vec<u8>, Option<ByteBudgetGuard>),
    /// Write these server-initiated bytes, keeping the writer alive.
    Push(Vec<u8>, ByteBudgetGuard),
}

struct CloseSubscriptionsOnDrop(Arc<SubscriptionRegistry>);

impl Drop for CloseSubscriptionsOnDrop {
    fn drop(&mut self) {
        self.0.close_all();
    }
}

/// Duplex post-handshake request loop for a single connection.
///
/// # Duplex model
///
/// After a successful handshake the connection enters this loop which
/// drives reading and writing from two independent tasks:
///
/// * **Reader loop** (this task): reads frames from the client, acquires a
///   semaphore permit, and spawns a per-request dispatch task into a
///   `JoinSet`. Back-pressure: when `max_in_flight` permits are exhausted
///   the reader blocks and no new frames are accepted.
///
/// * **Writer task** (spawned): owns the write half of the framer. Receives
///   `WriterMsg::{Reply, ReplyAndClose}` over a bounded `mpsc` channel
///   (capacity = `max_in_flight`). Writes frames in receipt order; on
///   `ReplyAndClose` writes the final frame and shuts down.
///
/// * **Dispatch tasks** (one per request, in `JoinSet`): each owns the
///   verified request header and body, a re-admission permit from the session
///   family store, an `Arc<ConnectionContext>`, an `OwnedSemaphorePermit`
///   (released on task completion), and a clone of the `mpsc::Sender`. Each
///   task validates the frame against the family snapshot, runs
///   `dispatch_request_view`, serialises the response, and sends it to the
///   writer.
///
/// # Reply ordering
///
/// Replies are written in dispatch-completion order, which is *not*
/// necessarily wire-arrival order. Clients must match responses to requests
/// by `request_id` (rid). Setting `max_in_flight = 1` reproduces the old
/// lock-step behaviour with strict ordering.
///
/// # Teardown
///
/// Any exit cause (client EOF, writer death, panic in dispatch, a reconnect
/// that moved the session to another connection, a logout or kick) triggers:
/// 1. `join_set.abort_all()` — cancel in-flight tasks.
/// 2. Drop `tx` — signal writer task that no more messages are coming.
/// 3. `writer_handle.await` — wait for the writer to flush and shut down.
pub async fn request_loop<R, W>(
    ctx: Arc<ConnectionContext>,
    reader: R,
    writer: W,
    session: Arc<ConnectionSession>,
) where
    R: FrameReader + 'static,
    W: FrameWriter + 'static,
{
    let scope = ctx.tasks.scope();
    if let Err(error) = scope
        .spawn(run_request_loop(
            ctx,
            reader,
            writer,
            Arc::clone(&session),
            scope.clone(),
        ))
        .await
    {
        if error.is_panic() {
            std::panic::resume_unwind(error.into_panic());
        }
    }
}

async fn run_request_loop<R, W>(
    ctx: Arc<ConnectionContext>,
    mut reader: R,
    writer: W,
    session: Arc<ConnectionSession>,
    scope: crate::connection::session::conn_tasks::ConnScope,
) where
    R: FrameReader + 'static,
    W: FrameWriter + 'static,
{
    let cap = ctx.max_in_flight.max(1);
    let semaphore = Arc::new(Semaphore::new(cap));
    let (tx, mut rx) = mpsc::channel::<WriterMsg>(cap);

    // This connection's own request-budget view, stamped with the account it
    // authenticates as BEFORE the first frame is charged (CR #2597). A gone
    // family closes the stream without a reply. The snapshot's session key
    // also stamps the push sink — pushes reserve under the SAME reply-budget
    // share as replies (see `MpscPushSink`).
    let mut request_budget = ctx.request_budget.clone();
    let session_key: [u8; 32] = match ctx
        .session
        .family_store
        .snapshot_for_handle(&session.handle)
    {
        Some(snapshot) => {
            request_budget.set_holder(&snapshot.user_id);
            *snapshot.internal_identity.as_bytes()
        }
        None => return,
    };

    // Replies and pushes are measured before they reach the writer, which
    // ends the connection for a frame that is too long.
    let max_frame = writer.max_frame();
    let room = room_in_frame(max_frame);
    // Build a ConnectionServices with a real push channel so subscription
    // bridges can send server-initiated frames to this connection's writer.
    let push_sink = Arc::new(MpscPushSink::new(
        tx.clone(),
        ctx.response_budget.clone(),
        session_key,
        max_frame,
    ));
    let registry = Arc::new(SubscriptionRegistry::new());
    // Close immediately after the registry, so unwinding the loop closes it too.
    let _close_subscriptions_on_drop = CloseSubscriptionsOnDrop(Arc::clone(&registry));
    let conn = Arc::new(ConnectionServices {
        conn_id: 0,
        push: Some(push_sink),
        extensions: Some(Arc::clone(&registry) as Arc<dyn std::any::Any + Send + Sync>),
    });
    // Shared flag: set to true by a dispatch task that sends ReplyAndClose.
    // The reader loop checks this flag and stops accepting new frames.
    let close_requested = Arc::new(AtomicBool::new(false));

    // Rejection close code observed by the reader (RV-TRANSPORT-WS-B0F1151C):
    // consumed by the writer task so teardown sends the coded Close.
    let close_intent = CloseIntent::new();
    let writer_close_intent = close_intent.clone();

    // --- Writer task ---------------------------------------------------------
    // Owns the write half; receives replies over mpsc; shuts down on
    // channel-close or ReplyAndClose. §B21: JoinHandle is always awaited.
    //
    // All WriterMsg payloads are prereserved ([4-byte len][payload]) — the
    // writer calls `write_frame_prereserved` directly, skipping the memcpy
    // that `write_frame_into` does to prepend the length prefix (§3.4).
    let heartbeat = writer.heartbeat_state();
    let heartbeat_interval = ctx.ws_ping_interval;
    let heartbeat_timeout = ctx.ws_pong_timeout;
    let mut writer_handle = scope.spawn(async move {
        let mut writer = writer;
        run_writer_task(
            &mut writer,
            &mut rx,
            heartbeat,
            heartbeat_interval,
            heartbeat_timeout,
            writer_close_intent,
        )
        .await;
    });

    let mut join_set: JoinSet<()> = JoinSet::new();

    // Tracks whether the writer task has already been consumed by the select!
    // branch below so teardown does not double-await it.
    let mut writer_done = false;

    // Strict per-connection sequence gate (nonce + gap/replay rejection).
    let mut sequence = RequestSequence::new(session.connection_nonce);

    // --- Reader loop ---------------------------------------------------------
    // Acquire permit → read frame → validate → spawn dispatch.
    //
    // `read_frame_into` is placed inside `tokio::select!` with a branch that
    // watches the writer task handle. Cancel-safety of the read branch is
    // intentionally NOT required here: when the writer branch fires we are
    // tearing down the connection entirely, so any partially-read frame is
    // discarded along with everything else. We never resume the read after
    // the writer exits.
    let mut idle_timer = Box::pin(tokio::time::sleep(ctx.idle_timeout));
    let drain = scope.drain().clone().cancelled_owned();
    tokio::pin!(drain);
    // A reconnect detaches this connection: its subscriptions and in-flight
    // requests are cancelled by the teardown below. A logout, kick or
    // revocation also detaches it, but lets the admitted requests answer first.
    let superseded = CancellationToken::new();
    let ended = CancellationToken::new();
    let (on_superseded, on_ended) = (superseded.clone(), ended.clone());
    if !ctx
        .session
        .family_store
        .bind_connection(&session.handle, move |detach| match detach {
            Detach::Superseded => on_superseded.cancel(),
            Detach::Ended => on_ended.cancel(),
        })
    {
        superseded.cancel();
    }
    let superseded = superseded.cancelled_owned();
    tokio::pin!(superseded);
    let ended_signal = ended.clone().cancelled_owned();
    tokio::pin!(ended_signal);

    'conn: loop {
        // Non-blocking drain of completed dispatch tasks: releases permits
        // and surfaces panics before we block on the next acquire.
        while let Some(result) = join_set.try_join_next() {
            if let Err(e) = result {
                if e.is_panic() {
                    tracing::error!("dispatch task panicked: {:?}", e);
                    // DEFECT A fix: a dispatch panic is fatal for this
                    // connection. Use the labeled break to exit the outer
                    // 'conn loop, not just this inner while.
                    break 'conn;
                }
            }
        }

        // Check the ReplyAndClose flag set by a dispatch task.
        if close_requested.load(Ordering::Relaxed) {
            break;
        }

        // Acquire a semaphore permit (back-pressure gate).
        // When all max_in_flight slots are taken this awaits the release of
        // an existing permit by a completing dispatch task.
        //
        // §B8/B21: a dispatch panic releases its permit without producing a
        // frame or an EOF, so `acquire_owned` alone may not observe it and
        // the loop could wait until the idle timeout. Observe the JoinSet
        // while waiting (never polling an empty set): a normal completion
        // just frees a slot and we keep waiting; a panic closes the
        // connection immediately.
        reader.set_reader_parked(true);
        let permit = loop {
            tokio::select! {
                biased;
                _ = &mut drain => break None,
                _ = &mut superseded => break None,
                _ = &mut ended_signal => break None,
                joined = join_set.join_next(), if !join_set.is_empty() => {
                    if dispatch_task_panicked(joined, "a permit was awaited") {
                        break None;
                    }
                    // Normal completion: a slot is free, keep waiting.
                    continue;
                }
                result = semaphore.clone().acquire_owned() => match result {
                    Ok(permit) => break Some(permit),
                    Err(_) => break None,
                },
                _ = &mut writer_handle => { writer_done = true; break None; }
            }
        };
        reader.set_reader_parked(false);
        let Some(permit) = permit else {
            break;
        };
        // A ReplyAndClose dispatch task may have completed while admission waited.
        if close_requested.load(Ordering::Relaxed) {
            drop(permit);
            break;
        }

        // Read the next frame. DEFECT B fix: run inside select! so that if
        // the writer task exits (e.g. after ReplyAndClose or a write error)
        // the reader does not block forever waiting for data from a client
        // that is intentionally holding the TCP connection open.
        //
        // §B8/B21: the read future is pinned ONCE and must not be dropped and
        // restarted — dropping it mid-frame would lose the already-read
        // bytes. The JoinSet is observed in the same select! (never polling
        // an empty set): a dispatch completing normally keeps waiting on the
        // SAME pinned read; a dispatch panic is fatal for the connection and
        // wakes this wait immediately instead of idling to the idle timeout.
        let mut frame_buf = Vec::new();
        let body_bytes;
        {
            let read_fut =
                reader.read_frame_admitted(MAX_FRAME_SIZE_DEFAULT, &mut frame_buf, &request_budget);
            tokio::pin!(read_fut);
            'await_frame: loop {
                tokio::select! {
                    biased;
                    _ = &mut drain => {
                        // Teardown path is protected by the outer ConnScope.
                        drop(permit);
                        break 'conn;
                    }
                    _ = &mut superseded => {
                        drop(permit);
                        break 'conn;
                    }
                    _ = &mut ended_signal => {
                        drop(permit);
                        break 'conn;
                    }
                    joined = join_set.join_next(), if !join_set.is_empty() => {
                        if dispatch_task_panicked(joined, "a frame was being read") {
                            drop(permit);
                            break 'conn;
                        }
                        // Normal completion: keep the SAME pinned read —
                        // its already-received bytes stay valid.
                        continue 'await_frame;
                    }
                    _ = &mut writer_handle => {
                        // Writer task exited (ReplyAndClose sent, or write
                        // error). Tear down immediately; do not block on a
                        // lingering client. Cancel-safety of the read branch
                        // is not required here — the connection ends now.
                        drop(permit);
                        writer_done = true;
                        break 'conn;
                    }
                    _ = &mut idle_timer => {
                        // Timer is pinned and reset after each complete
                        // application frame; control-only WS traffic never
                        // reaches this branch.
                        tracing::info!(idle_timeout_secs = ctx.idle_timeout.as_secs(), "connection idle timeout");
                        drop(permit);
                        break 'conn;
                    }
                    read_res = &mut read_fut => {
                        match read_res {
                            Ok(guard) => {
                                body_bytes = guard;
                                break 'await_frame;
                            }
                            Err(e) => {
                                close_intent.set(&e);
                                drop(permit);
                                break 'conn;
                            }
                        }
                    }
                }
            }
        }

        // Reset the application-idle deadline only for an application frame.
        idle_timer
            .as_mut()
            .reset(tokio::time::Instant::now() + ctx.idle_timeout);

        // Strict decode as a request frame; any non-conforming frame is a
        // protocol violation — drop the permit and close the connection.
        // The view borrows `frame_buf`: nothing is copied before the proof.
        let frame = match ProofRequestView::from_msgpack(&frame_buf) {
            Ok(frame) => frame,
            Err(_) => {
                drop(permit);
                break;
            }
        };
        let Some(snapshot) = ctx
            .session
            .family_store
            .snapshot_for_handle(&session.handle)
        else {
            drop(permit);
            break;
        };
        if validate_request_frame(&session, &snapshot, &frame).is_err() {
            drop(permit);
            break;
        }
        if sequence
            .accept(&session.connection_nonce, frame.header().sequence)
            .is_err()
        {
            drop(permit);
            break;
        }
        // Proof verified: the body takes over the frame buffer.
        let header = *frame.header();
        let body = frame.body_range();
        frame_buf.truncate(body.end);
        frame_buf.drain(..body.start);

        // Spawn a per-request dispatch task. Each task owns:
        //   - `header`, `frame_buf`: verified envelope fields and body
        //   - `session_clone`: Arc — per-connection session state
        //   - `ctx_clone`: Arc — cheap clone, shared read-only state
        //   - `permit`: OwnedSemaphorePermit — released when task ends
        //   - `tx_clone`: mpsc Sender — pushes reply to writer task
        //   - `close_flag`: signals ReplyAndClose to the reader loop
        let ctx_clone = Arc::clone(&ctx);
        let session_clone = Arc::clone(&session);
        let tx_clone = tx.clone();
        let close_flag = Arc::clone(&close_requested);
        let conn_clone = Arc::clone(&conn);
        // A refusal after the session ended must not close ahead of the
        // replies still being produced: the loop closes by itself.
        let ending = ended.clone();
        let dispatch = async move {
            let _guard = InFlightGuard::new();
            let _permit = permit;

            let now_ns = match UnixNanos::try_now() {
                Ok(now) => now.as_u64(),
                Err(_) => {
                    let bytes = encode_prereserved(&(ROLE_ERROR, None::<u32>, "internal_error"));
                    if let Ok(b) = bytes {
                        let _ = tx_clone.send(WriterMsg::Reply(b, None)).await;
                    }
                    return;
                }
            };

            // Re-admit the session family at dispatch time: a revoked,
            // expired or rotated family must not serve this request.
            let admission = match ctx_clone
                .session
                .family_store
                .admit(&session_clone.handle, now_ns)
            {
                Ok(p) => p,
                Err(_) => {
                    let rid = header.request_id;
                    let err = ErrorEnvelope::new(rid, "session_invalidated");
                    let close = !ending.is_cancelled();
                    let ok = encode_prereserved(&(ROLE_ERROR, err.request_id, err.error.as_str()))
                        .ok()
                        .map(|b| {
                            if close {
                                WriterMsg::ReplyAndClose(b, None)
                            } else {
                                WriterMsg::Reply(b, None)
                            }
                        });
                    if close {
                        close_flag.store(true, Ordering::Relaxed);
                    }
                    if let Some(msg) = ok {
                        let _ = tx_clone.send(msg).await;
                    }
                    return;
                }
            };

            // The live generation must still match what the client bound
            // into the frame (generation, generation nonce and handle).
            if admission.generation().as_u64() != header.generation
                || admission.generation_nonce().as_bytes() != &header.generation_nonce
                || admission.handle() != session_clone.handle
            {
                let rid = header.request_id;
                let err = ErrorEnvelope::new(rid, "session_invalidated");
                let ok = encode_prereserved(&(ROLE_ERROR, err.request_id, err.error.as_str()))
                    .ok()
                    .map(|b| WriterMsg::ReplyAndClose(b, None));
                close_flag.store(true, Ordering::Relaxed);
                if let Some(msg) = ok {
                    let _ = tx_clone.send(msg).await;
                }
                return;
            }

            // Directory recheck: revoked users, quarantined credentials and
            // stale epochs end the session immediately.
            if ctx_clone
                .user_dir
                .session_admission(admission.snapshot())
                .is_none()
            {
                drop_session(&ctx_clone, &admission.internal_identity());
                let rid = header.request_id;
                let err = ErrorEnvelope::new(rid, "session_invalidated");
                let ok = encode_prereserved(&(ROLE_ERROR, err.request_id, err.error.as_str()))
                    .ok()
                    .map(|b| WriterMsg::ReplyAndClose(b, None));
                close_flag.store(true, Ordering::Relaxed);
                if let Some(msg) = ok {
                    let _ = tx_clone.send(msg).await;
                }
                return;
            }

            let internal_identity = admission.internal_identity();
            let request_id = header.request_id;
            let view = RequestEnvelopeView {
                session_id: internal_identity.as_bytes().to_vec(),
                request_id,
                req: frame_buf,
            };
            let lookup_tib = |uid: &[u8; 16]| -> u64 {
                ctx_clone.user_dir.tickets_invalid_before_ns_by_user_id(uid)
            };
            // RI-15 / FB3EC046: `byte_budget::run_with_handoff`
            // scopes a fresh task-local slot around the dispatch
            // call AND takes the stashed `ByteBudgetGuard` in that
            // SAME scoped task the moment the dispatch resolves —
            // the guard is then attached to the `WriterMsg` so the
            // writer task (not this dispatch task) releases it
            // after the socket write completes. The admission permit
            // is held for the whole dispatch and released right after
            // it returns, before the reply send.
            let (dispatch_result, mut budget_guard) = with_reply_room(
                room,
                byte_budget::run_with_handoff(dispatch_request_view(
                    &view,
                    &ctx_clone.session_store,
                    lookup_tib,
                    ctx_clone.handler.as_ref(),
                    &conn_clone,
                )),
            )
            .await;
            drop(admission);
            // The body is freed, and its bytes returned, before the reply send.
            drop(view);
            drop(body_bytes);

            let msg = match dispatch_result {
                Ok(DispatchOutcome::Response(mut resp)) => {
                    if let Some(refusal) = refusal_without_room(resp.res.len(), room) {
                        resp.res = refusal;
                        budget_guard = None;
                    }
                    // §3.4: serialize directly into a length-prefixed
                    // buffer to avoid the memcpy in write_frame_into.
                    match encode_prereserved(&(
                        ROLE_RESPONSE,
                        resp.request_id,
                        serde_bytes::Bytes::new(&resp.res),
                    )) {
                        Ok(b) => Some(WriterMsg::Reply(b, budget_guard)),
                        Err(_) => {
                            // Serialisation failure — best-effort error.
                            let err = ErrorEnvelope::new(request_id, "internal_error");
                            encode_prereserved(&(ROLE_ERROR, err.request_id, err.error.as_str()))
                                .ok()
                                .map(|b| WriterMsg::Reply(b, budget_guard))
                        }
                    }
                }
                Ok(DispatchOutcome::Error(err)) => {
                    let close = !ending.is_cancelled()
                        && (err.error == "session_invalidated" || err.error == "session_expired");
                    match encode_prereserved(&(ROLE_ERROR, err.request_id, err.error.as_str())) {
                        Ok(b) => {
                            if close {
                                // Signal the reader loop to stop.
                                close_flag.store(true, Ordering::Relaxed);
                                Some(WriterMsg::ReplyAndClose(b, budget_guard))
                            } else {
                                Some(WriterMsg::Reply(b, budget_guard))
                            }
                        }
                        Err(_) => None,
                    }
                }
                Err(_) => {
                    // Internal dispatch error.
                    let err = ErrorEnvelope::new(request_id, "internal_error");
                    encode_prereserved(&(ROLE_ERROR, err.request_id, err.error.as_str()))
                        .ok()
                        .map(|b| WriterMsg::Reply(b, budget_guard))
                }
            };

            if let Some(msg) = msg {
                // `send` provides back-pressure: blocks when the channel
                // is at capacity. A slow writer stalls dispatch tasks →
                // permits held → semaphore exhausted → reader stalls. §B14.
                let _ = tx_clone.send(msg).await;
            }
        };
        join_set.spawn(scope.track(dispatch));
    }

    // --- Teardown ------------------------------------------------------------
    // Cancel all active subscriptions (aborts bridge tasks that hold
    // Arc<MpscPushSink> clones — must happen before dropping conn/tx).
    registry.close_all();
    drop(_close_subscriptions_on_drop);
    if ended.is_cancelled() {
        // Session-ended drain: admit the already-dispatched requests, but
        // do not swallow a panic as a quiet cancellation (§B8/B21).
        let answered = async {
            while let Some(result) = join_set.join_next().await {
                // A panic must be recorded, not swallowed as a quiet
                // cancellation (§B8/B21); any other completion needs no
                // action in this drain.
                dispatch_task_panicked(Some(result), "the ended-session drain ran");
            }
        };
        let _ = tokio::time::timeout(ENDED_WORK_TIMEOUT, answered).await;
        // The caller of the change closes once it has read its answer; a close
        // from this side would race that as a lost connection. Whatever it
        // still sends is dropped unread.
        reader.set_reader_parked(false);
        // §B23: drain raw bytes, never re-parse frames. The reader may have
        // been cancelled mid-frame; its leftover bytes (e.g. a run of zeros
        // inside a body) would parse as the graceful-close sentinel and end
        // this wait before the client actually closes.
        let peer_closed = reader.drain_until_eof(MAX_FRAME_SIZE_DEFAULT);
        let _ = tokio::time::timeout(ENDED_CLOSE_LINGER, peer_closed).await;
    }
    // Cancel all in-flight dispatch tasks (they hold Arc<conn> + tx clones).
    join_set.abort_all();
    // Drain the JoinSet so aborted tasks drop their Arc<conn>/tx clones
    // (and their admission permits). Aborted tasks end as cancellations;
    // a panic here must still be recorded, not treated as success (§B21).
    while let Some(result) = join_set.join_next().await {
        // Aborted tasks end as cancellations; a panic here must still be
        // recorded, not treated as success (§B21). Anything else needs no
        // action in this drain.
        dispatch_task_panicked(Some(result), "the teardown drain ran");
    }
    // The session-family slot for this connection is transient: once the
    // connection is gone the family snapshot (matched by connection nonce)
    // must not survive a later reconnect with the same handle.
    if let Some(snapshot) = ctx
        .session
        .family_store
        .snapshot_for_handle(&session.handle)
    {
        if snapshot.connection_nonce.as_bytes() == &session.connection_nonce {
            let _ = ctx
                .session_store
                .remove(snapshot.internal_identity.as_bytes());
        }
    }
    // Drop conn (holds Arc<MpscPushSink> → tx.clone()) so the writer
    // channel can close once all senders are gone.
    drop(conn);
    // Dropping tx closes the mpsc channel; the writer task sees None on its
    // next recv() and exits gracefully after flushing what it has.
    drop(tx);
    // Wait for the writer task to finish. §B21: no detached tasks.
    // If writer_done is true the select! branch already consumed the handle.
    if !writer_done
        && tokio::time::timeout(WRITER_DRAIN_TIMEOUT, &mut writer_handle)
            .await
            .is_err()
    {
        writer_handle.abort();
        let _ = writer_handle.await;
    }
}
