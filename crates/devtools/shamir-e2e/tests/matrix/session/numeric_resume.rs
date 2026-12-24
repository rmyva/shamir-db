//! Numeric body-codec legs for the host/DNS entry point, the local-IPC
//! transport (the fixture's isolated `kind: unix` listener), the
//! browser-profile WebSocket session, and reconnected sessions (TCP+TLS,
//! native WS, plain TCP, local IPC, browser WS).
//!
//! The exact request and reply bytes are asserted by the raw-socket legs in
//! `numeric/native.rs`; a reconnected session runs the same request loop.

use std::time::Duration;

use zeroize::Zeroizing;

use shamir_client::{Client, ConnectLocalOptions, ReconnectLocalOptions};
use shamir_test_diag::FlakeGuard;

use crate::common::{
    boot, browser_session_options, create_db_and_items, expected_full_row, full_row, options,
    reconnect_options, roundtrip_batch, PASSWORD, USERNAME,
};

/// Bound for every typed-client await and the server shutdown in this
/// module.
const AWAIT: Duration = Duration::from_secs(60);

fn local_options(matrix: &crate::common::Matrix) -> ConnectLocalOptions {
    {
        let mut new_options = ConnectLocalOptions::new(
            matrix.ipc.clone(),
            USERNAME.into(),
            Zeroizing::new(PASSWORD.to_vec()),
        );
        new_options.accept_new_host = true;
        new_options.connect_timeout = Some(Duration::from_secs(10));
        new_options.request_timeout = Some(Duration::from_secs(30));
        new_options
    }
}

fn local_reconnect_options(matrix: &crate::common::Matrix) -> ReconnectLocalOptions {
    {
        let mut new_options = ReconnectLocalOptions::new(matrix.ipc.clone());
        new_options.connect_timeout = Some(Duration::from_secs(10));
        new_options.request_timeout = Some(Duration::from_secs(30));
        new_options
    }
}

/// Numeric Ping decodes and a numeric typed read returns EXACTLY the
/// named run's full row (whole typed `QueryValue` equality through
/// [`full_row`]/[`expected_full_row`]); the named default control on the
/// same server is unaffected.
async fn numeric_vs_named_rows(numeric: &Client, named: &Client, guard: &FlakeGuard) {
    let numeric_batch = roundtrip_batch(numeric, "num").await;
    let numeric_resp =
        tokio::time::timeout(AWAIT, numeric.execute_with_touch("num", numeric_batch))
            .await
            .expect("numeric batch timeout")
            .expect("numeric round-trip batch");
    guard.mark("numeric batch done");
    let named_batch = roundtrip_batch(named, "named").await;
    let named_resp = tokio::time::timeout(AWAIT, named.execute_with_touch("named", named_batch))
        .await
        .expect("named batch timeout")
        .expect("named round-trip batch");
    guard.mark("named batch done");
    let numeric_row = full_row(&numeric_resp);
    let named_row = full_row(&named_resp);
    assert_eq!(numeric_row, named_row, "numeric row equals named row");
    assert_eq!(
        numeric_row,
        expected_full_row(),
        "row is exactly k/marker/n"
    );
}

async fn close(client: Client, guard: &FlakeGuard, phase: &str) {
    guard.mark(phase);
    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
}

async fn shutdown(matrix: crate::common::Matrix, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
}

// --- typed legs --------------------------------------------------------------

/// Local IPC (`connect_local` + the fixture's isolated `kind: unix`
/// listener): the numeric opt-in decodes and serves typed reads identical
/// to the named default control on the same server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_local_ipc_ping_and_batch_equality_with_named_control() {
    let guard = FlakeGuard::new("numeric local ipc leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(AWAIT, Client::connect_local(local_options(&matrix)))
        .await
        .expect("numeric ipc connect timeout")
        .expect("numeric ipc connect");
    let named = tokio::time::timeout(AWAIT, Client::connect_local(local_options(&matrix)))
        .await
        .expect("named ipc connect timeout")
        .expect("named ipc connect");
    guard.mark("clients connected");

    tokio::time::timeout(AWAIT, numeric.ping())
        .await
        .expect("numeric ipc ping timeout")
        .expect("numeric ipc ping decodes");
    tokio::time::timeout(AWAIT, named.ping())
        .await
        .expect("named ipc ping timeout")
        .expect("named ipc ping control");
    guard.mark("pings done");

    tokio::time::timeout(AWAIT, create_db_and_items(&numeric, "num"))
        .await
        .expect("numeric ddl timeout");
    tokio::time::timeout(AWAIT, create_db_and_items(&named, "named"))
        .await
        .expect("named ddl timeout");
    numeric_vs_named_rows(&numeric, &named, &guard).await;

    close(numeric, &guard, "closing numeric ipc client").await;
    close(named, &guard, "closing named ipc client").await;
    shutdown(matrix, &guard).await;
}

