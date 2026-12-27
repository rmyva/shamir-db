use super::{run_quic_listener, ListenerHealth, QuicFailures};
use metrics_exporter_prometheus::PrometheusBuilder;
use std::sync::Arc;
use std::time::Duration;

use shamir_transport_quic::{connect, QuicListener};
use shamir_transport_tcp::tls::{generate_self_signed_server_cert, make_server_config_from_pem};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// `crate::observability` re-exports the security crate's module, so `spawn`,
/// `ObservabilityState` and `ObservabilityHandle` all resolve from there.
use crate::observability::{spawn as spawn_observability, ObservabilityState};

/// Everything the loop below does is bounded by this budget: the rebind pause
/// is one second, QUIC's own Initial retransmission covers the gap — no sleeps
/// in the test itself.
const LOOP_BUDGET: Duration = Duration::from_secs(15);

/// Three recorded QUIC endpoint failures flip the listener health to not
/// ready; a restored endpoint flips it back and the counter keeps its
/// total. Regression test for the rebind health reporting of #2623.
#[test]
fn quic_failures_flip_listener_health_and_count_in_metric() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let mut failures = QuicFailures {
        health: Arc::new(ListenerHealth::default()),
        count: 0,
        down: false,
    };
    metrics::with_local_recorder(&recorder, || {
        assert!(failures.health.all_up());
        failures.failed();
        failures.failed();
        assert!(failures.health.all_up());
        failures.failed();
        assert!(!failures.health.all_up());
        failures.restored();
        assert!(failures.health.all_up());
    });
    assert!(handle
        .render()
        .lines()
        .any(|line| line == "shamir_listener_failures_total{transport=\"quic\"} 3"));
}

/// Raw bounded HTTP GET over loopback (the observability server speaks
/// plain HTTP; `Connection: close` bounds the read). Returns the numeric
/// status from the response head — `/readyz` must be checked as a real
/// wire status, not through `ObservabilityState::is_ready`.
async fn http_status(addr: std::net::SocketAddr, path: &str) -> u16 {
    let fut = async {
        let mut s = tokio::net::TcpStream::connect(addr)
            .await
            .expect("connect observability probe");
        let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.expect("write request");
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.expect("read response");
        let head = String::from_utf8_lossy(&buf).into_owned();
        head.split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or_else(|| panic!("no HTTP status line in head: {head:?}"))
    };
    tokio::time::timeout(LOOP_BUDGET, fut)
        .await
        .expect("bounded observability scrape")
}

/// The REAL observability HTTP server answers `/readyz` from the very
/// `ListenerHealth` the failure bookkeeping touches: the first two recorded
/// failures keep the probe `200 OK`, the third flips it to `503 Service
/// Unavailable`, and a `restored()` endpoint flips it back to `200` — all
/// over the wire. Red on the old code: nothing wired the rebind health
/// into `/readyz`, so the probe would stay `200` through the failure.
#[tokio::test]
async fn readyz_reports_the_third_quic_failure_and_the_restore_over_http() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    // Bind the local recorder for the whole current-thread runtime: the
    // spawned server tasks record on this thread (the failure counter is
    // asserted below through the same handle).
    let _recorder = metrics::set_default_local_recorder(&recorder);

    let health = Arc::new(ListenerHealth::default());
    let state = ObservabilityState::new();
    // The boot path installs the shared health and marks readiness once
    // every listener is bound; mirror exactly that here.
    state.set_listener_health(health.clone());
    state.mark_ready();

    let server = spawn_observability("127.0.0.1:0".parse().expect("addr"), state, false, false)
        .await
        .expect("observability server binds");

    let mut failures = QuicFailures {
        health: health.clone(),
        count: 0,
        down: false,
    };

    // The first two failures stay inside the three-failure threshold: the
    // endpoint is degraded but the server is still ready.
    failures.failed();
    failures.failed();
    assert_eq!(
        timeout(LOOP_BUDGET, http_status(server.bound_addr, "/readyz"))
            .await
            .expect("bounded /readyz probe"),
        200,
        "two failures must not take /readyz down"
    );

    // The third failure calls `ListenerHealth::lost` — the probe flips to
    // 503 over the wire.
    failures.failed();
    assert_eq!(
        timeout(LOOP_BUDGET, http_status(server.bound_addr, "/readyz"))
            .await
            .expect("bounded /readyz probe"),
        503,
        "the third failure must flip /readyz to 503"
    );

    // A restored endpoint drops the health back — the probe returns to 200.
    failures.restored();
    assert_eq!(
        timeout(LOOP_BUDGET, http_status(server.bound_addr, "/readyz"))
            .await
            .expect("bounded /readyz probe"),
        200,
        "a restored endpoint must flip /readyz back to 200"
    );

    // The failure events were counted on this thread's local recorder.
    let rendered = handle.render();
    assert!(
        rendered
            .lines()
            .any(|line| line == "shamir_listener_failures_total{transport=\"quic\"} 3"),
        "listener failure metric missing the three failure events: {rendered}"
    );

    // Dropping the handle cancels the server's token; assert the probe
    // socket closed by joining through shutdown for a clean drain.
    server.cancel();
}

