//! A session over the browser-profile QUIC listener (WebTransport, binding
//! mode 0x02).

use shamir_client::Client;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_transport_tcp::{read_frame, write_frame};

use super::client::{closed_with, login, Stream, AWAIT};
use crate::common::{boot, options, NUM_PING, NUM_PONG};

async fn ping(stream: &mut Stream, request: Vec<u8>) {
    write_frame(stream, &request).await.expect("write ping");
    let reply = tokio::time::timeout(AWAIT, read_frame(stream, 64 * 1024))
        .await
        .expect("a reply")
        .expect("read reply");
    let envelope = ResponseEnvelope::from_msgpack(&reply).expect("response envelope");
    assert_eq!(envelope.res, NUM_PONG);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_webtransport_session_logs_in_and_serves_requests() {
    let matrix = boot().await;
    let (session, mut stream, held) = login(matrix.quic_browser).await;

    for request_id in 1..=3 {
        ping(&mut stream, held.request(request_id, NUM_PING.to_vec())).await;
    }

    session.connection.close(0u32.into(), b"");
    matrix.shutdown().await;
}

/// The client ends the session by finishing its CONNECT stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ending_the_request_stream_ends_the_connection() {
    let matrix = boot().await;
    let (mut session, _stream, _held) = login(matrix.quic_browser).await;

    session.request.finish().expect("finish");

    assert_eq!(closed_with(&session.connection).await, 0x100);
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopping_server_closes_the_webtransport_session() {
    let matrix = boot().await;
    let (session, _stream, _held) = login(matrix.quic_browser).await;

    matrix.shutdown().await;

    assert_eq!(closed_with(&session.connection).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_native_client_does_not_speak_to_the_browser_listener() {
    let matrix = boot().await;

    let refused = Client::connect_quic(options(matrix.quic_browser)).await;

    assert!(refused.is_err(), "ALPN differs");
    matrix.shutdown().await;
}
