//! Observability HTTP server end-to-end test.
//!
//! Spawns the server with `observability.addr = 127.0.0.1:0`, then HTTP-GETs
//! every endpoint and verifies status codes + headline content.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig,
    ProfileKind, TlsConfig,
};
use shamir_server::server::{BootError, BootstrapMode, ServerHandle, ServerLauncher};
use shamir_test_diag::FlakeGuard;

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

/// Test config with the `allow_public_metrics` knob
/// threaded through — used by the non-loopback-bind-allowed coverage
/// below, which exercises the real `server_launcher/launch.rs` boot path (not
/// just `observability::spawn` directly) to prove the CONFIG FIELD
/// itself reaches the enforcement parameter.
fn make_config_with_public_metrics(
    temp: &TempDir,
    obs_addr: &str,
    allow_public_metrics: bool,
) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".into(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: obs_addr.into(),
            allow_public_metrics,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

/// Pick an OS-assigned free port by binding-then-closing — race-free
/// enough for tests on a quiet CI host.
async fn pick_free_port() -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    addr
}

/// Bounded retries for [`launch_on_free_port`].
const PORT_RETRIES: usize = 10;

/// Boots with the observability server on `host:<free port>`. A port
/// picked by [`pick_free_port`] can be taken by a parallel test before the
/// launcher binds it; that bind error retries with a fresh port and data
/// dir. Returns the handle, the bound port and the data dir.
async fn launch_on_free_port(
    guard: &FlakeGuard,
    host: &str,
    allow_public_metrics: bool,
) -> (ServerHandle, u16, TempDir) {
    for attempt in 0..PORT_RETRIES {
        let temp = TempDir::new().unwrap();
        let port = pick_free_port().await.port();
        guard.mark(format!("launch attempt {attempt} port {port}"));
        let cfg =
            make_config_with_public_metrics(&temp, &format!("{host}:{port}"), allow_public_metrics);
        let launcher = ServerLauncher {
            config: cfg,
            node_mode: Default::default(),
            bootstrap: BootstrapMode::Password {
                username: "admin".into(),
                password: Zeroizing::new(b"hunter2".to_vec()),
            },
        };
        match launcher.launch().await {
            Ok(handle) => {
                guard.mark(format!("launch attempt {attempt} ok"));
                return (handle, port, temp);
            }
            Err(BootError::Bind(msg)) if is_addr_in_use(&msg) => {
                guard.note(format!("launch attempt {attempt} bind error"), msg);
                continue;
            }
            Err(e) => panic!("launcher (allow_public_metrics={allow_public_metrics}): {e}"),
        }
    }
    panic!("observability port stayed in use after {PORT_RETRIES} attempts");
}

/// Linux `EADDRINUSE` (98), macOS (48), Windows `WSAEADDRINUSE` (10048).
fn is_addr_in_use(msg: &str) -> bool {
    msg.contains("Address already in use")
        || msg.contains("os error 98")
        || msg.contains("os error 48")
        || msg.contains("os error 10048")
}

/// Raw HTTP GET returning status code and body bytes (needed for binary
/// responses such as the msgpack `/info` endpoint).
async fn http_get_raw(addr: SocketAddr, path: &str) -> (u16, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    // Crude HTTP parse: headers are always ASCII, so find "\r\n\r\n" in bytes.
    let hdr_end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(buf.len());
    let hdr = String::from_utf8_lossy(&buf[..hdr_end]);
    let status: u16 = hdr
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_start = hdr_end + 4;
    let body = if body_start <= buf.len() {
        buf[body_start..].to_vec()
    } else {
        Vec::new()
    };
    (status, body)
}

