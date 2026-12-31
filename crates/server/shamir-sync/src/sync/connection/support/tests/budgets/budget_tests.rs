//! Connection admission budgets: pre-auth frame ceilings, handshake time, and connection caps.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use shamir_connect::common::envelope::ROLE_PUSH;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::server::conn_services::PushSink;
use shamir_query_types::subscription_wire::{decode_push, encode_push, SubscriptionPush};
use shamir_transport_tcp::framing::MAX_FRAME_SIZE_DEFAULT;
use tokio::io::{duplex as io_duplex, AsyncReadExt};

use crate::byte_budget::ByteBudget;
use crate::conn_limiter::ConnLimiter;
use crate::connection::handshake_budget;
use crate::framer::{CloseIntent, Framer, TcpFramer};
use crate::sync::connection::session::writer_task::run_writer_task;
use crate::sync::connection::support::push_sink::MpscPushSink;

// HIGH-1 compile-time invariants: pin the pre-auth frame ceiling at
// the spec §8 value and prove it stays strictly below the post-auth
// ceiling the request loop uses. `const` assertions trip at compile
// time so a future spec edit that weakens either bound fails the
// build, not just the test suite.
const _: () = assert!(
    MAX_PRE_AUTH_FRAME == 4 * 1024,
    "MAX_PRE_AUTH_FRAME must equal 4 KiB per spec §8",
);
const _: () = assert!(
    MAX_PRE_AUTH_FRAME < MAX_FRAME_SIZE_DEFAULT,
    "pre-auth ceiling must be strictly smaller than post-auth ceiling",
);

/// HIGH-1 regression: `run_handshake` must read pre-auth frames with
/// the 4 KiB ceiling, not the post-auth 16 MiB ceiling. The compile-
/// time `const` asserts above pin the constants; this runtime test
/// surfaces a human-readable failure when the bounds are tightened
/// or loosened in the future, and additionally documents the
/// resource-exhaustion budget.
#[test]
fn pre_auth_frame_budget_is_safe_for_ten_thousand_unauth_peers() {
    // Defense-in-depth: 10 000 concurrent unauthenticated peers
    // multiplied by the pre-auth cap must stay well under
    // commodity-server RAM. 10 000 × 4 KiB = 40 MiB, vs. the
    // 10 000 × 16 MiB = ~160 GiB that the old shape allowed.
    let max_unauth_memory = MAX_PRE_AUTH_FRAME.saturating_mul(10_000);
    assert!(
        max_unauth_memory < 128 * 1024 * 1024,
        "pre-auth cap × 10k connections should be under 128 MiB; got {}",
        max_unauth_memory,
    );
}

/// Spec §8 pure formula: `max(15 s, kdf_time × 5)`. The listener default in
/// these tests is time = 2 (floor → 15 s); a stored user with time = 8 must
/// get the full 40 s.
#[test]
fn handshake_budget_is_max_of_15s_and_kdf_time_times_5() {
    assert_eq!(handshake_budget(2), Duration::from_secs(15));
    assert_eq!(handshake_budget(1), Duration::from_secs(15));
    assert_eq!(handshake_budget(0), Duration::from_secs(15));
    assert_eq!(handshake_budget(8), Duration::from_secs(40));
    assert_eq!(handshake_budget(5), Duration::from_secs(25));
}

#[test]
fn capped_connection_samples_count_each_refusal_across_clones() {
    let limiter = ConnLimiter::new(1);
    let clone = limiter.clone();
    assert_eq!(limiter.cap(), 1);
    assert_eq!(limiter.live(), 0);
    assert_eq!(limiter.rejected_total(), 0);

    let guard = limiter.try_acquire().expect("first connection fits");
    assert_eq!(limiter.live(), 1);
    assert_eq!(limiter.rejected_total(), 0);

    assert!(clone.try_acquire().is_none());
    assert_eq!(limiter.rejected_total(), 1);
    assert!(limiter.try_acquire().is_none());
    assert_eq!(clone.rejected_total(), 2);
    assert_eq!(limiter.live(), 1);

    let other = ConnLimiter::new(1);
    assert_eq!(other.rejected_total(), 0);

    drop(guard);
    assert_eq!(limiter.live(), 0);
    assert_eq!(limiter.rejected_total(), 2);
}

