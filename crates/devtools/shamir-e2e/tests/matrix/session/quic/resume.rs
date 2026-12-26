//! Session reconnect over QUIC, and across TCP and QUIC (both bind the TLS
//! exporter).

use shamir_client::{Client, ClientError};

use crate::common::{boot, exercise, options, reconnect_options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_over_quic_after_a_quic_session() {
    let matrix = boot().await;

    let first = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic");
    let resumed = first
        .reconnect_quic(reconnect_options(matrix.quic))
        .await
        .expect("reconnect_quic");
    assert_eq!(resumed.server_pub_key_pin(), first.server_pub_key_pin());
    exercise(&resumed, "resumed_quic").await;

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plain_session_is_refused_over_quic() {
    let matrix = boot().await;

    let plain_client = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain");
    let err = match plain_client
        .reconnect_quic(reconnect_options(matrix.quic))
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("binding change 0x00 -> QUIC must be refused"),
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
async fn superseded_quic_generation_cannot_reconnect_again() {
    let matrix = boot().await;

    let first = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic");
    let resumed = first
        .reconnect_quic(reconnect_options(matrix.quic))
        .await
        .expect("reconnect_quic");
    assert_eq!(resumed.session_id(), first.session_id());
    let err = match first.reconnect_quic(reconnect_options(matrix.quic)).await {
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
async fn a_session_moves_between_tcp_and_quic() {
    let matrix = boot().await;

    let tcp = Client::connect(options(matrix.tcp)).await.expect("connect");
    let quic = tcp
        .reconnect_quic(reconnect_options(matrix.quic))
        .await
        .expect("reconnect_quic");
    quic.ping().await.expect("ping over quic");
    let back = quic
        .reconnect(reconnect_options(matrix.tcp))
        .await
        .expect("reconnect");
    back.ping().await.expect("ping over tcp");

    back.close().await;
    quic.close().await;
    tcp.close().await;
    matrix.shutdown().await;
}
