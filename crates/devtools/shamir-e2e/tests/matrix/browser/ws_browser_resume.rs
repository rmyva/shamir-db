//! Session reconnect over the browser-profile WebSocket listener (binding 0x02).

use shamir_client::{Client, ClientError};

use crate::common::{
    boot, browser_session_options, exercise, options, reconnect_options, SECOND_BROWSER_ORIGIN,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reconnect_over_browser_ws_after_a_browser_ws_session() {
    let matrix = boot().await;

    let first = Client::connect_ws_browser(browser_session_options(&matrix))
        .await
        .expect("connect_ws_browser");
    let resumed = first
        .reconnect_ws_browser(reconnect_options(matrix.ws_browser), matrix.browser_trust())
        .await
        .expect("reconnect_ws_browser");
    assert_eq!(resumed.server_pub_key_pin(), first.server_pub_key_pin());
    exercise(&resumed, "resumed_browser_ws").await;

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn browser_ws_session_is_refused_over_native_ws() {
    let matrix = boot().await;

    let browser = Client::connect_ws_browser(browser_session_options(&matrix))
        .await
        .expect("connect_ws_browser");
    let err = match browser.reconnect_ws(reconnect_options(matrix.ws)).await {
        Err(e) => e,
        Ok(_) => panic!("binding change 0x02 -> 0x01 must be refused"),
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

    browser.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_ws_session_has_no_origin_for_the_browser_profile() {
    let matrix = boot().await;

    let native = Client::connect_ws(options(matrix.ws))
        .await
        .expect("connect_ws");
    // Refused before any socket: a native session was opened without an Origin.
    let err = match native
        .reconnect_ws_browser(reconnect_options(matrix.ws_browser), matrix.browser_trust())
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("reconnect native -> browser profile must be refused"),
    };
    assert!(matches!(err, ClientError::Handshake { .. }), "{err}");

    native.close().await;
    matrix.shutdown().await;
}

/// The session is bound to the origin the browser actually sent, not to the
/// first entry of the listener's allowlist.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_from_the_second_allowed_origin_logs_in_and_reconnects() {
    let matrix = boot().await;

    let first = Client::connect_ws_browser(
        browser_session_options(&matrix).with_origin(SECOND_BROWSER_ORIGIN),
    )
    .await
    .expect("login from the second allowed origin");
    let resumed = first
        .reconnect_ws_browser(reconnect_options(matrix.ws_browser), matrix.browser_trust())
        .await
        .expect("reconnect from the second allowed origin");
    resumed.ping().await.expect("ping");

    resumed.close().await;
    first.close().await;
    matrix.shutdown().await;
}