/// Host/DNS entry point: `connect_host` with the numeric opt-in decodes,
/// and the named control on the same server is identical.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_connect_host_ping_and_batch_equality_with_named_control() {
    let guard = FlakeGuard::new("numeric connect host leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_host("127.0.0.1", matrix.tcp.port(), options(matrix.tcp)),
    )
    .await
    .expect("numeric host connect timeout")
    .expect("numeric host connect");
    let named = tokio::time::timeout(AWAIT, Client::connect(options(matrix.tcp)))
        .await
        .expect("named connect timeout")
        .expect("named connect");
    guard.mark("clients connected");

    tokio::time::timeout(AWAIT, numeric.ping())
        .await
        .expect("numeric host ping timeout")
        .expect("numeric host ping decodes");
    tokio::time::timeout(AWAIT, named.ping())
        .await
        .expect("named ping timeout")
        .expect("named ping control");
    guard.mark("pings done");

    tokio::time::timeout(AWAIT, create_db_and_items(&numeric, "num"))
        .await
        .expect("numeric ddl timeout");
    tokio::time::timeout(AWAIT, create_db_and_items(&named, "named"))
        .await
        .expect("named ddl timeout");
    numeric_vs_named_rows(&numeric, &named, &guard).await;

    close(numeric, &guard, "closing numeric host client").await;
    close(named, &guard, "closing named client").await;
    shutdown(matrix, &guard).await;
}

/// Browser-profile WebSocket session: the numeric default codec decodes
/// the ping and returns the exact expected full row from a round-trip batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn browser_ws_default_codec_ping_and_batch_matches_expected_row() {
    let guard = FlakeGuard::new("numeric browser ws leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let browser = tokio::time::timeout(
        AWAIT,
        Client::connect_ws_browser(browser_session_options(&matrix)),
    )
    .await
    .expect("default-codec browser connect timeout")
    .expect("default-codec browser connect");
    guard.mark("browser client connected");

    tokio::time::timeout(AWAIT, browser.ping())
        .await
        .expect("default-codec browser ping timeout")
        .expect("default-codec browser ping decodes");
    guard.mark("ping done");

    tokio::time::timeout(AWAIT, create_db_and_items(&browser, "num"))
        .await
        .expect("browser ddl timeout");

    let browser_batch = roundtrip_batch(&browser, "num").await;
    let response = tokio::time::timeout(AWAIT, browser.execute_with_touch("num", browser_batch))
        .await
        .expect("browser round-trip batch timeout")
        .expect("browser round-trip batch");
    let row = full_row(&response);
    assert_eq!(row, expected_full_row(), "row is exactly k/marker/n");

    close(browser, &guard, "closing default-codec browser client").await;
    shutdown(matrix, &guard).await;
}

/// Every reconnect entry point continues its session: one client per binding
/// (TCP+TLS, native WS, plain TCP, local IPC, browser WS) pings afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_reconnected_paths_ping() {
    let guard = FlakeGuard::new("numeric reconnected paths leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let first_tcp = Client::connect(options(matrix.tcp))
        .await
        .expect("tcp session");
    let first_ws = Client::connect_ws(options(matrix.ws))
        .await
        .expect("ws session");
    let first_plain = Client::connect_plain(options(matrix.plain))
        .await
        .expect("plain session");
    let first_ipc = Client::connect_local(local_options(&matrix))
        .await
        .expect("ipc session");
    let first_browser = Client::connect_ws_browser(browser_session_options(&matrix))
        .await
        .expect("browser session");
    guard.mark("first sessions done");

    let resumed_tcp = first_tcp
        .reconnect(reconnect_options(matrix.tcp))
        .await
        .expect("reconnect tcp");
    let resumed_ws = first_ws
        .reconnect_ws(reconnect_options(matrix.ws))
        .await
        .expect("reconnect ws");
    let resumed_plain = first_plain
        .reconnect_plain(reconnect_options(matrix.plain))
        .await
        .expect("reconnect plain");
    let resumed_ipc = first_ipc
        .reconnect_local(local_reconnect_options(&matrix))
        .await
        .expect("reconnect ipc");
    let resumed_browser = first_browser
        .reconnect_ws_browser(reconnect_options(matrix.ws_browser), matrix.browser_trust())
        .await
        .expect("reconnect browser");
    guard.mark("reconnects done");

    for (client, name) in [
        (&resumed_tcp, "tcp"),
        (&resumed_ws, "ws"),
        (&resumed_plain, "plain"),
        (&resumed_ipc, "ipc"),
        (&resumed_browser, "browser"),
    ] {
        tokio::time::timeout(AWAIT, client.ping())
            .await
            .expect("reconnected ping timeout")
            .unwrap_or_else(|e| panic!("{name}: reconnected numeric ping must decode: {e}"));
    }
    guard.mark("reconnected pings done");

    close(resumed_tcp, &guard, "closing reconnected tcp").await;
    close(resumed_ws, &guard, "closing reconnected ws").await;
    close(resumed_plain, &guard, "closing reconnected plain").await;
    close(resumed_ipc, &guard, "closing reconnected ipc").await;
    close(resumed_browser, &guard, "closing reconnected browser").await;
    close(first_tcp, &guard, "closing first tcp").await;
    close(first_ws, &guard, "closing first ws").await;
    close(first_plain, &guard, "closing first plain").await;
    close(first_ipc, &guard, "closing first ipc").await;
    close(first_browser, &guard, "closing first browser").await;
    shutdown(matrix, &guard).await;
}
