//! Keepalive-clock tests (audit 2026-12-27 B15, F3).
//!
//! The keepalive deadline counts from the LAST SUCCESSFUL SEND on the shared
//! monotonic clock, not from the request-id counter, so a request inside a
//! period only shortens the remaining wait and re-applying the same period
//! never restarts the countdown. The task also ends at the terminal
//! transition even while its ping write or its flush is blocked.
//!
//! All timing is virtual (`start_paused`): the interleavings are driven by
//! `advance` and by signals (`Notify`, the sink's ping channel), never by
//! sleeping, and every ping is observed through the sink's channel — the
//! received `Instant` is WHEN the sink was written, so the assertions check
//! the clock arithmetic, not just "the counter moved eventually".

use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::proof_envelope::SequenceClaimer;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::time::{error::Elapsed, Instant};
use zeroize::Zeroizing;

use crate::client::subscription::{keepalive_task, note_send, PingLink};
use crate::client::transport::{Lifecycle, WriteSink};
use crate::client::{
    TEST_CONNECTION_NONCE, TEST_GENERATION, TEST_GENERATION_NONCE, TEST_HANDLE, TEST_HOLDER_KEY,
};
use crate::error::CloseCause;

const PERIOD: Duration = Duration::from_millis(100);
/// Paused-time ceiling that must never be reached: every real ping is due
/// strictly before it, and a blocked task is woken by a signal, not by time.
const NEVER: Duration = Duration::from_secs(3600);
/// `mono_ms` truncates to whole milliseconds, so an armed deadline can fire
/// up to 1 ms EARLY relative to the exact virtual instant of the send; the
/// ping never fires later than one period after it.
const CLOCK_SLACK: Duration = Duration::from_millis(1);

/// A writer that completes every write instantly and reports each frame it
/// carried to the test through an unbounded channel carrying the (paused)
/// time of the write: the keepalive task sends exactly one ping per write,
/// so each `Instant` is one ping. `Clone` shares the channel — the sink
/// itself is owned by the task via `WriteSink::Test`.
#[derive(Clone)]
struct PingSink {
    sent: UnboundedSender<Instant>,
}

impl PingSink {
    fn channel() -> (Self, UnboundedReceiver<Instant>) {
        let (sent, received) = unbounded_channel();
        (Self { sent }, received)
    }
}

impl AsyncWrite for PingSink {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let _ = self.sent.send(Instant::now());
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Which call the sink parks on: `write_all` or the `flush` after it —
/// `write_frame_prereserved` does both, and each can stall on a peer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockedCall {
    Write,
    Flush,
}

/// A writer whose `poll_write` or `poll_flush` parks forever (a stalled
/// peer); it signals once the blocked call has been polled so the test can
/// drive the interleaving deterministically.
struct BlockedSink {
    polled: Arc<tokio::sync::Notify>,
    blocked: BlockedCall,
}

