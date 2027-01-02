use std::time::Duration;

use crate::config::{Config, ConfigError, JackEncryptionConfig, JackListenerConfig};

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
    .to_owned()
}

fn config(jack: &str) -> String {
    format!(
        "{}\nsecurity: {{\n    jack_listener: {{\n{}    }}\n}}\n",
        base_config(),
        jack
    )
}

fn parse(jack: &str) -> Config {
    ktav::from_str(&config(jack)).expect("JACK config parses")
}

#[test]
fn absent_and_disabled_jack_settings_default_without_enabling_listener() {
    let absent: Config = ktav::from_str(&base_config()).expect("base config parses");
    absent
        .validate_for_launch()
        .expect("absent JACK settings are valid");
    assert_eq!(absent.security.jack_listener, JackListenerConfig::default());

    let disabled = parse("        enabled: false\n");
    disabled
        .validate_for_launch()
        .expect("disabled JACK settings are valid");
    assert!(!disabled.security.jack_listener.enabled);
    assert_eq!(
        disabled.security.jack_listener.encryption,
        JackEncryptionConfig::Required
    );
    assert_eq!(disabled.security.jack_listener.max_request_bytes, 1_048_576);
    assert_eq!(disabled.security.jack_listener.max_reply_bytes, 1_048_576);
    assert_eq!(disabled.security.jack_listener.idle_timeout_secs, 900);
    assert_eq!(disabled.security.jack_listener.max_sessions_per_user, 8);
    assert_eq!(disabled.security.jack_listener.max_requests_per_key, 16);
}