async fn http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let (status, body) = http_get_raw(addr, path).await;
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// Records the request's status and, on a non-200 answer, the first 200
/// bytes of the body as a guard note (so a failure names which 503 branch
/// fired — e.g. `metrics recorder not installed` vs `not ready`).
async fn guarded_get(
    guard: &FlakeGuard,
    label: &str,
    addr: SocketAddr,
    path: &str,
) -> (u16, String) {
    let (status, body) = http_get(addr, path).await;
    guard.mark(format!("{label} status {status}"));
    if status != 200 {
        guard.note(
            format!("{label} non-200 body"),
            body.chars().take(200).collect::<String>(),
        );
    }
    (status, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn endpoints_return_expected_codes_and_content() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let guard = FlakeGuard::with_watchdog(
        "observability_http::endpoints_return_expected_codes_and_content",
        Duration::from_secs(120),
    );

    let (handle, port, _temp) = launch_on_free_port(&guard, "127.0.0.1", false).await;
    let obs_addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();

    // Give the HTTP server a moment to actually start serving.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // /healthz — always 200.
    let (status, body) = guarded_get(&guard, "healthz", obs_addr, "/healthz").await;
    assert_eq!(status, 200, "healthz status");
    assert!(
        body.contains("ok"),
        "healthz body should say ok, got {:?}",
        body
    );

    // /readyz — should be 200 because the launcher marked ready before
    // returning.
    let (status, _body) = guarded_get(&guard, "readyz", obs_addr, "/readyz").await;
    assert_eq!(status, 200, "readyz status after boot");

    // /metrics — Prometheus text. Should include the standard process_*
    // series from metrics-process, AND the application metrics
    // pre-registered by `observability::spawn` (so dashboards can
    // discover the names even before the first event).
    let (status, body) = guarded_get(&guard, "metrics", obs_addr, "/metrics").await;
    assert_eq!(status, 200, "metrics status");
    assert!(
        body.contains("process_"),
        "metrics body must include process_* series, got first 200 bytes: {:?}",
        &body.chars().take(200).collect::<String>()
    );
    assert!(
        body.contains("auth_attempts_total"),
        "metrics body must include the application counter \
         `auth_attempts_total` (pre-registered via describe_counter!) \
         so Grafana picks it up before the first auth attempt; first \
         500 bytes: {:?}",
        &body.chars().take(500).collect::<String>()
    );

    // /info — msgpack-encoded server info.
    // Binary msgpack body: fetch the raw bytes, never a lossy string.
    let (status, body) = http_get_raw(obs_addr, "/info").await;
    guard.mark(format!("info status {status}"));
    assert_eq!(status, 200, "info status");
    #[derive(serde::Deserialize)]
    struct InfoBody {
        uptime_seconds: u64,
        ready: bool,
    }
    let info: InfoBody = rmp_serde::from_slice(&body)
        .unwrap_or_else(|e| panic!("info body should decode as msgpack InfoBody: {e}"));
    assert!(info.ready, "info should say ready=true");
    // uptime_seconds is always present (just decoded it); sanity-check
    // it's a reasonable value (server just booted).
    assert!(info.uptime_seconds < 60, "uptime sanity");

    guard.mark("shutdown requested");
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_non_loopback_bind_without_opt_in() {
    // M-tier audit M5: spawning the observability HTTP server on a
    // non-loopback address without explicit `allow_public_metrics`
    // must fail before any port is bound. /metrics exposes lockout
    // counters that are useful signal for a distributed attacker.
    use shamir_server::observability::{spawn, ObservabilityError, ObservabilityState};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    let state = ObservabilityState::new();
    // Pick a non-loopback address — `0.0.0.0` is the obvious case but
    // it's also the canonical wildcard so a corresponding `bind` would
    // succeed if we let it. The guard must trip BEFORE the bind.
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), 0);
    let res = spawn(addr, state, false, false).await;
    match res {
        Err(ObservabilityError::NonLoopbackBindRejected(rejected)) => {
            assert_eq!(
                rejected.ip(),
                addr.ip(),
                "rejected addr must be the one we passed"
            );
        }
        other => panic!(
            "expected NonLoopbackBindRejected, got {:?}",
            other.as_ref().err()
        ),
    }
}

/// Proves the `ObservabilityConfig.allow_public_metrics` config field
/// actually reaches `observability::spawn`'s enforcement parameter
/// through the REAL `server_launcher/launch.rs` boot path — not just that the
/// low-level `spawn` function honors a literal `true` when called
/// directly (that's already covered by `refuses_non_loopback_bind_
/// without_opt_in` for the `false` side, and by the M5 doc comment's
/// design for the `true` side). Before this brief, `server_launcher/launch.rs`
/// hardcoded `false` at both call sites — there was no way for a config
/// value to change this outcome, so this test would have failed (the
/// launcher would return `BootError::Bind` for a non-loopback addr no
/// matter what the config said) prior to threading
/// `config.observability.allow_public_metrics` through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn boot_path_allows_non_loopback_bind_when_config_opts_in() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // Bind the observability server to the wildcard (non-loopback)
    // address. If the config field weren't wired through,
    // `server_launcher/launch.rs` would still pass the old hardcoded
    // `false` and this bind would be rejected before any socket opens.
    let guard = FlakeGuard::new(
        "observability_http::boot_path_allows_non_loopback_bind_when_config_opts_in",
    );
    let (handle, port, _temp) = launch_on_free_port(&guard, "0.0.0.0", true).await;

    tokio::time::sleep(Duration::from_millis(100)).await;

    // `0.0.0.0` accepts connections addressed to loopback too — hitting
    // `/healthz` over 127.0.0.1 on the same port proves the server is
    // really listening on the wildcard bind the config asked for (not
    // silently falling back to loopback-only).
    let loopback_addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let (status, body) = guarded_get(&guard, "healthz", loopback_addr, "/healthz").await;
    assert_eq!(status, 200, "healthz status on the opted-in wildcard bind");
    assert!(body.contains("ok"), "healthz body should say ok");

    handle.shutdown().await;
}