#[test]
fn unlimited_connection_samples_track_live_without_refusals() {
    let limiter = ConnLimiter::new(0);
    assert_eq!(limiter.cap(), 0);
    assert_eq!(limiter.live(), 0);
    assert_eq!(limiter.rejected_total(), 0);

    let first = limiter.try_acquire().expect("first unlimited connection");
    let second = limiter.try_acquire().expect("second unlimited connection");
    assert_eq!(limiter.live(), 2);
    assert_eq!(limiter.rejected_total(), 0);

    drop(first);
    drop(second);
    assert_eq!(limiter.live(), 0);
    assert_eq!(limiter.rejected_total(), 0);
}

/// The ROLE_PUSH envelope of one push, WITHOUT its length prefix — the
/// independent wire oracle. The sink's input is the INNER bytes only
/// (`encode_push`); the writer adds `[4-byte len][0x92 ROLE_PUSH]`.
fn push_wire(push: &SubscriptionPush) -> Vec<u8> {
    let mut wire = vec![0x92, ROLE_PUSH];
    wire.extend(encode_push(push).expect("encode push"));
    wire
}

/// The production sink reserves the exact framed share, the writer holds
/// the charge across its parked write, releases after success AND after a
/// failed write, and the wire keeps the ROLE_PUSH envelope intact.
#[tokio::test]
async fn push_sink_reserves_and_the_writer_holds_the_charge_while_parked() {
    let push = SubscriptionPush::event(7, 1, vec![0x61]);
    // cap = 2f, so the session share is exactly one framed push.
    let wire = push_wire(&push);
    let f = wire.len() + 4;
    let budget = ByteBudget::new(Some(2 * f));
    let session = [0x2Au8; 32];
    // A pipe smaller than one frame: the writer must park mid-write.
    let (server, mut client) = io_duplex(8);
    let (_reader, mut writer_half) = TcpFramer::new(server).split();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let sink = MpscPushSink::new(tx.clone(), budget.clone(), session, MAX_FRAME_SIZE_DEFAULT);

    // Edge first: from an EMPTY ledger, f+1 (one data byte, same seq)
    // is refused while the slot stays free.
    let bigger = SubscriptionPush::event(7, 1, vec![0x61, 0x62]);
    assert_eq!(
        push_wire(&bigger).len() + 4,
        f + 1,
        "exactly one byte above"
    );
    assert!(sink
        .try_push(encode_push(&bigger).expect("encode"))
        .is_err());
    assert_eq!(budget.used(), 0, "the refusal charged nothing");
    assert_eq!(tx.capacity(), 1, "the slot was free");
    // Hold the ONLY slot with an uncharged permit: the queue is full while
    // the ledger stays empty.
    let slot = tx.try_reserve().expect("hold the only slot");
    assert_eq!(tx.capacity(), 0, "the held permit fills the queue");
    assert_eq!(budget.used(), 0, "a slot permit charges no bytes");
    // Prepare the exact share: the reservation happens at prepare time.
    let mut prepared = sink
        .prepare_push(encode_push(&push).expect("encode"))
        .expect("the exact framed share prepares");
    assert_eq!(budget.used(), f, "prepare charged once");
    // The held slot refuses the invocation, keeping the SAME charge.
    assert!(prepared().is_err(), "a full queue refuses");
    assert_eq!(budget.used(), f, "the refused retry kept its reservation");
    // Free the slot; the SAME prepared closure now enqueues, moving the
    // charge into the queued message.
    drop(slot);
    prepared().expect("the retained push enqueues on the freed slot");
    assert_eq!(budget.used(), f, "the charge moved into the queue");
    assert_eq!(tx.capacity(), 0, "the queued push fills the slot again");

    // One poll: the writer takes the queued frame and parks on the pipe.
    let mut writer = pin!(run_writer_task(
        &mut writer_half,
        &mut rx,
        None,
        Duration::from_secs(3600),
        Duration::from_secs(3600),
        CloseIntent::new(),
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(writer.as_mut().poll(&mut cx).is_pending());
    assert_eq!(budget.used(), f, "the guard stays charged while parked");
    assert_eq!(tx.capacity(), 1, "the writer has taken the queued frame");
    // While parked, a push that would overshoot the share is refused.
    assert!(sink
        .try_push(encode_push(&bigger).expect("encode"))
        .is_err());
    assert_eq!(budget.used(), f);

    // Drive writer and reader concurrently until the frame is fully read.
    let mut bytes = vec![0u8; f];
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            () = &mut writer => panic!("the writer must not end while rx lives"),
            read = client.read_exact(&mut bytes) => {
                read.expect("the frame drains");
            }
        }
    })
    .await
    .expect("the parked frame drains within the bound");
    let _ = writer.as_mut().poll(&mut cx);
    assert_eq!(budget.used(), 0, "the charge releases after the write");
    // The wire keeps ROLE_PUSH and matches the independent oracle exactly.
    assert_eq!(bytes[..4], (wire.len() as u32).to_be_bytes());
    assert_eq!(&bytes[4..], &wire[..], "canonical push round-trips");

    // A failed write releases too: push again, park, then drop the peer.
    sink.try_push(encode_push(&push).expect("encode"))
        .expect("the share is free again");
    assert!(writer.as_mut().poll(&mut cx).is_pending());
    drop(client);
    tokio::time::timeout(Duration::from_secs(5), writer.as_mut())
        .await
        .expect("the writer ends after its write fails");
    assert_eq!(budget.used(), 0, "a failed write must release its charge");
}

