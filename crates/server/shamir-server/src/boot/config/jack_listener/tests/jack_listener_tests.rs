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
}

#[test]
fn enabled_jack_refuses_at_check_for_start_with_a_clear_message() {
    let enabled = parse(
        "        enabled: true\n        addr: 127.0.0.1:7444\n        audience: db.example.com\n",
    );
    let error = enabled
        .check_for_start()
        .expect_err("an enabled listener must be refused");
    match error {
        ConfigError::Validation(message) => {
            assert!(
                message.contains("security.jack_listener.enabled"),
                "{message}"
            );
            assert!(message.contains("not supported yet"), "{message}");
            assert!(message.contains("no mcp-jack listener"), "{message}");
        }
        other => panic!("expected a startup configuration refusal, got {other:?}"),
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
