//! Assembled reader-oracle: the real `reader_task` over a duplex stream
//! with the real subscription registry. Covers report 451 lane-2 stage 3:
//! two active subs plus an in-flight ordinary reply, pre-ack Event/Ready,
//! equal-seq Gap→Closed, a terminal control without a following Closed,
//! invalid and over-limit frames. Asserts no lost Gap, no mistaken
//! response, no hang and no registry residue.

use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
use shamir_transport_tcp::framing::write_frame;

use crate::client::subscription::{PushSender, SubEnd};
use crate::client::{reader_task, Lifecycle, LifecycleHooks, ShutdownGuard};
use crate::error::{ClientError, CloseCause};

const WAIT: Duration = Duration::from_secs(2);

fn make_state() -> Lifecycle {
    Lifecycle::new()
}

fn spawn_reader(reader: tokio::io::DuplexStream, state: &Lifecycle) -> tokio::task::JoinHandle<()> {
    let guard = ShutdownGuard::new(state.clone());
    tokio::spawn(reader_task(
        reader,
        state.clone(),
        guard,
        LifecycleHooks::default(),
    ))
}

fn register_pending(
    state: &Lifecycle,
    rid: u32,
) -> oneshot::Receiver<Result<Vec<u8>, ClientError>> {
    let (tx, rx) = oneshot::channel();
    let _ = state.pending.map.insert_sync(rid, tx);
    rx
}

/// Create a handle-shaped route for `sub`: the live channel sender plus
/// its termination channel, registered in the state's registry.
type SubRoute = (
    PushSender,
    mpsc::Receiver<PushEnvelope>,
    oneshot::Receiver<SubEnd>,
);

fn register_sub(state: &Lifecycle, sub: u64) -> SubRoute {
    let (tx, rx) = mpsc::channel(256);
    let (term_tx, term_rx) = oneshot::channel();
    let _ = state.subs.register(sub, tx.clone(), term_tx);
    (tx, rx, term_rx)
}

async fn write_reply_response(writer: &mut (impl AsyncWriteExt + Unpin), rid: u32, payload: &[u8]) {
    assert!(rid < 128 && payload.len() < 256, "fixture uses fixint/bin8");
    let mut bytes = vec![0x93, 0x01, rid as u8, 0xc4, payload.len() as u8];
    bytes.extend_from_slice(payload);
    write_frame(writer, &bytes).await.expect("write_frame");
}

async fn write_raw(writer: &mut (impl AsyncWriteExt + Unpin), bytes: &[u8]) {
    write_frame(writer, bytes).await.unwrap_or_else(|e| {
        panic!(
            "write_frame: {e} (frame={:?})",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        )
    });
}

/// §2 numeric outer frames used across the oracles.
mod frames {
    pub const EVENT_SUB1_SEQ2: &[u8] = &[
        0x92, 0x03, 0x84, 0x00, 0x00, 0x01, 0x01, 0x02, 0x02, 0x03, 0xc4, 0x03, 0x01, 0x02, 0x03,
    ];
    pub const READY_SUB2: &[u8] = &[0x92, 0x03, 0x83, 0x00, 0x03, 0x01, 0x02, 0x02, 0x05];
    pub const GAP_SUB1_SEQ7_AT9: &[u8] = &[
        0x92, 0x03, 0x84, 0x00, 0x01, 0x01, 0x01, 0x02, 0x07, 0x04, 0x09,
    ];
    pub const CLOSED_SUB1_SEQ7: &[u8] = &[0x92, 0x03, 0x83, 0x00, 0x04, 0x01, 0x01, 0x02, 0x07];
    pub const SLOW_CONSUMER_SUB3: &[u8] = &[0x92, 0x03, 0x83, 0x00, 0x02, 0x01, 0x03, 0x02, 0x01];
    pub const UNKNOWN_KIND: &[u8] = &[0x92, 0x03, 0x83, 0x00, 0x05, 0x01, 0x01, 0x02, 0x02];
    pub const EVENT_UNKNOWN_KIND_DATA: &[u8] = &[
        0x92, 0x03, 0x84, 0x00, 0x00, 0x01, 0x01, 0x02, 0x02, 0x03, 0x93, 0x01, 0x02, 0x03,
    ];
}