/// A full queue and a dropped receiver roll back immediately; a closed
/// queue refuses without charging. Purely synchronous.
#[test]
fn full_or_closed_queue_and_teardown_never_leak_reservations() {
    let push = SubscriptionPush::event(1, 1, vec![0x61]);
    let f = push_wire(&push).len() + 4;
    // cap = 4f, share 2f: each session could hold two pushes.
    let budget = ByteBudget::new(Some(4 * f));
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let a = MpscPushSink::new(
        tx.clone(),
        budget.clone(),
        [0x3Au8; 32],
        MAX_FRAME_SIZE_DEFAULT,
    );
    let b = MpscPushSink::new(
        tx.clone(),
        budget.clone(),
        [0x3Bu8; 32],
        MAX_FRAME_SIZE_DEFAULT,
    );

    a.try_push(encode_push(&push).expect("encode"))
        .expect("queued");
    assert_eq!(budget.used(), f);
    assert!(
        b.try_push(encode_push(&push).expect("encode")).is_err(),
        "a full queue refuses"
    );
    assert_eq!(budget.used(), f, "the full-queue refusal rolled back");
    // Dropping the receiver drops its queued message — and its guard — NOW.
    drop(rx);
    assert_eq!(
        budget.used(),
        0,
        "the discarded reservation released at once"
    );
    // The queue is closed; a push is refused and leaves nothing behind.
    assert!(b.try_push(encode_push(&push).expect("encode")).is_err());
    assert_eq!(budget.used(), 0);
    drop(tx);
    assert_eq!(budget.used(), 0);
}