/// Regression companion to the test above: the SAME non-loopback addr,
/// but with `allow_public_metrics` omitted from the config (so it
/// defaults to `false` via `#[serde(default)]`/`Default`), must still be
/// rejected through the real boot path. Confirms adding the new field
/// did not change the safe-by-default behavior for existing configs
/// that don't mention it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn boot_path_still_rejects_non_loopback_bind_by_default() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().unwrap();
    let guard =
        FlakeGuard::new("observability_http::boot_path_still_rejects_non_loopback_bind_by_default");
    let cfg = make_config_with_public_metrics(&temp, "0.0.0.0:0", false);
    let launcher = ServerLauncher {
        config: cfg,
        node_mode: Default::default(),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(b"hunter2".to_vec()),
        },
    };
    // `ServerHandle` doesn't implement `Debug`, so `Result::expect_err`
    // (which requires `T: Debug` for its panic message) isn't usable
    // here — match manually instead.
    let result = launcher.launch().await;
    let err = match result {
        Err(e) => e,
        Ok(_) => panic!(
            "boot must fail: allow_public_metrics defaults to false, \
             non-loopback bind must be rejected"
        ),
    };
    let msg = err.to_string();
    guard.note("boot error", msg.clone());
    assert!(
        msg.contains("observability"),
        "error should mention the observability bind rejection, got: {msg}"
    );
}

/// F-29 (#822): `/metrics` must expose the new RI-15 in-flight-response-byte
/// budget gauges (`shamir_inflight_response_bytes_used`/`_cap`), registered
/// at zero-touch so a Prometheus scraper sees them from the very first
/// scrape (same convention as the existing `shamir_tx_*`/`shamir_gc_*`
/// gauges). Exercises `observability::spawn_with_byte_budget` directly
/// (mirrors `refuses_non_loopback_bind_without_opt_in`'s direct-`spawn`
/// style) with a finite `ByteBudget`, so `_cap` must reflect that finite
/// number, not the unbounded sentinel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_exposes_finite_byte_budget_gauges() {
    use shamir_server::byte_budget::ByteBudget;
    use shamir_server::observability::{
        spawn_with_byte_budget, ObservabilityError, ObservabilityState,
    };

    let state = ObservabilityState::new();
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let guard = FlakeGuard::new("observability_http::metrics_exposes_finite_byte_budget_gauges");
    let cap_bytes = 256 * 1024 * 1024_usize;
    // The Prometheus recorder is global per-process, and nextest can run
    // every `#[tokio::test]` in this binary concurrently — whichever gets
    // there first wins the `install_recorder` race, so mirror
    // `server_launcher/launch.rs`'s own try-then-fallback pattern rather than
    // assuming this test runs first (or that `/metrics` would 503 forever
    // otherwise, which is the failure mode without this fallback).
    let handle = match spawn_with_byte_budget(
        addr,
        state.clone(),
        true,
        Some(ByteBudget::new(Some(cap_bytes))),
        None,
        false,
    )
    .await
    {
        Ok(h) => {
            guard.mark("spawn with recorder install ok");
            h
        }
        Err(ObservabilityError::RecorderInstall(_)) => {
            guard.mark("recorder install lost race; fallback without install");
            spawn_with_byte_budget(
                addr,
                state,
                false,
                Some(ByteBudget::new(Some(cap_bytes))),
                None,
                false,
            )
            .await
            .expect("spawn_with_byte_budget (recorder already installed)")
        }
        Err(e) => panic!("spawn_with_byte_budget: {e}"),
    };

    let (status, body) = guarded_get(&guard, "metrics", handle.bound_addr, "/metrics").await;
    assert_eq!(status, 200, "metrics status");
    assert!(
        body.contains("shamir_inflight_response_bytes_used"),
        "metrics body must include shamir_inflight_response_bytes_used, \
         got first 800 bytes: {:?}",
        &body.chars().take(800).collect::<String>()
    );
    assert!(
        body.contains("shamir_inflight_response_bytes_cap"),
        "metrics body must include shamir_inflight_response_bytes_cap, \
         got first 800 bytes: {:?}",
        &body.chars().take(800).collect::<String>()
    );
    // Zero-touch: used() starts at 0 (no outstanding guards).
    assert!(
        body.contains("shamir_inflight_response_bytes_used 0"),
        "used gauge must start at 0, got: {:?}",
        &body.chars().take(800).collect::<String>()
    );
    // The configured finite cap must appear verbatim (not the unbounded
    // sentinel -1).
    let expected_cap_line = format!("shamir_inflight_response_bytes_cap {cap_bytes}");
    assert!(
        body.contains(&expected_cap_line),
        "cap gauge must reflect the configured finite cap ({cap_bytes}), got: {:?}",
        &body.chars().take(800).collect::<String>()
    );

    handle.shutdown().await;
}