/// Pre-ack Event/Ready for two subs plus an in-flight ordinary reply: the
/// pushes buffer early, are flushed FIFO on registration and precede any
/// later live push; the rid response is NOT mistaken for a push and the
/// pushes are NOT mistaken for the response.
#[tokio::test]
async fn two_subs_pending_rid_and_pre_ack_pushes() {
    let state = make_state();
    let reply = register_pending(&state, 41);
    let (mut writer, reader) = tokio::io::duplex(4096);
    let task = spawn_reader(reader, &state);

    // Pushes BEFORE the ack (early buffering) for both subs.
    write_raw(&mut writer, frames::EVENT_SUB1_SEQ2).await;
    write_raw(&mut writer, frames::READY_SUB2).await;
    // The ordinary reply rides the same multiplexed connection.
    write_reply_response(&mut writer, 41, b"db-body").await;

    // Register BEFORE the writer closes: the early buffers flush FIFO into
    // the fresh channels on registration.
    let (_tx1, mut rx1, _t1) = register_sub(&state, 1);
    let (_tx2, mut rx2, _t2) = register_sub(&state, 2);
    writer.shutdown().await.expect("shutdown writer");

    let delivered = tokio::time::timeout(WAIT, async {
        let first = rx1.recv().await.expect("sub1 event");
        let second = rx2.recv().await.expect("sub2 ready");
        let response = reply.await.expect("reply").expect("payload");
        (first, second, response)
    })
    .await
    .expect("no hang");
    let (event, ready, response) = delivered;
    assert_eq!(event.push, PushKind::Event);
    assert_eq!(event.sub, 1);
    assert_eq!(event.seq, 2);
    assert_eq!(event.data.as_deref(), Some(&[1u8, 2, 3][..]));
    assert_eq!(ready.push, PushKind::Ready);
    assert_eq!(ready.sub, 2);
    assert_eq!(response, b"db-body");
    task.await.expect("reader_task panicked");
}

/// Equal-seq Gap→Closed on one sub: the Gap must NOT be erased by the
/// terminal signal — both arrive, in order, same seq.
#[tokio::test]
async fn equal_seq_gap_then_closed_both_delivered() {
    let state = make_state();
    let (mut writer, reader) = tokio::io::duplex(4096);
    let task = spawn_reader(reader, &state);
    let (tx, mut rx, _t) = register_sub(&state, 1);
    // Mirror the real client: only the registry holds a live sender (the
    // handle owns a Weak), so the drain can end the channel.
    drop(tx);

    write_raw(&mut writer, frames::GAP_SUB1_SEQ7_AT9).await;
    write_raw(&mut writer, frames::CLOSED_SUB1_SEQ7).await;
    writer.shutdown().await.expect("shutdown writer");

    let (gap, closed) = tokio::time::timeout(WAIT, async {
        let gap = rx.recv().await.expect("gap delivered");
        let closed = rx.recv().await.expect("closed delivered");
        (gap, closed)
    })
    .await
    .expect("no lost gap");
    assert_eq!(gap.push, PushKind::Gap);
    assert_eq!(gap.seq, 7);
    assert_eq!(gap.gap_at, Some(9));
    assert_eq!(closed.push, PushKind::Closed);
    assert_eq!(closed.seq, 7);
    // The route was retired behind the frame: the stream ends.
    assert_eq!(rx.recv().await, None);
    task.await.expect("reader_task panicked");
}

/// A terminal SlowConsumer without a following Closed: delivered, and the
/// stream ends cleanly on connection close (drain, cause present, no hang).
#[tokio::test]
async fn terminal_without_closed_drains_with_cause() {
    let state = make_state();
    let (mut writer, reader) = tokio::io::duplex(4096);
    let task = spawn_reader(reader, &state);
    let (tx, mut rx, term) = register_sub(&state, 3);
    // Mirror the real client: only the registry holds a live sender (the
    // handle owns a Weak), so the drain can end the channel.
    drop(tx);

    write_raw(&mut writer, frames::SLOW_CONSUMER_SUB3).await;
    writer.shutdown().await.expect("shutdown writer");

    tokio::time::timeout(WAIT, async {
        let sc = rx.recv().await.expect("slow consumer delivered");
        assert_eq!(sc.push, PushKind::SlowConsumer);
        // Connection terminal: the channel drains (recv → None) and the
        // termination cause is published.
        assert!(rx.recv().await.is_none());
        let cause = term.await.expect("termination cause");
        assert_eq!(cause, SubEnd::Connection(CloseCause::PeerEof));
    })
    .await
    .expect("no hang");
    task.await.expect("reader_task panicked");
}

/// An invalid numeric push (unknown kind) must terminate the connection
/// with a protocol cause, drain the pending waiter and leave NO registry
/// residue; the follow-up frames are never decoded.
#[tokio::test]
async fn invalid_push_closes_connection_without_residue() {
    let state = make_state();
    let reply = register_pending(&state, 9);
    let (mut writer, reader) = tokio::io::duplex(4096);
    let task = spawn_reader(reader, &state);
    let (tx, mut rx, _t) = register_sub(&state, 1);
    // Mirror the real client: only the registry holds a live sender, so
    // the terminal drain can end the channel.
    drop(tx);

    write_raw(&mut writer, frames::UNKNOWN_KIND).await;
    write_raw(&mut writer, frames::EVENT_SUB1_SEQ2).await;
    write_reply_response(&mut writer, 9, b"late-body").await;

    tokio::time::timeout(WAIT, async {
        let outcome = reply.await.expect("waiter drained");
        assert!(
            matches!(
                outcome,
                Err(ClientError::ConnectionClosed(CloseCause::Protocol(_), _))
            ),
            "expected protocol close, got {outcome:?}"
        );
        // The channel ends with the terminal drain; no event leaks through.
        assert!(rx.recv().await.is_none());
    })
    .await
    .expect("no hang");
    task.await.expect("reader_task panicked");
    assert!(state.subs.is_empty(), "registry residue after shutdown");
    assert!(!state.subs.contains(&1));
}