/// Two DISTINCT queues and real writers share one budget: A parks unread on
/// its full share, B still sends, drains and releases over its own pipe,
/// and neither session can touch the other's half.
#[tokio::test]
async fn two_sessions_share_the_budget_and_pushes_arrive_contiguous() {
    let push = SubscriptionPush::event(9, 0, vec![0x62]);
    let f = push_wire(&push).len() + 4;
    // The cap derives from the exact framing: share 2f = two frames each.
    let budget = ByteBudget::new(Some(4 * f));
    let (server_a, client_a) = io_duplex(8);
    let (_reader_a, mut writer_a_half) = TcpFramer::new(server_a).split();
    let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(4);
    let sink_a = MpscPushSink::new(
        tx_a.clone(),
        budget.clone(),
        [0x4Au8; 32],
        MAX_FRAME_SIZE_DEFAULT,
    );
    for seq in 1..=2u64 {
        sink_a
            .try_push(encode_push(&SubscriptionPush::event(9, seq, vec![0x62])).expect("encode"))
            .expect("session A fills its own share");
    }
    assert_eq!(budget.used(), 2 * f);
    let writer_a = tokio::spawn(async move {
        run_writer_task(
            &mut writer_a_half,
            &mut rx_a,
            None,
            Duration::from_secs(3600),
            Duration::from_secs(3600),
            CloseIntent::new(),
        )
        .await;
    });

    // B works over its OWN queue, pipe and writer; A stays parked unread.
    let (server_b, mut client_b) = io_duplex(8);
    let (_reader_b, mut writer_b_half) = TcpFramer::new(server_b).split();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::channel(4);
    let sink_b = MpscPushSink::new(
        tx_b.clone(),
        budget.clone(),
        [0x4Bu8; 32],
        MAX_FRAME_SIZE_DEFAULT,
    );
    sink_b
        .try_push(encode_push(&SubscriptionPush::event(9, 1, vec![0x71])).expect("encode"))
        .expect("session B fits its own share");
    // A is share-full: not one more byte, while B's own half still works.
    assert!(sink_a
        .try_push(encode_push(&SubscriptionPush::event(9, 3, vec![0x62])).expect("encode"))
        .is_err());
    let reply = budget
        .try_acquire_for_session([0x4Bu8; 32], f)
        .expect("B's spare share admits a reply");
    assert!(budget.try_acquire_for_session([0x4Au8; 32], f).is_none());
    drop(reply);
    sink_b
        .try_push(encode_push(&SubscriptionPush::event(9, 2, vec![0x71])).expect("encode"))
        .expect("session B fills its own share");

    let writer_b = tokio::spawn(async move {
        run_writer_task(
            &mut writer_b_half,
            &mut rx_b,
            None,
            Duration::from_secs(3600),
            Duration::from_secs(3600),
            CloseIntent::new(),
        )
        .await;
    });
    let mut seqs = Vec::new();
    for _ in 0..2 {
        let mut len = [0u8; 4];
        client_b.read_exact(&mut len).await.expect("frame prefix");
        let mut wire = vec![0u8; u32::from_be_bytes(len) as usize];
        client_b.read_exact(&mut wire).await.expect("frame body");
        assert_eq!(&wire[..2], &[0x92, ROLE_PUSH]);
        seqs.push(decode_push(&wire[2..]).expect("decode").seq);
    }
    assert_eq!(seqs, vec![1, 2], "B's pushes arrive in queue order");

    // Join B WITHOUT holding strong senders: drop sink_b and tx_b; the
    // writer drains its queue, sees the closed channel and ends.
    drop(sink_b);
    drop(tx_b);
    tokio::time::timeout(Duration::from_secs(5), writer_b)
        .await
        .expect("B's writer joins")
        .expect("B's writer task");
    assert_eq!(budget.used(), 2 * f, "A still holds its parked share");
    // Cleanup A: dropping the peer fails its parked write and releases it.
    drop(client_a);
    drop(sink_a);
    drop(tx_a);
    tokio::time::timeout(Duration::from_secs(5), writer_a)
        .await
        .expect("A's writer joins after its write fails")
        .expect("A's writer task");
    assert_eq!(budget.used(), 0);
}

