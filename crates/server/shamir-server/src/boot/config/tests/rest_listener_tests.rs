//! Strict schema for the optional `security.rest_listener` block: absent
//! and disabled sections keep parsing, an enabled section needs a valid
//! socket `addr` and a canonical lowercase `authority`, unknown keys are
//! refused naming the key, and the nonce lifetime stays within the cap.
//! Also the per-listener `authority` of key login.

use crate::config::{Config, ConfigError, ListenerConfig, ListenerKind};

fn base_config() -> String {
    concat!(
        "data_dir: /var/lib/shamir-db\n",
        "kdf_defaults: {\n",
        "    memory_kb: 131072\n",
        "    time: 4\n",
        "    parallelism: 1\n",
        "    argon2_version: 19\n",
        "}\n",
        "listeners: [\n",
        "    {\n",
        "        kind: tcp\n",
        "        addr: 127.0.0.1:7340\n",
        "        profile: tls_exporter\n",
        "    }\n",
        "]\n",
        "tls: {\n",
        "    cert_path: cert.pem\n",
        "    key_path: key.pem\n",
        "}\n",
    )
    .to_string()
}

fn rest_config(security_block: &str) -> String {
    format!(
        "{}\nsecurity: {{\n    rest_listener: {{\n{}    }}\n}}\n",
        base_config(),
        security_block
    )
}

#[test]
fn absent_rest_listener_parses_and_is_none() {
    let cfg: Config =
        ktav::from_str(&base_config()).expect("config without rest_listener must parse");
    cfg.validate().expect("must validate");
    assert!(cfg.security.rest_listener.is_none());
}

#[test]
fn disabled_rest_listener_parses_and_is_some_disabled() {
    let source = rest_config("        enabled: false\n");
    let cfg: Config = ktav::from_str(&source).expect("disabled rest_listener must parse");
    cfg.validate().expect("disabled section must validate");
    let rest = cfg
        .security
        .rest_listener
        .expect("rest_listener block must be Some");
    assert!(!rest.enabled);
}

#[test]
fn enabled_rest_listener_parses_and_derives_audience() {
    let source = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&source).expect("enabled rest_listener must parse");
    cfg.validate().expect("enabled section must validate");
    let rest = cfg
        .security
        .rest_listener
        .expect("rest_listener block must be Some");
    assert!(rest.enabled);
    assert_eq!(rest.addr, "127.0.0.1:0");
    let server = shamir_transport_http::RestServerConfig::new(rest.authority.clone())
        .expect("canonical authority must build a RestServerConfig");
    assert_eq!(server.audience(), "rest:localhost:8443");
}

