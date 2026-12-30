//! Strict schema for the listener and security blocks: obsolete keys removed
//! with the token/HTTP-login surface are rejected at parse time with the
//! offending key named, while every valid listener shape still parses.

use crate::config::{Config, ListenerConfig, ListenerKind, ProfileKind, SecurityConfig};

fn config_with_listeners(listeners: &[String]) -> String {
    let mut src = String::from(concat!(
        "data_dir: /var/lib/shamir-db\n",
        "kdf_defaults: {\n",
        "    memory_kb: 131072\n",
        "    time: 4\n",
        "    parallelism: 1\n",
        "    argon2_version: 19\n",
        "}\n",
        "listeners: [\n",
    ));
    for listener in listeners {
        src.push_str(listener);
        src.push('\n');
    }
    src.push_str(concat!(
        "]\n",
        "tls: {\n",
        "    cert_path: cert.pem\n",
        "    key_path: key.pem\n",
        "}\n",
    ));
    src
}

fn listener_body(kind: &str) -> &'static str {
    match kind {
        "tcp" => "        kind: tcp\n        addr: 127.0.0.1:7340\n        profile: tls_exporter",
        "ws" => "        kind: ws\n        addr: 127.0.0.1:7340\n        profile: tls_exporter\n        path: /shamir/v1",
        "unix" => "        kind: unix\n        addr: /tmp/shamir-config-strict.sock\n        profile: plain",
        other => panic!("unknown listener kind {other}"),
    }
}

fn listener_with(kind: &str, extra: &str) -> String {
    if extra.is_empty() {
        format!("    {{\n{}\n    }}", listener_body(kind))
    } else {
        format!("    {{\n{}\n        {extra}\n    }}", listener_body(kind))
    }
}

#[test]
fn argon2_concurrency_defaults_to_six_and_validates_overrides() {
    let src = config_with_listeners(&[listener_with("tcp", "")]);
    let cfg: Config = ktav::from_str(&src).unwrap();
    cfg.validate().unwrap();
    assert_eq!(cfg.argon2_concurrent_max, 6);

    for value in [1, 12, 1024, 0, 1025] {
        let input = format!("{src}argon2_concurrent_max: {value}\n");
        let cfg: Config = ktav::from_str(&input).unwrap();
        assert_eq!(cfg.argon2_concurrent_max, value);
        assert_eq!(cfg.validate().is_ok(), (1..=1024).contains(&value));
    }
}

/// #2600 — the default concurrency keeps the password hashing within half the
/// memory limit of the shipped service. The old default of 64 asked for 8 GiB
/// against a limit of 4.
#[test]
fn the_default_argon2_ceiling_fits_the_service_memory_limit() {
    let unit = include_str!("../../../../../../../deploy/shamir-db.service");
    let limit_gib: u64 = unit
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemoryMax=")?
                .strip_suffix('G')?
                .parse()
                .ok()
        })
        .expect("the unit sets MemoryMax in gigabytes");
    let src = config_with_listeners(&[listener_with("tcp", "")]);
    let cfg: Config = ktav::from_str(&src).unwrap();
    let ceiling_kib = u64::from(cfg.argon2_concurrent_max) * u64::from(cfg.kdf_defaults.memory_kb);
    assert!(
        ceiling_kib * 2 <= limit_gib * 1024 * 1024,
        "{ceiling_kib} KiB against {limit_gib} GiB"
    );
}

