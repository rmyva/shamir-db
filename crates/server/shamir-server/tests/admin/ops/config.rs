//! Integration tests for `shamir_server::config`.
//!
//! Covers parse + validate round-trip: every test starts from a ktav
//! source string the way an operator would write it, deserializes via
//! `ktav::from_str`, then asserts on either the populated struct or
//! the [`ConfigError::Validation`] message.

use shamir_server::config::{
    Config, ConfigError, KdfConfig, ListenerConfig, ListenerKind, ProfileKind,
};

// ---------- helper: build a minimal valid base config string ----------

/// Minimal one-listener TLS-exporter ktav doc that should validate green.
/// Tests that exercise a single failure mode override one section and
/// keep the rest unchanged.
fn minimal_tcp_tls() -> &'static str {
    "\
data_dir: /var/lib/shamir-db

logging: {
    level: info
}

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

argon2_concurrent_max: 64

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
"
}

#[test]
fn rv_server_a65118cc_plain_loopback_contract_matches_tcp() {
    for (addr, expected) in [
        ("127.23.4.5:7331", true),
        ("[::1]:7331", true),
        ("[::ffff:127.0.0.2]:7331", true),
        ("[::ffff:192.0.2.1]:7331", false),
        ("0.0.0.0:7331", false),
        ("[::]:7331", false),
        ("[::127.0.0.2]:7331", false),
    ] {
        let mut cfg: Config = ktav::from_str(minimal_tcp_tls()).expect("parse config");
        cfg.listeners[0].addr = addr.to_owned();
        cfg.listeners[0].profile = Some(ProfileKind::Plain);
        let transport = shamir_transport_tcp::listener::validate_addr(
            addr.parse().expect("socket address"),
            shamir_transport_tcp::listener::ListenerProfile::Plain,
        );
        assert_eq!(transport.is_ok(), expected, "transport {addr}");
        assert_eq!(cfg.validate().is_ok(), expected, "server {addr}");
    }
}

// =============== happy-path tests ===============

#[test]
fn parses_minimal_valid_config() {
    let cfg: Config = ktav::from_str(minimal_tcp_tls()).expect("parse ok");
    cfg.validate().expect("validate ok");

    assert_eq!(cfg.data_dir.to_str().unwrap(), "/var/lib/shamir-db");
    assert_eq!(cfg.logging.level, "info");
    assert_eq!(cfg.kdf_defaults.memory_kb, 131_072);
    assert_eq!(cfg.kdf_defaults.time, 4);
    assert_eq!(cfg.kdf_defaults.parallelism, 1);
    assert_eq!(cfg.kdf_defaults.argon2_version, 0x13);
    assert_eq!(cfg.argon2_concurrent_max, 64);
    assert_eq!(cfg.listeners.len(), 1);
    assert_eq!(cfg.listeners[0].kind, ListenerKind::Tcp);
    assert_eq!(cfg.listeners[0].profile, Some(ProfileKind::TlsExporter));
    assert_eq!(
        cfg.listeners[0].http.max_request_body_bytes,
        16 * 1024 * 1024
    );
    assert_eq!(
        cfg.tls.cert_path.to_str().unwrap(),
        "/var/lib/shamir-db/cert.pem"
    );
    assert_eq!(
        cfg.tls.key_path.to_str().unwrap(),
        "/var/lib/shamir-db/key.pem"
    );
}