#[test]
fn enabled_rest_listener_requires_non_empty_addr() {
    let source = rest_config("        enabled: true\n        authority: localhost:8443\n");
    let cfg: Config =
        ktav::from_str(&source).expect("enabled rest_listener without addr must parse");
    let err = cfg
        .validate()
        .expect_err("missing addr must fail validation");
    match err {
        ConfigError::Validation(msg) => {
            assert!(msg.contains("rest_listener"), "message: {msg}");
            assert!(msg.contains("addr"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}

#[test]
fn enabled_rest_listener_rejects_unparseable_addr() {
    let source = rest_config(
        "        enabled: true\n        addr: not-an-addr\n        authority: localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&source).expect("rest_listener with bad addr must parse");
    let err = cfg.validate().expect_err("bad addr must fail validation");
    match err {
        ConfigError::Validation(msg) => {
            assert!(msg.contains("rest_listener.addr"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}

#[test]
fn enabled_rest_listener_rejects_non_canonical_authority() {
    let source = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: Localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&source).expect("rest_listener with bad authority must parse");
    let err = cfg.validate().expect_err("uppercase authority must fail");
    match err {
        ConfigError::Validation(msg) => {
            assert!(msg.contains("rest_listener.authority"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}

#[test]
fn unknown_key_inside_rest_listener_is_refused_naming_the_key() {
    let source = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: localhost:8443\n        tls: false\n",
    );
    let err = ktav::from_str::<Config>(&source)
        .expect_err("unknown key inside rest_listener must be refused");
    let rendered = err.to_string();
    assert!(rendered.contains("tls"), "error: {rendered}");
}

#[test]
fn a_complete_rest_listener_starts_and_an_incomplete_one_is_refused() {
    let complete = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&complete).expect("enabled rest_listener must parse");
    cfg.validate_for_launch()
        .expect("a complete section starts");
    assert_eq!(
        cfg.security.rest_listener.map(|rest| rest.nonce_ttl_ms),
        Some(30_000),
        "the nonce lifetime defaults to the protocol cap"
    );

    for (incomplete, names) in [
        (
            "        enabled: true\n        addr: 127.0.0.1:0\n",
            "authority",
        ),
        (
            "        enabled: true\n        authority: localhost:8443\n",
            "addr",
        ),
    ] {
        let cfg: Config = ktav::from_str(&rest_config(incomplete)).expect("must parse");
        match cfg.validate_for_launch() {
            Err(ConfigError::Validation(msg)) => {
                assert!(msg.contains("rest_listener"), "message: {msg}");
                assert!(msg.contains(names), "message: {msg}");
            }
            other => panic!("expected the launch to refuse {names}, got {other:?}"),
        }
    }
}

#[test]
fn rest_nonce_lifetime_is_bounded_by_the_protocol_cap() {
    for ttl in ["0", "30001"] {
        let source = rest_config(&format!(
            "        enabled: true\n        addr: 127.0.0.1:0\n        authority: localhost:8443\n        nonce_ttl_ms: {ttl}\n",
        ));
        let cfg: Config = ktav::from_str(&source).expect("must parse");
        match cfg.validate() {
            Err(ConfigError::Validation(msg)) => {
                assert!(msg.contains("nonce_ttl_ms"), "message: {msg}");
            }
            other => panic!("expected {ttl} ms to be refused, got {other:?}"),
        }
    }
}

fn listener(addr: &str) -> ListenerConfig {
    let mut cfg: Config = ktav::from_str(&base_config()).expect("base config must parse");
    let mut listener = cfg.listeners.remove(0);
    listener.addr = addr.to_owned();
    listener
}

#[test]
fn key_login_authorities_default_to_the_bound_loopback_address_and_localhost() {
    let authorities = |addr: &str, bound: &str| {
        listener(addr).key_login_authorities(Some(bound.parse().expect("bound")))
    };
    assert_eq!(
        authorities("127.0.0.1:7340", "127.0.0.1:7340"),
        ["127.0.0.1:7340", "localhost:7340"]
    );
    // Port 0: what was bound counts, not what was configured.
    assert_eq!(
        authorities("[::1]:0", "[::1]:49152"),
        ["[::1]:49152", "localhost:49152"]
    );
    for addr in ["0.0.0.0:7340", "[::]:7340", "192.0.2.10:7340"] {
        assert!(authorities(addr, addr).is_empty(), "{addr}");
    }

    // A configured authority is the only one, loopback or not.
    for addr in ["0.0.0.0:7340", "127.0.0.1:7340"] {
        let mut set = listener(addr);
        set.authority = Some("db.example.com:7340".to_owned());
        assert_eq!(
            set.key_login_authorities(Some(addr.parse().expect("bound"))),
            ["db.example.com:7340"]
        );
    }

    let mut ipc = listener("/run/shamir-db.sock");
    ipc.kind = ListenerKind::Unix;
    assert_eq!(ipc.key_login_authorities(None), ["/run/shamir-db.sock"]);
}

#[test]
fn listener_authority_must_be_canonical() {
    let mut cfg: Config = ktav::from_str(&base_config()).expect("base config must parse");
    cfg.listeners[0].authority = Some("db.example.com:7340".to_owned());
    cfg.validate().expect("canonical authority");

    cfg.listeners[0].authority = Some("https://DB.example.com".to_owned());
    match cfg.validate() {
        Err(ConfigError::Validation(msg)) => {
            assert!(msg.contains("listeners[0].authority"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}
