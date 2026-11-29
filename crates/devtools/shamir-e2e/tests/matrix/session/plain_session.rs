//! Session over the plain loopback TCP listener.

use shamir_client::Client;

use crate::common::{boot, exercise, options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_over_plain_tcp_runs_batches_and_serves_a_concurrent_second_client() {
    let matrix = boot().await;

    let first = Client::connect(options(matrix.tcp))
        .await
        .expect("production TCP v2 handshake");
    assert_ne!(
        first.server_pub_key_pin(),
        [0u8; 32],
        "TCP v2 TOFU pin capture"
    );
    first.close().await;

    let client = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain first");
    assert_ne!(
        client.server_pub_key_pin(),
        [0u8; 32],
        "plain transport v2 signed identity"
    );
    let second = Client::connect_plain(options(matrix.plain))
        .await
        .expect("connect_plain second");

    tokio::join!(
        exercise(&client, "plain_one"),
        exercise(&second, "plain_two")
    );

    client.close().await;
    second.close().await;
    matrix.shutdown().await;
}
