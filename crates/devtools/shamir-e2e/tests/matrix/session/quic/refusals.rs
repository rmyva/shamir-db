//! What QUIC refuses reads to the caller as it does over TCP.

use std::mem::discriminant;

use shamir_client::{Client, ClientError};
use zeroize::Zeroizing;

use crate::common::{boot, boot_with, options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_pin_is_refused() {
    let matrix = boot().await;
    let mut pinned = options(matrix.quic);
    pinned.trusted_pin = Some([0xAB; 32]);

    let refused = Client::connect_quic(pinned).await;

    assert!(
        matches!(refused, Err(ClientError::ServerIdentityChanged(_))),
        "{:?}",
        refused.err()
    );
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_login_is_the_same_error_as_over_tcp() {
    let matrix = boot().await;
    let wrong = |addr| {
        let mut wrong = options(addr);
        wrong.password = Zeroizing::new(b"not the password at all".to_vec());
        wrong
    };

    let over_tcp = Client::connect(wrong(matrix.tcp))
        .await
        .err()
        .expect("tcp refuses");
    let over_quic = Client::connect_quic(wrong(matrix.quic))
        .await
        .err()
        .expect("quic refuses");

    assert_eq!(
        discriminant(&over_tcp),
        discriminant(&over_quic),
        "tcp: {over_tcp:?}, quic: {over_quic:?}"
    );
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_per_address_applies_to_quic() {
    let matrix =
        boot_with(|config| config.security.connection.max_active_connections_per_ip = 2).await;
    let first = Client::connect_quic(options(matrix.quic))
        .await
        .expect("first");
    let second = Client::connect_quic(options(matrix.quic))
        .await
        .expect("second");

    let third = Client::connect_quic(options(matrix.quic)).await;

    assert!(
        matches!(third, Err(ClientError::Io(_))),
        "{:?}",
        third.err()
    );
    first.ping().await.expect("first still served");
    second.ping().await.expect("second still served");
    first.close().await;
    second.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invalid_server_name_is_the_same_error_as_over_tcp() {
    let matrix = boot().await;
    let named = |addr| {
        let mut named = options(addr);
        named.server_name = "not a name".into();
        named
    };

    let over_tcp = Client::connect(named(matrix.tcp))
        .await
        .err()
        .expect("tcp refuses");
    let over_quic = Client::connect_quic(named(matrix.quic))
        .await
        .err()
        .expect("quic refuses");

    assert!(matches!(over_tcp, ClientError::Tls { .. }), "{over_tcp:?}");
    assert_eq!(over_tcp.to_string(), over_quic.to_string());
    matrix.shutdown().await;
}