#[test]
fn parses_full_example_with_all_listener_kinds() {
    let ipc_addr = if cfg!(windows) {
        r"\\.\pipe\shamir-db"
    } else {
        "/run/shamir/shamir-db.sock"
    };
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

argon2_concurrent_max: 64

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
    {
        kind: tcp
        addr: 127.0.0.1:7334
        profile: plain
    }
    {
        kind: http
        addr: 127.0.0.1:7340
        tls: false
        allow_plaintext_remote: false
        allow_plaintext_write: false
        max_request_body_bytes: 4096
        body_timeout_ms: 200
        request_timeout_ms: 10000
        trusted_proxies: [10.0.0.0/8]
    }
    {
        kind: ws
        addr: 0.0.0.0:7332
        profile: tls_exporter
        path: /shamir/v1
    }
    {
        kind: ws
        addr: 0.0.0.0:7333
        profile: tls_no_export
        path: /shamir/v1/browser
        browser_origin_allowlist: [
            https://app.example.com
            https://staging.example.com
        ]
    }
    {
        kind: unix
        addr: 127.0.0.1:0
        profile: plain
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let src = crate::shell_tests::ktav_edit::set_string(src, "listeners.5.addr", ipc_addr);
    let cfg: Config = ktav::from_str(&src).expect("parse ok");
    cfg.validate().expect("validate ok");

    assert_eq!(cfg.listeners.len(), 6);

    // Listener 0: native TCP+TLS exporter on public addr.
    assert_eq!(cfg.listeners[0].kind, ListenerKind::Tcp);
    assert_eq!(cfg.listeners[0].addr, "0.0.0.0:7331");
    assert!(cfg.listeners[0].path.is_none());

    // Listener 1: plain TCP on loopback.
    assert_eq!(cfg.listeners[1].kind, ListenerKind::Tcp);
    assert_eq!(cfg.listeners[1].addr, "127.0.0.1:7334");
    assert_eq!(cfg.listeners[1].profile, Some(ProfileKind::Plain));

    // Listener 2: HTTP REST listener alongside the native transports.
    assert_eq!(cfg.listeners[2].kind, ListenerKind::Http);
    assert_eq!(cfg.listeners[2].http.tls, Some(false));
    assert_eq!(cfg.listeners[2].http.max_request_body_bytes, 4096);
    assert_eq!(cfg.listeners[2].http.body_timeout_ms, 200);
    assert_eq!(cfg.listeners[2].http.request_timeout_ms, 10000);
    assert_eq!(cfg.listeners[2].http.trusted_proxies, vec!["10.0.0.0/8"]);

    // Listener 3: native WebSocket+TLS exporter.
    assert_eq!(cfg.listeners[3].kind, ListenerKind::Ws);
    assert_eq!(cfg.listeners[3].profile, Some(ProfileKind::TlsExporter));
    assert_eq!(cfg.listeners[3].path.as_deref(), Some("/shamir/v1"));

    // Listener 4: browser WebSocket (tls_no_export).
    assert_eq!(cfg.listeners[4].kind, ListenerKind::Ws);
    assert_eq!(cfg.listeners[4].profile, Some(ProfileKind::TlsNoExport));
    assert_eq!(cfg.listeners[4].path.as_deref(), Some("/shamir/v1/browser"));
    assert_eq!(cfg.listeners[4].browser_origin_allowlist.len(), 2);
    let mut invalid = cfg.clone();
    invalid.listeners[4].browser_origin_allowlist = vec!["https://user@app.example.com".into()];
    assert!(
        invalid.validate().is_err(),
        "malformed origin must fail configuration validation"
    );

    // Listener 5: local IPC (Unix socket path / Windows pipe name).
    assert_eq!(cfg.listeners[5].kind, ListenerKind::Unix);
    assert_eq!(cfg.listeners[5].profile, Some(ProfileKind::Plain));
    assert_eq!(cfg.listeners[5].addr, ipc_addr);
}

#[test]
fn validate_rejects_bad_platform_ipc_address() {
    let src = minimal_tcp_tls().to_string();
    let mut config: Config = ktav::from_str(&src).expect("base config parses");
    config.listeners[0].kind = ListenerKind::Unix;
    config.listeners[0].profile = Some(ProfileKind::Plain);
    config.listeners[0].addr = if cfg!(windows) {
        "shamir-db"
    } else {
        "relative.sock"
    }
    .into();
    let error = config.validate().expect_err("invalid IPC address rejected");
    assert!(error.to_string().contains("listeners[0]"));
}

#[test]
fn accepts_default_log_level_when_omitted() {
    // No `logging:` block at all; default must kick in.
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    assert_eq!(cfg.logging.level, "info");
    // argon2_concurrent_max also defaulted.
    assert_eq!(cfg.argon2_concurrent_max, 64);
    cfg.validate().expect("validate ok");
}

#[test]
fn kdf_override_applies_per_listener() {
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: ws
        addr: 0.0.0.0:7333
        profile: tls_no_export
        path: /shamir/v1/browser
        kdf_override: {
            memory_kb: 65536
            time: 4
            parallelism: 1
            argon2_version: 19
        }
        browser_origin_allowlist: [
            https://app.example.com
        ]
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    cfg.validate().expect("validate ok");

    let l = &cfg.listeners[0];
    let over = l.kdf_override.as_ref().expect("override present");
    assert_eq!(
        *over,
        KdfConfig {
            memory_kb: 65536,
            time: 4,
            parallelism: 1,
            argon2_version: 0x13,
        }
    );
    // And the defaults are still the higher value, untouched.
    assert_eq!(cfg.kdf_defaults.memory_kb, 131_072);
}

#[test]
fn parses_allow_public_metrics_true_when_set() {
    // M-tier audit M5 follow-up: `observability.allow_public_metrics`
    // must round-trip to `true` when the operator explicitly opts in —
    // this is the config-file-level knob that lets a non-loopback
    // observability bind through `server_launcher/launch.rs`'s enforcement.
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}

observability: {
    addr: 0.0.0.0:9090
    allow_public_metrics: true
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    cfg.validate().expect("validate ok");
    assert_eq!(cfg.observability.addr, "0.0.0.0:9090");
    assert!(
        cfg.observability.allow_public_metrics,
        "allow_public_metrics: true in the source must round-trip to true"
    );
}

#[test]
fn defaults_allow_public_metrics_to_false_when_omitted() {
    // Regression: whether the whole `observability` block is omitted, or
    // present but without `allow_public_metrics`, the field must default
    // to `false` — preserving today's safe-by-default behavior for every
    // existing config file that doesn't mention this new knob.
    let cfg: Config = ktav::from_str(minimal_tcp_tls()).expect("parse ok");
    cfg.validate().expect("validate ok");
    assert!(
        !cfg.observability.allow_public_metrics,
        "allow_public_metrics must default to false when the whole \
         observability block is omitted"
    );

    let src_with_block_but_no_field = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}

observability: {
    addr: 127.0.0.1:9090
}
";
    let cfg2: Config = ktav::from_str(src_with_block_but_no_field).expect("parse ok");
    cfg2.validate().expect("validate ok");
    assert!(
        !cfg2.observability.allow_public_metrics,
        "allow_public_metrics must default to false when the \
         observability block is present but doesn't mention the field"
    );
}