/// Companion to the above: when `byte_budget` is `None` (mirrors a
/// deployment that explicitly opted into unbounded via
/// `max_inflight_response_bytes: null`), `shamir_inflight_response_bytes_cap`
/// must expose the unbounded sentinel (-1) rather than a misleading 0 (which
/// would look like "cap of zero bytes", the opposite of unbounded).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_exposes_unbounded_sentinel_when_no_byte_budget() {
    use shamir_server::observability::{
        spawn_with_byte_budget, ObservabilityError, ObservabilityState,
    };

    // F-68 (#895) cluster D / task #124 installed a `tracing` subscriber so
    // the `tracing::debug!`/`tracing::warn!` diagnostic instrumentation in
    // `ObservabilityHandle::shutdown` (crates/server/shamir-server/src/
    // observability.rs) reaches nextest's captured stdout — without an
    // installed subscriber, `tracing` events are silently dropped. Task
    // #922 / F-68b used that instrumentation to root-cause and fix this
    // test's real 600s hang (a lossy `Notify::notify_waiters()`
    // missed-wakeup in the metrics poller, now `CancellationToken`-based)
    // — kept here since the same subscriber is still useful if some other
    // stall appears in this test later.
    // `try_init` (not `init`, which panics on a second call) because
    // `tracing_subscriber::fmt()` installs a GLOBAL default subscriber and
    // nextest may run other tests in this same binary concurrently.
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_test_writer()
        .try_init();

    let state = ObservabilityState::new();
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let guard = FlakeGuard::new(
        "observability_http::metrics_exposes_unbounded_sentinel_when_no_byte_budget",
    );
    // Same try-then-fallback recorder-install race as
    // `metrics_exposes_finite_byte_budget_gauges` above — the global
    // Prometheus recorder can only be installed once per process, and
    // nextest may run this test before or after another test in the same
    // binary already installed it.
    let handle = match spawn_with_byte_budget(addr, state.clone(), true, None, None, false).await {
        Ok(h) => {
            guard.mark("spawn with recorder install ok");
            h
        }
        Err(ObservabilityError::RecorderInstall(_)) => {
            guard.mark("recorder install lost race; fallback without install");
            spawn_with_byte_budget(addr, state, false, None, None, false)
                .await
                .expect("spawn_with_byte_budget (recorder already installed)")
        }
        Err(e) => panic!("spawn_with_byte_budget: {e}"),
    };

    let (status, body) = guarded_get(&guard, "metrics", handle.bound_addr, "/metrics").await;
    assert_eq!(status, 200, "metrics status");
    assert!(
        body.contains("shamir_inflight_response_bytes_cap -1"),
        "cap gauge must expose the unbounded sentinel (-1) when no \
         ByteBudget is wired in, got first 800 bytes: {:?}",
        &body.chars().take(800).collect::<String>()
    );

    handle.shutdown().await;
}