impl AsyncWrite for BlockedSink {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.blocked == BlockedCall::Write {
            self.polled.notify_one();
            Poll::Pending
        } else {
            Poll::Ready(Ok(buf.len()))
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if self.blocked == BlockedCall::Flush {
            self.polled.notify_one();
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn test_link(write: Box<dyn AsyncWrite + Send + Unpin>) -> (PingLink, Arc<AtomicU64>) {
    let last_send = Arc::new(AtomicU64::new(0));
    note_send(&last_send);
    let link = PingLink {
        write: Arc::new(tokio::sync::Mutex::new(Some(WriteSink::Test(write)))),
        sequence: Arc::new(SequenceClaimer::new()),
        next_request_id: Arc::new(AtomicU32::new(1)),
        last_send: Arc::clone(&last_send),
        handle_digest: SessionHandle::from_bytes(TEST_HANDLE).digest(),
        generation: TEST_GENERATION,
        generation_nonce: Zeroizing::new(TEST_GENERATION_NONCE),
        connection_nonce: Zeroizing::new(TEST_CONNECTION_NONCE),
        holder: Arc::new(HolderSigner::Mac(Zeroizing::new(TEST_HOLDER_KEY))),
        state: Lifecycle::new(),
    };
    (link, last_send)
}

/// Receive the first ping within `budget` of PAUSED time: the clock is
/// advanced inside the guarded future, so the timeout fires only when the
/// budget is truly exhausted and the ping — due strictly before the budget —
/// deterministically wins the race. `Err`: no ping by the budget.
async fn first_ping(
    ping: &mut UnboundedReceiver<Instant>,
    budget: Duration,
) -> Result<Instant, Elapsed> {
    tokio::time::timeout(budget, async move {
        ping.recv().await.expect("the sink channel stays open")
    })
    .await
}

/// Assert the ping landed `expected` after `since` — within the millisecond
/// rounding of [`mono_ms`] (`CLOCK_SLACK`), not within a widened budget.
fn assert_at(ping_at: Instant, since: Instant, expected: Duration, what: &str) {
    let measured = ping_at.duration_since(since);
    assert!(
        measured >= expected && measured <= expected + CLOCK_SLACK,
        "{what}: ping landed {measured:?} after the anchor, expected {expected:?}"
    );
}

/// A request that "sent" 70 ms into the period must shift the ping to
/// 70 ms + period — never a full-period sleep on top of the wake (the old
/// code pinged at one period from the TASK start: premature, and then a
/// whole period late after the next request).
#[tokio::test(start_paused = true)]
async fn a_send_inside_the_period_defers_the_ping_by_its_remainder() {
    let (_tx, rx) = watch::channel(Some(PERIOD));
    let (sink, mut ping) = PingSink::channel();
    let (link, last_send) = test_link(Box::new(sink));
    let handle = tokio::spawn(keepalive_task(link, rx));
    let started = Instant::now();

    tokio::time::advance(Duration::from_millis(70)).await;
    // The request path just sent (see `exchange_with_grants`): note it —
    // the deadline re-anchors HERE, at 70 ms.
    let sent_at = Instant::now();
    note_send(&last_send);
    // Budget ends just BEFORE the old deadline (one period from the task
    // start): no ping may land by then, clock slack included.
    assert!(
        first_ping(&mut ping, sent_at - started - CLOCK_SLACK)
            .await
            .is_err(),
        "no ping before one full quiet period after the send"
    );
    let ping_at = first_ping(&mut ping, PERIOD)
        .await
        .expect("the deferred ping fires");
    assert_at(
        ping_at,
        sent_at,
        PERIOD,
        "the first ping lands exactly one period after the send",
    );
    handle.abort();
}

/// Re-applying the period ALREADY in force must not restart the countdown
/// (old code woke on the watch change and re-armed a fresh full period, so a
/// quiet connection that re-applied its settings could never reach its
/// deadline).
#[tokio::test(start_paused = true)]
async fn re_applying_the_same_period_does_not_restart_the_countdown() {
    let (tx, rx) = watch::channel(Some(PERIOD));
    let (sink, mut ping) = PingSink::channel();
    let (link, _last_send) = test_link(Box::new(sink));
    let handle = tokio::spawn(keepalive_task(link, rx));
    let started = Instant::now();

    tokio::time::advance(Duration::from_millis(70)).await;
    // `Client::set_keepalive` suppresses the notification when the value did
    // not change; here the WORST case is covered — the watch is told the
    // same value anyway, and the deadline still stays anchored at the send.
    tx.send_replace(Some(PERIOD));
    let ping_at = first_ping(&mut ping, PERIOD)
        .await
        .expect("the deadline is not pushed back");
    assert_at(
        ping_at,
        started,
        PERIOD,
        "the ping still lands one period after the ORIGINAL send",
    );
    handle.abort();
}

/// `None` switches the ping off; a later period re-arms it. The case STARTS
/// with `None`, so nothing was ever armed before the switch.
#[tokio::test(start_paused = true)]
async fn none_disables_the_ping_and_a_later_period_re_arms() {
    let (tx, rx) = watch::channel(None);
    let (sink, mut ping) = PingSink::channel();
    let (link, _last_send) = test_link(Box::new(sink));
    let handle = tokio::spawn(keepalive_task(link, rx));

    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(
        first_ping(&mut ping, PERIOD).await.is_err(),
        "None is off: no ping ever fires"
    );
    let rearm_at = Instant::now();
    tx.send_replace(Some(PERIOD));
    let ping_at = first_ping(&mut ping, PERIOD)
        .await
        .expect("the period re-arms");
    assert_at(
        ping_at,
        rearm_at,
        Duration::ZERO,
        "the re-armed deadline is already overdue, so the ping is immediate",
    );
    handle.abort();
}

/// F3: the keepalive task must END when the connection reaches its terminal
/// transition, even while its ping `poll_write` is parked on a stalled peer —
/// the old code awaited the write directly and never observed the closure.
#[tokio::test(start_paused = true)]
async fn eof_ends_the_keepalive_while_its_ping_write_is_blocked() {
    let (_tx, rx) = watch::channel(Some(Duration::from_millis(10)));
    let polled = Arc::new(tokio::sync::Notify::new());
    let (link, _last_send) = test_link(Box::new(BlockedSink {
        polled: Arc::clone(&polled),
        blocked: BlockedCall::Write,
    }));
    let state = link.state.clone();
    let handle = tokio::spawn(keepalive_task(link, rx));

    // Signal-driven: the ping has entered the blocked write.
    polled.notified().await;
    // The reader's terminal transition (server EOF) — no write progress.
    state.shutdown(CloseCause::PeerEof);
    tokio::time::timeout(NEVER, handle)
        .await
        .expect("the keepalive task ends on its own; the ceiling is never reached")
        .expect("the keepalive task did not panic");
}

/// F3, flush side: the same terminal transition must also end the task while
/// its ping frame is fully written but the trailing `flush` is parked.
#[tokio::test(start_paused = true)]
async fn eof_ends_the_keepalive_while_its_ping_flush_is_blocked() {
    let (_tx, rx) = watch::channel(Some(Duration::from_millis(10)));
    let polled = Arc::new(tokio::sync::Notify::new());
    let (link, _last_send) = test_link(Box::new(BlockedSink {
        polled: Arc::clone(&polled),
        blocked: BlockedCall::Flush,
    }));
    let state = link.state.clone();
    let handle = tokio::spawn(keepalive_task(link, rx));

    // Signal-driven: the ping has entered the blocked flush.
    polled.notified().await;
    state.shutdown(CloseCause::PeerEof);
    tokio::time::timeout(NEVER, handle)
        .await
        .expect("the keepalive task ends on its own; the ceiling is never reached")
        .expect("the keepalive task did not panic");
}
