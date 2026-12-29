use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;

use super::support::{listener, pair, streams, tls, webtransport_pair};
use crate::limits;
use crate::{QuicConnection, QuicListener, QuicStream};

/// Bytes the login lets through, more than the connection and the stream
/// window each hold: it passes only once both are widened and the server reads.
const AFTER_LOGIN_BYTES: usize = 6 * 1024 * 1024;

/// The bound before the login holds while the server reads nothing, and the
/// login widens it (native listener).
#[tokio::test]
async fn a_peer_sends_only_the_pre_login_window_ahead_of_the_reader() {
    let (listener, addr) = listener();
    let (client, server) = pair(&listener, addr).await;
    // `streams` writes and reads first: the server's accept cannot deadlock.
    let (client_stream, server_stream) = streams(&client, &server).await;
    holds_until_the_lift(client_stream, server_stream, &server).await;
}

/// The same bound before the login, and the same widening after it, on the
/// stream of a WebTransport session a real browser client drives.
#[tokio::test]
async fn the_browser_listener_holds_the_window_until_the_login() {
    let listener =
        QuicListener::bind_webtransport("127.0.0.1:0".parse().unwrap(), &tls()).expect("bind");
    let addr = listener.local_addr().expect("address");
    let (client_stream, server_stream, _connect, _held, server) =
        webtransport_pair(&listener, addr).await;
    holds_until_the_lift(client_stream, server_stream, &server).await;
}

/// Writes until the peer stops taking bytes; returns how much it took.
async fn taken_until_blocked(stream: &mut QuicStream) -> usize {
    let chunk = vec![7u8; 1024];
    let mut taken = 0usize;
    loop {
        let bound = if taken < 32 * 1024 { 30 } else { 2 };
        match tokio::time::timeout(Duration::from_secs(bound), stream.write(&chunk)).await {
            Ok(Ok(n)) if n > 0 => taken += n,
            Ok(Ok(_)) => panic!("a zero-byte write"),
            Ok(Err(error)) => panic!("write failed: {error}"),
            Err(_) => return taken,
        }
    }
}

/// The peer takes some of the pre-login bound and not a byte more; the lift
/// alone grants another MiB, with no reader yet; then the server reads, and
/// [`AFTER_LOGIN_BYTES`] more pass.
async fn holds_until_the_lift(
    mut client_stream: QuicStream,
    mut server_stream: QuicStream,
    server: &QuicConnection,
) {
    let held = taken_until_blocked(&mut client_stream).await;
    assert!(
        held > 0 && held <= 64 * 1024,
        "{held} bytes taken under the pre-login bound"
    );
    assert!(held >= 32 * 1024, "the bound is not a small window: {held}");

    server.lift_receive_window();
    // The lift alone must grant credit: a MiB more passes, the reader idle.
    let widened = vec![7u8; 1024 * 1024];
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut sent = 0usize;
        while sent < widened.len() {
            sent += client_stream.write(&widened[sent..]).await.expect("write");
        }
    })
    .await
    .expect("the lift widened the window");

    let total = held + widened.len() + AFTER_LOGIN_BYTES;
    let reader = tokio::spawn(async move {
        let mut read_total = 0usize;
        let mut buf = vec![0u8; 256 * 1024];
        while read_total < total {
            let read = tokio::time::timeout(Duration::from_secs(60), server_stream.read(&mut buf))
                .await
                .expect("a read")
                .expect("read");
            assert!(read > 0, "the stream ended at {read_total} of {total}");
            read_total += read;
        }
    });
    let tail = vec![7u8; AFTER_LOGIN_BYTES];
    tokio::time::timeout(Duration::from_secs(60), async {
        let mut sent = 0usize;
        while sent < tail.len() {
            sent += client_stream.write(&tail[sent..]).await.expect("write");
        }
    })
    .await
    .expect("the reader drains");
    drop(client_stream);
    tokio::time::timeout(Duration::from_secs(60), reader)
        .await
        .expect("drained")
        .expect("reader task");
}

#[tokio::test]
async fn a_stopped_endpoint_is_bound_again_on_the_same_address() {
    let (listener, addr) = listener();
    let before = pair(&listener, addr).await;
    listener.stop();
    assert!(listener.accept().await.is_none());
    // A connection still held keeps the old socket.
    drop(before);

    let rebound = tokio::time::timeout(
        Duration::from_secs(60),
        listener.rebind(Duration::from_millis(50), |_| {}),
    )
    .await
    .expect("rebound");
    assert_eq!(rebound.local_addr().expect("address"), addr);
    let (client, server) = pair(&rebound, addr).await;
    let _streams = streams(&client, &server).await;
}

/// A draft version is answered with Version Negotiation that offers v1.
#[tokio::test]
async fn only_quic_v1_is_served() {
    const DRAFT_29: u32 = 0xff00_001d;
    let (_listener, addr) = listener();
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    // A long-header Initial: version, two 8-byte connection ids, padding.
    let mut initial = vec![0xc0];
    initial.extend_from_slice(&DRAFT_29.to_be_bytes());
    for id in [[1u8; 8], [2u8; 8]] {
        initial.push(8);
        initial.extend_from_slice(&id);
    }
    initial.resize(1200, 0);
    socket.send_to(&initial, addr).await.expect("send");

    let mut reply = [0u8; 1500];
    let (len, _) = tokio::time::timeout(Duration::from_secs(20), socket.recv_from(&mut reply))
        .await
        .expect("a Version Negotiation packet")
        .expect("receive");
    assert_eq!(reply[1..5], [0; 4], "not Version Negotiation");
    // Header: flags, version 0, then both ids with their lengths.
    let ids = 5 + 1 + 8 + 1 + 8;
    let offered: Vec<u32> = reply[ids..len]
        .chunks_exact(4)
        .map(|v| u32::from_be_bytes(v.try_into().expect("four bytes")))
        .collect();
    assert!(offered.contains(&limits::QUIC_V1), "{offered:x?}");
    assert!(
        offered.iter().all(|v| v & 0xff00_0000 != 0xff00_0000),
        "{offered:x?}"
    );
}