#[test]
fn loads_from_file() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shamir-server.ktav");
    {
        let mut f = std::fs::File::create(&path).expect("create file");
        f.write_all(minimal_tcp_tls().as_bytes()).expect("write");
    }
    let cfg = Config::from_file(&path).expect("from_file ok");
    cfg.validate().expect("validate ok");
    assert_eq!(cfg.listeners.len(), 1);
    assert_eq!(cfg.listeners[0].profile, Some(ProfileKind::TlsExporter));
}

// =============== validation-failure tests ===============

#[test]
fn rejects_plain_on_non_loopback() {
    // Same as minimal, but profile=plain on 0.0.0.0 — must be refused.
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7334
        profile: plain
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    let err = cfg.validate().expect_err("must reject plain on 0.0.0.0");
    let _msg = format!("{err}");
    assert!(matches!(err, ConfigError::Validation(_)), "got {err:?}");
}

#[test]
fn rejects_browser_endpoint_without_origin_allowlist() {
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: ws
        addr: 0.0.0.0:7333
        profile: tls_no_export
        path: /shamir/v1/browser
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    let err = cfg.validate().expect_err("must reject browser w/o origin");
    assert!(matches!(err, ConfigError::Validation(_)), "got {err:?}");
    let _msg = format!("{err}");
}

#[test]
fn rejects_kdf_below_floor() {
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 1024
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    let err = cfg.validate().expect_err("must reject low memory_kb");
    assert!(matches!(err, ConfigError::Validation(_)), "got {err:?}");
    let _msg = format!("{err}");
}

#[test]
fn rejects_invalid_addr() {
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: not-an-addr
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    let err = cfg.validate().expect_err("must reject bad addr");
    assert!(matches!(err, ConfigError::Validation(_)), "got {err:?}");
    let _msg = format!("{err}");
}

#[test]
fn rejects_unix_listener_with_empty_addr() {
    // Built directly (not round-tripped through ktav text) — an empty
    // string as a ktav scalar has no unambiguous quoted-literal syntax to
    // rely on here; constructing the struct in Rust isolates this test to
    // exactly the `validate_listener` branch under test.
    let mut cfg: Config = ktav::from_str(minimal_tcp_tls()).expect("parse ok");
    cfg.listeners = vec![ListenerConfig {
        kind: ListenerKind::Unix,
        addr: String::new(),
        profile: Some(ProfileKind::Plain),
        path: None,
        kdf_override: None,
        browser_origin_allowlist: vec![],
        http: Default::default(),
    }];
    let err = cfg.validate().expect_err("must reject empty unix addr");
    assert!(matches!(err, ConfigError::Validation(_)), "got {err:?}");
    let _msg = format!("{err}");
}

#[test]
fn rejects_unix_listener_with_non_plain_profile() {
    // TRANSPORT_UNIX.md: local IPC has no TLS distinction — always plain.
    let src = "\
data_dir: /var/lib/shamir-db

kdf_defaults: {
    memory_kb: 131072
    time: 4
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: unix
        addr: __IPC_ADDR__
        profile: tls_exporter
    }
]

tls: {
    cert_path: /var/lib/shamir-db/cert.pem
    key_path: /var/lib/shamir-db/key.pem
}
";
    let cfg: Config = ktav::from_str(src).expect("parse ok");
    let err = cfg
        .validate()
        .expect_err("must reject kind=unix with a non-plain profile");
    assert!(matches!(err, ConfigError::Validation(_)), "got {err:?}");
    let _msg = format!("{err}");
}
