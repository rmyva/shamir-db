//! Session reconnect over the plain loopback TCP listener (binding 0x00),
//! and its refusal when the channel binding mode changes.

use std::net::SocketAddr;
use std::time::Duration;

use shamir_client::{Client, ClientError};

use crate::common::{boot, exercise, options, reconnect_options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_over_plain_tcp_after_a_plain_tcp_session() {
    let matrix = boot().await;

    let first = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain");
    let resumed = first
        .reconnect_plain(reconnect_options(matrix.plain))
        .await
        .expect("reconnect_plain");
    assert_eq!(resumed.server_pub_key_pin(), first.server_pub_key_pin());
    assert_eq!(
        resumed.session_id(),
        first.session_id(),
        "a reconnect continues the same session"
    );
    exercise(&resumed, "resumed_plain").await;

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn superseded_generation_cannot_reconnect_again() {
    let matrix = boot().await;

    let first = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain");
    let resumed = first
        .reconnect_plain(reconnect_options(matrix.plain))
        .await
        .expect("reconnect_plain");
    let err = match first.reconnect_plain(reconnect_options(matrix.plain)).await {
        Err(e) => e,
        Ok(_) => panic!("a superseded generation must not reconnect"),
    };
    assert!(
        matches!(
            err,
            ClientError::PrimaryLoginRequired
                | ClientError::Transport { .. }
                | ClientError::ConnectionClosed(_, _)
        ),
        "{err}"
    );
    resumed
        .ping()
        .await
        .expect("the live generation is unaffected");

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plain_session_is_refused_over_native_tcp() {
    let matrix = boot().await;

    let plain_client = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain");
    let err = match plain_client.reconnect(reconnect_options(matrix.tcp)).await {
        Err(e) => e,
        Ok(_) => panic!("binding change 0x00 -> 0x01 must be refused"),
    };
    assert!(
        matches!(
            err,
            ClientError::PrimaryLoginRequired
                | ClientError::Transport { .. }
                | ClientError::ConnectionClosed(_, _)
        ),
        "{err}"
    );
    plain_client
        .ping()
        .await
        .expect("a refused reconnect leaves the session alive");

    plain_client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_tcp_session_is_refused_over_plain_tcp() {
    let matrix = boot().await;

    let tcp_client = Client::connect(options(matrix.tcp))
        .await
        .expect("connect tcp");
    // Anti-downgrade: a 0x01 session may not continue on a 0x00 listener.
    let err = match tcp_client
        .reconnect_plain(reconnect_options(matrix.plain))
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("reconnect downgrade 0x01 -> 0x00 must be refused"),
    };
    assert!(
        matches!(
            err,
            ClientError::PrimaryLoginRequired
                | ClientError::Transport { .. }
                | ClientError::ConnectionClosed(_, _)
        ),
        "{err}"
    );
    tcp_client
        .ping()
        .await
        .expect("a refused reconnect leaves the session alive");

    tcp_client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_plain_refuses_non_loopback_addresses_before_any_socket() {
    let matrix = boot().await;
    let client = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain");
    for text in ["192.0.2.1:9", "[2001:db8::1]:9"] {
        let addr: SocketAddr = text.parse().expect("socket addr");
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            client.reconnect_plain(reconnect_options(addr)),
        )
        .await
        .expect("refusal is immediate");
        let err = match result {
            Err(e) => e,
            Ok(_) => panic!("non-loopback plain TCP must be refused"),
        };
        assert!(matches!(err, ClientError::Handshake { .. }), "{err}");
        assert!(
            err.to_string().contains("plain TCP is loopback-only"),
            "{err}"
        );
    }
    client.close().await;
    matrix.shutdown().await;
}