/// The prepared-push API: prepare reserves ONCE at prepare time, a full
/// queue retains the SAME buffer and charge across retries (only the slot
/// is re-contended), another session still admits on the shared queue, and
/// the successful retry hands the charge to the queued message. Through the
/// trait object, proving the API stays object-safe. Entirely synchronous.
#[test]
fn prepared_push_reserves_once_and_retries_only_the_slot() {
    let push = SubscriptionPush::event(3, 1, vec![0x61]);
    let f = push_wire(&push).len() + 4;
    // cap = 4f, each session's share 2f.
    let budget = ByteBudget::new(Some(4 * f));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let sink = Arc::new(MpscPushSink::new(
        tx.clone(),
        budget.clone(),
        [0x5Au8; 32],
        MAX_FRAME_SIZE_DEFAULT,
    ));
    let dyn_sink: Arc<dyn PushSink> = sink;
    let other = MpscPushSink::new(
        tx.clone(),
        budget.clone(),
        [0x5Bu8; 32],
        MAX_FRAME_SIZE_DEFAULT,
    );

    // Fill the single slot with an independently accounted message first.
    other
        .try_push(encode_push(&push).expect("encode"))
        .expect("the other session fills the slot");
    assert_eq!(budget.used(), f);

    let mut prepared = dyn_sink
        .prepare_push(encode_push(&push).expect("encode"))
        .expect("prepare reserves under its own session's share");
    assert_eq!(budget.used(), 2 * f, "both charges are live");

    // The queue is full: the closure refuses but keeps its buffer and
    // charge — the retry re-contends ONLY the slot.
    assert!(prepared().is_err(), "a full queue refuses");
    assert_eq!(budget.used(), 2 * f, "the refusal retained the reservation");
    assert!(
        budget
            .try_acquire_for_session([0x5Au8; 32], f + 1)
            .is_none(),
        "the prepared charge still occupies the session's share"
    );
    // The other session still has room under its OWN share.
    let spare = budget
        .try_acquire_for_session([0x5Bu8; 32], f)
        .expect("the other session's spare share admits more");
    drop(spare);
    assert_eq!(budget.used(), 2 * f);

    // Draining the other session's message frees the slot AND its charge.
    assert!(rx.try_recv().is_ok());
    assert_eq!(budget.used(), f, "only the prepared charge remains");
    // The freed slot admits the SAME prepared push — no re-serialization,
    // no second reservation.
    prepared().expect("the retained push enqueues on the freed slot");
    assert_eq!(budget.used(), f, "the charge moved into the queue");
    let queued = rx.try_recv().expect("the retried push is queued");
    drop(queued);
    assert_eq!(budget.used(), 0, "teardown released the retried push");

    // Dropping a never-enqueued prepared push releases its reservation.
    let unused = dyn_sink
        .prepare_push(encode_push(&push).expect("encode"))
        .expect("prepare");
    drop(unused);
    assert_eq!(budget.used(), 0);
}

/// Prepare-time refusal (budget or decode) drops the input frame and
/// charges nothing. Synchronous.
#[test]
fn refused_prepare_charges_nothing_and_drops_the_frame() {
    let push = SubscriptionPush::event(3, 1, vec![0x61]);
    let f = push_wire(&push).len() + 4;
    let budget = ByteBudget::new(Some(2 * f));
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let sink = MpscPushSink::new(tx, budget.clone(), [0x6Au8; 32], MAX_FRAME_SIZE_DEFAULT);

    // One byte over the session share: refused at prepare time.
    let bigger = SubscriptionPush::event(3, 1, vec![0x61, 0x62]);
    assert_eq!(push_wire(&bigger).len() + 4, f + 1);
    assert!(sink
        .prepare_push(encode_push(&bigger).expect("encode"))
        .is_err());
    assert_eq!(budget.used(), 0, "a refused prepare charged nothing");

    // The exact share prepares (the closure stays uninvoked); a malformed
    // inner frame is refused before any reservation.
    let prepared = sink
        .prepare_push(encode_push(&push).expect("encode"))
        .expect("prepare");
    assert_eq!(budget.used(), f);
    // 0xc1 is never valid msgpack: decode fails before any reservation.
    assert!(sink.prepare_push(vec![0xc1]).is_err());
    assert_eq!(budget.used(), f, "the earlier charge is untouched");
    drop(prepared);
    assert_eq!(budget.used(), 0);
}

/// A push over the frame of the writer is refused before it is charged; one that
/// fills the frame goes out.
#[test]
fn a_push_without_room_in_a_frame_is_refused_and_not_charged() {
    let push = SubscriptionPush::event(3, 1, vec![0x61]);
    let max_frame = push_wire(&push).len();
    let budget = ByteBudget::new(Some(1024 * 1024));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let sink = MpscPushSink::new(tx, budget.clone(), [0x7Au8; 32], max_frame);

    let fits = encode_push(&push).expect("encode");
    assert_eq!(sink.max_push_bytes(), Some(fits.len()));
    let longer = SubscriptionPush::event(3, 1, vec![0x61, 0x62]);
    let longer = encode_push(&longer).expect("encode");
    assert_eq!(longer.len(), fits.len() + 1);

    assert!(sink.try_push(longer).is_err());
    assert_eq!(budget.used(), 0);
    assert!(rx.try_recv().is_err(), "nothing reaches the writer");
    sink.try_push(fits).expect("a push that fills the frame");
    assert!(rx.try_recv().is_ok());
}
