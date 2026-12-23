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