/// Over-limit: 257 unregistered pushes for one sub hit the per-sub early
/// cap of 256 with drop-new; registration flushes exactly 256 in order
/// and the aggregate early budget returns to zero.
#[tokio::test]
async fn early_cap_drop_new_preserves_fifo_prefix() {
    let state = make_state();
    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    let task = spawn_reader(reader, &state);

    // Track the write progress: a mid-loop transport failure (the peer's
    // read half dropped = the reader task ended early) MUST name how far
    // the stream got and WHY the reader terminated.
    for seq in 0..257u64 {
        // `[3, {0: Event, 1: 5, 2: seq, 3: bin([seq low byte])}]`.
        let seq_bytes = if seq < 128 {
            vec![seq as u8]
        } else {
            vec![0xcd, (seq >> 8) as u8, seq as u8]
        };
        let mut frame = vec![0x92, 0x03, 0x84, 0x00, 0x00, 0x01, 0x05, 0x02];
        frame.extend_from_slice(&seq_bytes);
        frame.extend_from_slice(&[0x03, 0xc4, 0x01, seq as u8]);
        write_raw(&mut writer, &frame).await;
    }

    // Barrier: the reader handles frames strictly in order, so an ordinary
    // reply written AFTER the 257 events is delivered only once every event
    // was buffered early or dropped (without it the single-threaded test
    // registers the sub before the reader ran at all and sees 257 live pushes).
    let barrier = register_pending(&state, 99);
    write_reply_response(&mut writer, 99, b"barrier").await;
    tokio::time::timeout(WAIT, barrier)
        .await
        .expect("barrier reply timeout")
        .expect("barrier reply dropped")
        .expect("barrier reply is a success");

    // Register BEFORE the writer closes so the early buffer flushes.
    let (tx, mut rx, _t) = register_sub(&state, 5);
    // Mirror the real client: only the registry holds a live sender, so
    // the flush drains to completion and the channel can end.
    drop(tx);
    writer.shutdown().await.expect("shutdown writer");

    tokio::time::timeout(WAIT, async {
        let mut seqs = Vec::new();
        while let Some(env) = rx.recv().await {
            seqs.push(env.seq);
        }
        // The FIRST 256 (FIFO prefix, drop-new past the cap).
        assert_eq!(
            seqs.len(),
            256,
            "expected exactly the 256-frame prefix, got {seqs:?} (bounded: first={:?} last={:?})",
            seqs.first(),
            seqs.last()
        );
        assert_eq!(seqs.first(), Some(&0), "first seq, got {seqs:?}");
        assert_eq!(
            seqs.last(),
            Some(&255),
            "last seq of the prefix, got {seqs:?}"
        );
    })
    .await
    .expect("no hang");
    task.await.expect("reader_task panicked");
    assert_eq!(state.subs.early_total(), 0, "early budget leak");
    assert_eq!(state.subs.debug_early_total(), 0);
}

/// A malformed Event `data` (array instead of bin) is a frame-level
/// refusal: the connection closes with a protocol cause and the earlier
/// valid frames stay delivered (nothing is retroactively dropped).
#[tokio::test]
async fn malformed_data_frame_closes_and_preserves_earlier_frames() {
    let state = make_state();
    let (mut writer, reader) = tokio::io::duplex(4096);
    let task = spawn_reader(reader, &state);
    let (tx, mut rx, _t) = register_sub(&state, 1);
    // Mirror the real client: only the registry holds a live sender, so
    // the terminal drain can end the channel.
    drop(tx);

    write_raw(&mut writer, frames::EVENT_SUB1_SEQ2).await;
    write_raw(&mut writer, frames::EVENT_UNKNOWN_KIND_DATA).await;

    tokio::time::timeout(WAIT, async {
        let event = rx.recv().await.expect("earlier event survives");
        assert_eq!(event.seq, 2);
        // Then the terminal drain closes the channel.
        assert!(rx.recv().await.is_none());
    })
    .await
    .expect("no hang");
    task.await.expect("reader_task panicked");
}

/// The server may end the link while the client is closing it: the cause is
/// then the close, not a loss.
#[tokio::test]
async fn a_close_the_caller_began_is_not_reported_as_a_loss() {
    let state = make_state();
    let (mut writer, reader) = tokio::io::duplex(4096);
    let task = spawn_reader(reader, &state);
    let (_tx, _rx, term) = register_sub(&state, 3);

    state.begin_close();
    writer.shutdown().await.expect("shutdown writer");

    let cause = tokio::time::timeout(WAIT, term)
        .await
        .expect("no hang")
        .expect("termination cause");
    assert_eq!(cause, SubEnd::Connection(CloseCause::LocalClose));
    task.await.expect("reader_task panicked");
}
