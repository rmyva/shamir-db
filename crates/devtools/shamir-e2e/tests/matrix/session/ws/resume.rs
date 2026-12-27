//! Session reconnect over WebSocket, and across TCP and WebSocket (both
//! bind the TLS exporter).

use shamir_client::Client;

use crate::common::{boot, exercise, options, reconnect_options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_over_websocket_after_a_websocket_session() {
    let matrix = boot().await;

    let first = Client::connect_ws(options(matrix.ws))
        .await
        .expect("connect_ws");
    let resumed = first
        .reconnect_ws(reconnect_options(matrix.ws))
        .await
        .expect("reconnect_ws");
    assert_eq!(resumed.server_pub_key_pin(), first.server_pub_key_pin());
    exercise(&resumed, "resumed_ws").await;

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tcp_session_reconnects_over_websocket() {
    let matrix = boot().await;

    let first = Client::connect(options(matrix.tcp)).await.expect("connect");
    let resumed = first
        .reconnect_ws(reconnect_options(matrix.ws))
        .await
        .expect("reconnect_ws");
    resumed.ping().await.expect("ping");

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn websocket_session_reconnects_over_tcp() {
    let matrix = boot().await;

    let first = Client::connect_ws(options(matrix.ws))
        .await
        .expect("connect_ws");
    let resumed = first
        .reconnect(reconnect_options(matrix.tcp))
        .await
        .expect("reconnect");
    resumed.ping().await.expect("ping");

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}