#[test]
fn an_enabled_listener_needs_an_address_and_an_audience() {
    let enabled = parse(
        "        enabled: true\n        addr: 127.0.0.1:7444\n        audience: db.example.com\n",
    );
    enabled.check_for_start().expect("a complete listener");

    for (body, needle) in [
        ("        enabled: true\n", "`addr`"),
        (
            "        enabled: true\n        audience: db.example.com\n",
            "`addr`",
        ),
        (
            "        enabled: true\n        addr: 127.0.0.1:7444\n",
            "audience",
        ),
    ] {
        match parse(body).check_for_start() {
            Err(ConfigError::Validation(message)) => {
                assert!(message.contains("security.jack_listener."), "{message}");
                assert!(message.contains(needle), "expected {needle} in {message}");
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
    }
}

/// ktav reads a value that starts with `[` as an array, so an IPv6 address is
/// written after the raw marker `::`.
#[test]
fn an_ipv6_address_with_a_port_is_written_after_two_colons() {
    let raw = parse(
        "        enabled: true\n        addr:: [::1]:7444\n        audience: db.example.com\n",
    );
    assert_eq!(raw.security.jack_listener.addr, "[::1]:7444");
    raw.check_for_start().expect("an IPv6 listener");

    let plain = config("        addr: [::1]:7444\n        audience: db.example.com\n");
    assert!(ktav::from_str::<Config>(&plain).is_err());
}

fn enabled_with(member: &str) -> Config {
    parse(&format!(
        "        enabled: true\n        addr: 127.0.0.1:7444\n        audience: db.example.com\n        {member}\n"
    ))
}

#[test]
fn limits_beyond_what_the_listener_takes_are_refused_when_it_is_enabled() {
    for (member, most) in [
        ("max_request_bytes", 16 * 1024 * 1024),
        ("max_reply_bytes", 1024 * 1024),
        ("idle_timeout_secs", 900),
        ("max_sessions_per_user", 4095),
        ("max_requests_per_key", 64),
    ] {
        enabled_with(&format!("{member}: {most}"))
            .validate()
            .expect("the highest value");
        let above = format!("{member}: {}", most + 1);
        let error = enabled_with(&above).validate();
        assert!(
            matches!(&error, Err(ConfigError::Validation(message))
                if message.contains(member)),
            "{error:?}"
        );
        // A file from before the listener existed still starts.
        parse(&format!("        {above}\n"))
            .validate()
            .expect("a disabled listener");
    }
    let error = enabled_with("max_reply_bytes: 1023").validate();
    assert!(error.is_err(), "a refusal would not fit");
}

#[test]
fn max_sessions_per_user_is_strictly_below_the_4096_jack_total_at_startup() {
    let total = shamir_transport_jack::JackLimits::default().max_sessions_total;
    assert_eq!(total, 4096);

    enabled_with(&format!("max_sessions_per_user: {}", total - 1))
        .check_for_start()
        .expect("one below the total is allowed");

    let error = enabled_with(&format!("max_sessions_per_user: {total}"))
        .check_for_start()
        .expect_err("the per-user limit must be below the listener total");
    assert!(
        matches!(&error, ConfigError::Validation(message)
            if message.contains("security.jack_listener.max_sessions_per_user")
                && message.contains("1..=4095")
                && message.contains("strictly below the JACK total session limit")),
        "unexpected startup error: {error}"
    );
}

/// The transport gets the limits of the settings, and more time than the
/// longest query may take.
#[test]
fn the_transport_gets_the_settings() {
    let cfg = parse(concat!(
        "        addr: 127.0.0.1:7444\n",
        "        audience: db.example.com\n",
        "        max_request_bytes: 4096\n",
        "        max_reply_bytes: 2048\n",
        "        max_sessions_per_user: 5\n",
        "        max_requests_per_key: 3\n",
    ));
    let transport = cfg.security.jack_listener.transport(60);
    let transport = transport.expect("valid settings");
    assert_eq!(transport.addr(), "127.0.0.1:7444".parse().unwrap());
    assert_eq!(transport.audience(), "db.example.com");
    let limits = transport.limits();
    assert_eq!(limits.max_body_bytes, 4096);
    assert_eq!(limits.max_response_bytes, 2048);
    assert_eq!(limits.max_sessions_per_user, 5);
    assert_eq!(limits.requests_per_key(), 3);
    assert!(limits.dispatch_timeout > Duration::from_secs(60));
}

/// One host can use all requests of its key; it has at least 16 connections.
#[test]
fn an_address_may_have_as_many_connections_as_a_key_requests() {
    for (requests, connections) in [(1, 16), (16, 16), (17, 17), (64, 64)] {
        let cfg = enabled_with(&format!("max_requests_per_key: {requests}"));
        let transport = cfg.security.jack_listener.transport(60);
        let limits = *transport.expect("valid settings").limits();
        assert_eq!(limits.requests_per_key(), requests);
        assert_eq!(limits.max_per_address, connections);
    }
}

#[test]
fn disabled_jack_rejects_bad_address_audience_encryption_and_sizes() {
    for (body, needle) in [
        ("        addr: not-an-address\n", "jack_listener.addr"),
        ("        addr: 127.0.0.1:7444\n", "audience"),
        (
            "        addr: 192.0.2.20:7444\n        audience: external.example\n        encryption: optional\n",
            "loopback",
        ),
        ("        max_request_bytes: 0\n", "max_request_bytes"),
        ("        max_reply_bytes: 0\n", "max_reply_bytes"),
        ("        idle_timeout_secs: 0\n", "idle_timeout_secs"),
        ("        max_sessions_per_user: 0\n", "max_sessions_per_user"),
        ("        max_requests_per_key: 0\n", "max_requests_per_key"),
    ] {
        let cfg: Config = ktav::from_str(&config(body)).expect("hostile value still parses");
        let error = cfg.validate().expect_err("invalid value must be refused");
        match error {
            ConfigError::Validation(message) => {
                assert!(message.contains(needle), "expected {needle} in {message}");
            }
            other => panic!("expected validation error, got {other:?}"),
        }
    }
}

#[test]
fn a_blank_audience_is_refused_when_an_address_is_set() {
    let mut cfg = parse("        addr: 127.0.0.1:7444\n        audience: local-jack\n");
    cfg.security.jack_listener.audience = " ".to_owned();
    let error = cfg.validate().expect_err("a blank audience is unsafe");
    assert!(
        matches!(&error, ConfigError::Validation(message) if message.contains("audience")),
        "unexpected error: {error}"
    );
}

#[test]
fn audience_control_characters_are_refused() {
    let mut cfg = parse("        audience: local-jack\n");
    cfg.security.jack_listener.audience = "bad\nname".to_owned();
    let error = cfg.validate().expect_err("audience controls are unsafe");
    assert!(
        matches!(&error, ConfigError::Validation(message) if message.contains("control characters")),
        "unexpected error: {error}"
    );
}

#[test]
fn optional_mode_without_a_bind_address_cannot_be_validated_as_loopback() {
    let no_addr = parse("        encryption: optional\n");
    assert!(
        matches!(no_addr.validate(), Err(ConfigError::Validation(message)) if message.contains("loopback")),
        "optional mode without an address must fail closed"
    );
}

#[test]
fn optional_encryption_is_allowed_only_for_loopback_addresses() {
    let localhost = parse(
        "        addr: 127.0.0.1:7444\n        encryption: optional\n        audience: local-jack\n",
    );
    localhost
        .validate()
        .expect("IPv4 loopback accepts optional encryption");

    let mut ipv6 = localhost;
    ipv6.security.jack_listener.addr = "[::1]:7444".to_owned();
    ipv6.validate()
        .expect("IPv6 loopback accepts optional encryption");
}

#[test]
fn unknown_jack_keys_are_rejected_and_name_the_hostile_key() {
    let error = ktav::from_str::<Config>(&config(
        "        enabled: false\n        max_body_bytes: 16\n",
    ))
    .expect_err("unknown field must not be ignored");
    let message = error.to_string();
    assert!(message.contains("max_body_bytes"), "{message}");
    assert!(message.contains("security.jack_listener"), "{message}");
}
