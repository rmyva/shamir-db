use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;

use super::support::{listener, pair, streams};
use crate::limits;

/// The bound before the login is exact while the server reads nothing, and the
/// login widens it.
#[tokio::test]
async fn a_peer_sends_only_the_pre_login_window_ahead_of_the_reader() {
    let (listener, addr) = listener();
    let (client, server) = pair(&listener, addr).await;
    let mut stream = client.open_stream().await.expect("open");
    let window = vec![7u8; limits::PRE_LOGIN_RECEIVE_WINDOW as usize];
    tokio::time::timeout(Duration::from_secs(30), stream.write_all(&window))
        .await
        .expect("the window itself is granted")
        .expect("write");
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.write_all(&[7]))
            .await
            .is_err(),
        "one byte above the window was taken"
    );

    server.lift_receive_window();
    let more = vec![7u8; 1024 * 1024];
    tokio::time::timeout(Duration::from_secs(30), stream.write_all(&more))
        .await
        .expect("the login widens the window")
        .expect("write");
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