#[test]
fn every_valid_listener_kind_still_parses() {
    let tcp: ListenerConfig = ktav::from_str(&listener_with("tcp", ""))
        .expect("tcp listener with its valid keys must parse");
    assert_eq!(tcp.kind, ListenerKind::Tcp);
    assert_eq!(tcp.profile, Some(ProfileKind::TlsExporter));
    assert!(tcp.kdf_override.is_none());

    let ws_source = "\
    {
        kind: ws
        addr: 127.0.0.1:7340
        profile: tls_no_export
        path: /shamir/v1/browser
        kdf_override: {
            memory_kb: 65536
            time: 3
            parallelism: 1
            argon2_version: 19
        }
        browser_origin_allowlist: [
            https://app.example.com
        ]
    }";
    let ws: ListenerConfig =
        ktav::from_str(ws_source).expect("ws listener with all keys must parse");
    assert_eq!(ws.kind, ListenerKind::Ws);
    assert_eq!(ws.profile, Some(ProfileKind::TlsNoExport));
    assert_eq!(ws.path.as_deref(), Some("/shamir/v1/browser"));
    assert_eq!(ws.browser_origin_allowlist, vec!["https://app.example.com"]);
    assert!(ws.kdf_override.is_some());

    let unix: ListenerConfig = ktav::from_str(&listener_with("unix", ""))
        .expect("unix listener with its valid keys must parse");
    assert_eq!(unix.kind, ListenerKind::Unix);
    assert_eq!(unix.profile, Some(ProfileKind::Plain));

    let tcp_listener = listener_with("tcp", "");
    let ws_listener = listener_with("ws", "browser_origin_allowlist: [https://app.example.com]")
        .replace("profile: tls_exporter", "profile: tls_no_export");
    let cfg: Config = ktav::from_str(&config_with_listeners(&[tcp_listener, ws_listener]))
        .expect("config with valid listeners must parse");
    cfg.validate()
        .expect("config with valid listeners must validate");
}

#[test]
fn listener_kind_profile_matrix_matches_launcher_support() {
    let pairs = [
        ("tcp", "tls_exporter", true),
        ("tcp", "tls_no_export", false),
        ("tcp", "plain", true),
        ("ws", "tls_exporter", true),
        ("ws", "tls_no_export", true),
        ("ws", "plain", false),
        ("quic", "tls_exporter", true),
        ("quic", "tls_no_export", true),
        ("quic", "plain", false),
        ("unix", "tls_exporter", false),
        ("unix", "tls_no_export", false),
        ("unix", "plain", true),
    ];

    for (kind, profile, supported) in pairs {
        let addr = if kind == "unix" {
            "/tmp/shamir-config-strict.sock"
        } else {
            "127.0.0.1:7340"
        };
        let path = if kind == "ws" {
            "        path: /shamir/v1\n"
        } else {
            ""
        };
        let allowlist = if profile == "tls_no_export" && kind != "tcp" {
            "        browser_origin_allowlist: [\n            https://app.example.com\n        ]\n"
        } else {
            ""
        };
        let listener = format!(
            "    {{\n        kind: {kind}\n        addr: {addr}\n        profile: {profile}\n{path}{allowlist}    }}"
        );
        let source = config_with_listeners(&[listener]);
        let mut config: Config = ktav::from_str(&source).expect("matrix case parses");
        if cfg!(windows) && kind == "unix" {
            config.listeners[0].addr = r"\\.\pipe\shamir-config-strict".to_owned();
        }
        let result = config.validate();
        if supported {
            assert!(result.is_ok(), "supported {kind}/{profile}: {result:?}");
        } else {
            let message = result
                .expect_err("unsupported pair is rejected")
                .to_string();
            assert!(
                message.contains(&format!(
                    "unsupported listener pair: kind={kind}, profile={profile}"
                )),
                "matrix case {kind}/{profile}: {message}"
            );
            assert!(
                message.contains("allowed profiles:"),
                "matrix case {kind}/{profile}: {message}"
            );
        }
    }
}