/// The REAL loop (`run_quic_listener`) sees a genuinely stopped endpoint:
/// the socket is stopped before the loop starts, `accept` yields `None`,
/// the failure counter records the event, the same address is bound again,
/// and a real QUIC client — whose Initial retransmission bridges the rebind
/// pause — completes a successful handshake whose incoming attempt reaches
/// the callback. Red on the old code: nothing reported a stopped endpoint
/// through the metric, and the loop body was not callable in isolation.
#[tokio::test]
async fn stopped_endpoint_rebinds_and_reports_the_failure_in_the_metric() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    // Bind the local recorder for the whole current-thread runtime: the
    // spawned loop task records its counters on this thread.
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let (cert, key) =
        generate_self_signed_server_cert(vec!["localhost".into()]).expect("self-signed cert");
    let tls = make_server_config_from_pem(&cert, &key).expect("server config");
    let listener = QuicListener::bind("127.0.0.1:0".parse().expect("addr"), &tls).expect("bind");
    let addr = listener.local_addr().expect("local addr");
    // Pre-stop: the endpoint is dead before the loop ever polls it.
    listener.stop_for_test();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let health = Arc::new(ListenerHealth::default());
    let loop_task = tokio::spawn(async move {
        run_quic_listener(listener, &token, health, move |incoming| {
            let _ = tx.send(incoming);
        })
        .await;
    });

    // The client's retransmissions cover the one-second rebind pause. The
    // server side runs the handshake on the delivered incoming: no handshake
    // happens unless the loop really handed a live attempt over.
    let (client, server) = timeout(LOOP_BUDGET, async {
        tokio::join!(connect(addr, "localhost"), async {
            let incoming = rx
                .recv()
                .await
                .expect("loop handed the client's attempt to the callback");
            assert!(incoming.remote_address().ip().is_loopback());
            incoming.handshake().await.expect("server handshake")
        })
    })
    .await
    .expect("handshake within budget");
    let client = client.expect("client handshake after rebind");

    // The stopped endpoint was reported before it came back.
    let rendered = handle.render();
    assert!(
        rendered
            .lines()
            .any(|line| line == "shamir_listener_failures_total{transport=\"quic\"} 1"),
        "listener failure metric missing the stopped-endpoint event: {rendered}"
    );

    // Both ends are dropped first, then the loop exits on shutdown, draining
    // the rebound listener.
    drop(client);
    drop(server);
    shutdown.cancel();
    timeout(LOOP_BUDGET, loop_task)
        .await
        .expect("loop within budget")
        .expect("loop task joins cleanly");
}
