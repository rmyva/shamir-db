//! The shared budget of request bodies, at the admission and at the TCP reader.

use std::time::Duration;

use tokio::io::{duplex, AsyncWriteExt};

use crate::byte_budget::ByteBudget;
use crate::connection::{RequestBudget, UNCHARGED_REQUEST_BYTES};
use crate::framer::{FrameReader, Framer, FramerError, TcpFramer};

const BIG: usize = UNCHARGED_REQUEST_BYTES + 1;

fn budget(cap: usize, wait: Duration) -> (ByteBudget, RequestBudget) {
    let bytes = ByteBudget::new(Some(cap));
    (bytes.clone(), RequestBudget::new(bytes, wait))
}

#[tokio::test(start_paused = true)]
async fn small_bodies_are_free_and_big_ones_wait_or_are_refused() {
    let (bytes, request) = budget(BIG, Duration::from_secs(1));
    let held = request.admit(BIG).await.unwrap().unwrap();
    assert_eq!(bytes.used(), BIG);
    // Neither an empty nor a largest-uncharged body waits for the big one.
    assert!(request.admit(0).await.unwrap().is_none());
    assert!(request
        .admit(UNCHARGED_REQUEST_BYTES)
        .await
        .unwrap()
        .is_none());
    assert!(matches!(request.admit(BIG).await, Err(FramerError::Busy)));
    drop(held);
    assert!(request.admit(BIG).await.unwrap().is_some());
    assert_eq!(bytes.used(), 0);
}

/// The old reader took the whole body into memory whatever else was held.
#[tokio::test(start_paused = true)]
async fn the_tcp_reader_leaves_the_body_on_the_wire_without_room() {
    let (bytes, request) = budget(BIG, Duration::from_secs(1));
    let _held = bytes.acquire(BIG).await;
    let (server, mut client) = duplex(4 * BIG);
    let (mut reader, _writer) = TcpFramer::new(server).split();
    client.write_all(&(BIG as u32).to_be_bytes()).await.unwrap();
    client.write_all(&vec![0; BIG]).await.unwrap();
    let mut buf = Vec::new();
    let refused = reader.read_frame_admitted(BIG, &mut buf, &request).await;
    assert!(matches!(refused, Err(FramerError::Busy)));
    assert!(buf.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_charged_body_is_held_until_dropped_and_must_arrive_in_time() {
    let (bytes, request) = budget(4 * BIG, Duration::from_secs(1));
    let (server, mut client) = duplex(4 * BIG);
    let (mut reader, _writer) = TcpFramer::new(server).split();
    client.write_all(&(BIG as u32).to_be_bytes()).await.unwrap();
    client.write_all(&vec![7; BIG]).await.unwrap();
    let mut buf = Vec::new();
    let guard = reader
        .read_frame_admitted(BIG, &mut buf, &request)
        .await
        .unwrap();
    assert_eq!((buf.len(), bytes.used()), (BIG, BIG));
    drop(guard);
    assert_eq!(bytes.used(), 0);

    // A header without its body gives the bytes back at the deadline.
    client.write_all(&(BIG as u32).to_be_bytes()).await.unwrap();
    let stalled = reader.read_frame_admitted(BIG, &mut buf, &request).await;
    assert!(matches!(stalled, Err(FramerError::Io(_))));
    assert_eq!(bytes.used(), 0);
}