#[test]
fn removed_http_listener_keys_are_refused_naming_the_key() {
    const REMOVED: &[(&str, &str)] = &[
        ("max_request_body_bytes", "max_request_body_bytes: 1024"),
        ("head_timeout_ms", "head_timeout_ms: 50"),
        ("body_timeout_ms", "body_timeout_ms: 200"),
        ("request_timeout_ms", "request_timeout_ms: 1000"),
        ("tls", "tls: false"),
        ("allow_plaintext_remote", "allow_plaintext_remote: true"),
        ("allow_plaintext_write", "allow_plaintext_write: true"),
        ("external_tls", "external_tls: true"),
        ("allow_self_signed", "allow_self_signed: true"),
        ("trusted_proxies", "trusted_proxies: [127.0.0.1/32]"),
        (
            "host_authority_allowlist",
            "host_authority_allowlist: [example.com]",
        ),
        ("login", "login: { enabled: true }"),
        ("authority_allowlist", "authority_allowlist: [localhost]"),
    ];
    for kind in ["tcp", "ws", "unix"] {
        for &(key, entry) in REMOVED {
            let source = listener_with(kind, entry);
            let err = match ktav::from_str::<ListenerConfig>(&source) {
                Ok(_) => panic!("listener {kind} must refuse removed key {key}"),
                Err(err) => err,
            };
            let msg = err.to_string();
            assert!(
                msg.contains(key),
                "case {kind}/{key}: error must name key, got {msg:?}"
            );
            let cfg_source = config_with_listeners(&[source]);
            let err = match ktav::from_str::<Config>(&cfg_source) {
                Ok(_) => panic!("config must refuse removed listener key {key}"),
                Err(err) => err,
            };
            assert!(
                err.to_string().contains(key),
                "case {kind}/{key}: Config error must name key, got {err}"
            );
        }
    }
}

#[test]
fn stale_security_key_login_enumeration_hardening_is_rejected() {
    let err = ktav::from_str::<SecurityConfig>("login_enumeration_hardening: true\n")
        .expect_err("stale security key must be rejected");
    assert!(
        err.to_string().contains("login_enumeration_hardening"),
        "error must name the stale key, got {err}"
    );
    let listener = listener_with("tcp", "");
    let src = format!(
        "{}security: {{\n    login_enumeration_hardening: true\n}}\n",
        config_with_listeners(&[listener])
    );
    let err =
        ktav::from_str::<Config>(&src).expect_err("config must reject the stale security key");
    let msg = err.to_string();
    assert!(
        msg.contains("login_enumeration_hardening"),
        "Config error must name the stale key, got {msg}"
    );
}

#[test]
fn valid_security_block_still_parses() {
    let security: SecurityConfig =
        ktav::from_str("auth_init_rate_per_second: 10\n").expect("valid security block must parse");
    assert_eq!(security.auth_init_rate_per_second, 10);
}

/// Every block of the settings refuses a misspelt key and names both.
#[test]
fn a_misspelt_key_in_any_block_is_refused_naming_key_and_block() {
    let base = config_with_listeners(&[listener_with("tcp", "")]);
    ktav::from_str::<Config>(&base).expect("the base config must parse");
    let cases = [
        ("logging", "slow_query_treshold_ms: 1"),
        ("observability", "adress: x"),
        ("audit", "retention_day: 1"),
        ("security", "export_rot: /x"),
        ("security.connection", "max_active_conections: 1"),
        ("security.query_limits", "max_ofset: 1"),
        ("security.tx", "max_tx_byte: 1"),
        ("security.cursors", "idle_timeout_sec: 1"),
        ("security.jack_listener", "max_request_byte: 1"),
        ("replication", "upstream_pin: x"),
        ("read_cache", "max_byte: 1"),
    ];
    for (section, key) in cases {
        let names: Vec<&str> = section.split('.').collect();
        let mut entry = String::new();
        for name in &names {
            entry.push_str(&format!("{name}: {{\n"));
        }
        entry.push_str(&format!("{key}\n"));
        entry.push_str(&"}\n".repeat(names.len()));
        let source = format!("{base}{entry}");
        let message = ktav::from_str::<Config>(&source)
            .expect_err(section)
            .to_string();
        let misspelt = key.split(':').next().unwrap_or(key);
        assert!(
            message.contains(&format!("section `{section}`")),
            "{section}: the block must be named: {message}"
        );
        assert!(
            message.contains(misspelt),
            "{section}: the key must be named: {message}"
        );
    }
    for (section, from, to) in [
        ("kdf_defaults", "    time: 4\n", "    time: 4\n    tme: 4\n"),
        (
            "tls",
            "cert_path: cert.pem\n",
            "cert_path: cert.pem\n    cert: x\n",
        ),
    ] {
        let message = ktav::from_str::<Config>(&base.replace(from, to))
            .expect_err(section)
            .to_string();
        assert!(
            message.contains(&format!("section `{section}`")),
            "{message}"
        );
    }
}

