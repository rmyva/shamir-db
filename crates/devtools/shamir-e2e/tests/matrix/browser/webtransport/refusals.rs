//! What the browser-profile QUIC listener refuses: origins, paths, streams and
//! datagrams a session does not grant, and sessions that never start.

use futures::FutureExt;
use quinn::VarInt;
use shamir_server::config::Config;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use web_transport_proto::http::StatusCode;

use super::client::{closed_with, connect, login, quic, AWAIT, PATH};
use crate::common::{boot, boot_with, BROWSER_ORIGIN, SECOND_BROWSER_ORIGIN};

const NO_ERROR: u64 = 0x100;
const GENERAL_PROTOCOL_ERROR: u64 = 0x101;
const STREAM_CREATION_ERROR: u64 = 0x103;
const MESSAGE_ERROR: u64 = 0x10e;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_origin_and_the_path_are_checked() {
    let matrix = boot().await;
    let cases = [
        (PATH, None, StatusCode::FORBIDDEN),
        (PATH, Some("https://evil.example"), StatusCode::FORBIDDEN),
        ("/shamir/v1", Some(BROWSER_ORIGIN), StatusCode::NOT_FOUND),
    ];

    for (path, origin, status) in cases {
        let session = connect(matrix.quic_browser, path, origin).await;
        assert_eq!(session.status, status, "{path} {origin:?}");
        assert_eq!(closed_with(&session.connection).await, NO_ERROR);
    }
    let second = connect(matrix.quic_browser, PATH, Some(SECOND_BROWSER_ORIGIN)).await;
    assert_eq!(second.status, StatusCode::OK);
    second.connection.close(0u32.into(), b"");
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_stream_is_not_granted_to_a_session() {
    let matrix = boot().await;
    let (session, _stream, _held) = login(matrix.quic_browser).await;

    assert!(session.connection.open_bi().now_or_never().is_none());

    session.connection.close(0u32.into(), b"");
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_unidirectional_session_stream_closes_the_connection() {
    let matrix = boot().await;
    let (session, _stream, _held) = login(matrix.quic_browser).await;

    let mut uni = session.connection.open_uni().await.expect("uni stream");
    // Stream type 0x54 (a WebTransport stream) and session id 0.
    uni.write_all(&[0x40, 0x54, 0x00]).await.expect("write");

    assert_eq!(
        closed_with(&session.connection).await,
        STREAM_CREATION_ERROR
    );
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_datagram_closes_the_connection() {
    let matrix = boot().await;
    let (session, _stream, _held) = login(matrix.quic_browser).await;

    session
        .connection
        .send_datagram(vec![0u8; 16].into())
        .expect("send datagram");

    assert_eq!(
        closed_with(&session.connection).await,
        GENERAL_PROTOCOL_ERROR
    );
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_of_no_session_closes_the_connection() {
    let matrix = boot().await;
    let session = connect(matrix.quic_browser, PATH, Some(BROWSER_ORIGIN)).await;

    let (mut send, _recv) = session.connection.open_bi().await.expect("stream");
    // The signal of a WebTransport stream, then a session that does not exist.
    send.write_all(&[0x40, 0x41, 0x08]).await.expect("write");

    assert_eq!(
        closed_with(&session.connection).await,
        GENERAL_PROTOCOL_ERROR
    );
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hostile_bytes_end_the_connection_and_leave_the_server_serving() {
    // Far beyond the waits below: the server must refuse, not time out.
    let matrix = boot_with(|config: &mut Config| {
        config.security.connection.auth_init_timeout_ms = 600_000;
    })
    .await;

    // Instead of a CONNECT request: a HEADERS frame declaring 1 GiB.
    let connection = quic(matrix.quic_browser).await;
    let (mut request, _response) = connection.open_bi().await.expect("stream");
    request
        .write_all(&[0x01, 0xc0, 0, 0, 0, 0x40, 0, 0, 0])
        .await
        .expect("write");
    assert_eq!(closed_with(&connection).await, MESSAGE_ERROR);

    // On the session's stream: a frame that declares 16 MiB before the login.
    let session = connect(matrix.quic_browser, PATH, Some(BROWSER_ORIGIN)).await;
    let mut stream = session.stream().await;
    stream
        .write_all(&[0x01, 0x00, 0x00, 0x00])
        .await
        .expect("write");
    let mut reply = Vec::new();
    // An error is an end too.
    let _ = tokio::time::timeout(AWAIT, stream.read_to_end(&mut reply))
        .await
        .expect("the server ends the stream");

    let (session, _stream, _held) = login(matrix.quic_browser).await;
    session.connection.close(VarInt::from_u32(0), b"");
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_that_never_opens_its_stream_is_closed() {
    let matrix = boot_with(|config: &mut Config| {
        config.security.connection.auth_init_timeout_ms = 1_000;
    })
    .await;
    let session = connect(matrix.quic_browser, PATH, Some(BROWSER_ORIGIN)).await;
    assert_eq!(session.status, StatusCode::OK);

    assert_eq!(closed_with(&session.connection).await, NO_ERROR);
    matrix.shutdown().await;
}