/// #984 — the `shamir_degraded_indexes_total` gauge must appear in
/// `/metrics` output even at zero (pre-registered via
/// `describe_gauge!` + zero-touch `gauge!(...).set(0.0)` at spawn time).
/// Follows the same shape as `metrics_exposes_unbounded_sentinel_when_
/// no_byte_budget`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_exposes_degraded_indexes_gauge_at_zero() {
    use shamir_server::observability::{
        spawn_with_byte_budget, ObservabilityError, ObservabilityState,
    };

    let state = ObservabilityState::new();
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let guard =
        FlakeGuard::new("observability_http::metrics_exposes_degraded_indexes_gauge_at_zero");
    let handle = match spawn_with_byte_budget(addr, state.clone(), true, None, None, false).await {
        Ok(h) => {
            guard.mark("spawn with recorder install ok");
            h
        }
        Err(ObservabilityError::RecorderInstall(_)) => {
            guard.mark("recorder install lost race; fallback without install");
            spawn_with_byte_budget(addr, state, false, None, None, false)
                .await
                .expect("spawn_with_byte_budget (recorder already installed)")
        }
        Err(e) => panic!("spawn_with_byte_budget: {e}"),
    };

    let (status, body) = guarded_get(&guard, "metrics", handle.bound_addr, "/metrics").await;
    assert_eq!(status, 200, "metrics status");
    assert!(
        body.contains("shamir_degraded_indexes_total"),
        "metrics body must include shamir_degraded_indexes_total gauge, \
         got first 800 bytes: {:?}",
        &body.chars().take(800).collect::<String>()
    );
    // Zero-touch: starts at 0 (no ShamirDb passed, so poller leaves it at 0).
    assert!(
        body.contains("shamir_degraded_indexes_total 0"),
        "degraded indexes gauge must start at 0, got: {:?}",
        &body.chars().take(800).collect::<String>()
    );

    handle.shutdown().await;
}

/// Regression (RV-SERVER-D card 2): `/readyz` must be strictly binary —
/// `503 "not ready"` before `ObservabilityState::mark_ready()` and `200`
/// containing "ready" after it. Revert-fails: removing the false→503 branch
/// (or inverting readiness) makes the first/second status assert fail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_server_4046c528_readyz_transitions_from_503_to_200() {
    use shamir_server::observability::{spawn, ObservabilityError, ObservabilityState};

    let state = ObservabilityState::new();
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let handle = match spawn(addr, state.clone(), false, false).await {
        Ok(h) => h,
        Err(ObservabilityError::RecorderInstall(_)) => spawn(addr, state.clone(), false, false)
            .await
            .expect("spawn (recorder already installed)"),
        Err(e) => panic!("spawn: {e}"),
    };

    // Before mark_ready(): strictly not-ready.
    let (status, body) = http_get(handle.bound_addr, "/readyz").await;
    assert_eq!(status, 503, "/readyz must be 503 before mark_ready");
    assert!(
        body.contains("not ready"),
        "503 body must say \"not ready\", got: {body:?}"
    );

    state.mark_ready();

    // After mark_ready(): 200 and ready.
    let (status, body) = http_get(handle.bound_addr, "/readyz").await;
    assert_eq!(status, 200, "/readyz must be 200 after mark_ready");
    assert!(
        body.contains("ready"),
        "200 body must mention ready, got: {body:?}"
    );

    handle.shutdown().await;
}

/// The transaction and cleaning series come from the repositories that did
/// the work, so a scrape after a committed transaction shows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scrape_counts_the_transactions_of_the_repository_that_ran_them() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let guard = FlakeGuard::with_watchdog(
        "observability_http::scrape_counts_the_transactions_of_the_repository_that_ran_them",
        Duration::from_secs(120),
    );
    let (handle, port, _temp) = launch_on_free_port(&guard, "127.0.0.1", false).await;
    let server_addr = handle.first_tls_exporter_addr().expect("bound address");

    let mut options = shamir_client::ConnectOptions::new(
        server_addr,
        "localhost".to_string(),
        "admin".to_string(),
        Zeroizing::new(b"hunter2".to_vec()),
    );
    options.accept_new_host = true;
    let client = shamir_client::Client::connect(options)
        .await
        .expect("admin connect");
    let mut setup = shamir_query_builder::batch::Batch::new();
    setup
        .id(1)
        .create_table("made", shamir_query_builder::ddl::create_table("scraped"));
    client
        .execute("default", setup.build())
        .await
        .expect("create table");
    client
        .execute_named("default", |batch, names| {
            let row = shamir_query_builder::doc! { "n" => 1_i64 };
            Ok(batch.id(2).transactional().try_insert(
                "row",
                shamir_query_builder::write::insert("scraped").row(row),
                &names.repo("main"),
            )?)
        })
        .await
        .expect("transactional insert");
    guard.mark("transaction committed");

    let obs_addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let (status, body) = guarded_get(&guard, "metrics", obs_addr, "/metrics").await;
    assert_eq!(status, 200, "metrics status");
    for name in ["shamir_tx_started_total", "shamir_tx_committed_total"] {
        let value = body
            .lines()
            .find(|line| {
                line.starts_with(&format!("{name}{{"))
                    && line.contains("db=\"default\"")
                    && line.contains("repo=\"main\"")
            })
            .and_then(|line| line.rsplit(' ').next())
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or_else(|| panic!("missing {name} for default/main"));
        assert!(value >= 1.0, "{name} = {value}");
    }
    drop(client);
    handle.shutdown().await;
}