#[test]
fn kdf_above_the_client_ceiling_is_refused() {
    let base = config_with_listeners(&[listener_with("tcp", "")]);
    for (from, to) in [
        ("memory_kb: 131072", "memory_kb: 524288"),
        ("time: 4", "time: 10"),
        ("parallelism: 1", "parallelism: 9"),
    ] {
        let config: Config = ktav::from_str(&base.replace(from, to)).expect("parse");
        let message = config.validate().expect_err(to).to_string();
        assert!(message.contains("clients refuse"), "{message}");
    }
}

#[test]
fn shipped_examples_parse_and_validate() {
    for example in [
        include_str!("../../../../../../../deploy/server.example.ktav"),
        include_str!("../../../../../../../deploy/server.small.example.ktav"),
        include_str!("../../../../../../../deploy/server.medium.example.ktav"),
        include_str!("../../../../../../../deploy/server.large.example.ktav"),
    ] {
        let config: Config = ktav::from_str(example).expect("example parses");
        config.validate().expect("example validates");
    }
}

#[test]
fn check_refuses_a_half_present_tls_pair() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("cert.pem"), b"x").expect("cert");
    let source = config_with_listeners(&[listener_with("tcp", "")]).replace(
        "cert_path: cert.pem",
        &format!(
            "cert_path: {}",
            dir.path()
                .join("cert.pem")
                .display()
                .to_string()
                .replace('\\', "/")
        ),
    );
    let config: Config = ktav::from_str(&source).expect("parse");
    config.validate().expect("the settings alone are valid");
    let message = config
        .check_for_start()
        .expect_err("one of the two files is missing")
        .to_string();
    assert!(message.contains("half-present"), "{message}");
}

#[test]
fn a_quic_listener_is_always_encrypted() {
    let quic = |profile: &str, extra: &str| {
        let listener = format!(
            "    {{\n        kind: quic\n        addr: 127.0.0.1:7340\n        profile: {profile}\n{extra}    }}"
        );
        let config: Config = ktav::from_str(&config_with_listeners(&[listener])).expect("parse");
        assert_eq!(config.listeners[0].kind, ListenerKind::Quic);
        config.validate()
    };
    quic("tls_exporter", "").expect("the native profile");
    let open = quic("tls_no_export", "")
        .expect_err("a browser endpoint needs an origin allowlist")
        .to_string();
    assert!(open.contains("browser_origin_allowlist"), "{open}");
    let allowlist = |origin: &str| {
        format!("        browser_origin_allowlist: [\n            {origin}\n        ]\n")
    };
    quic("tls_no_export", &allowlist("https://app.example.com")).expect("the browser profile");
    let app = allowlist("https://app.example.com");
    quic(
        "tls_no_export",
        &format!("        path: /shamir/v1/browser\n{app}"),
    )
    .expect("the one path it serves");
    let other_path = quic("tls_no_export", &format!("        path: /db\n{app}"))
        .expect_err("another path would never be served")
        .to_string();
    assert!(other_path.contains("remove `path`"), "{other_path}");
    let unsafe_origin = quic("tls_no_export", &allowlist("http://app.example.com"))
        .expect_err("a never-safe origin")
        .to_string();
    assert!(unsafe_origin.contains("unsafe origin"), "{unsafe_origin}");
}
