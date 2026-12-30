//! Strict settings for the experimental, not-yet-wired JACK listener.

use std::net::SocketAddr;

use serde::Deserialize;

use super::ConfigError;

/// Whether mcp-jack request encryption is mandatory.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JackEncryptionConfig {
    /// Reject unencrypted requests.
    #[default]
    Required,
    /// Permit unencrypted requests only on a loopback listener.
    Optional,
}

/// Settings reserved for the experimental mcp-jack listener.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JackListenerConfig {
    /// Listener is unavailable in this build.
    #[serde(default)]
    pub enabled: bool,
    /// Socket address (`host:port`). Empty while disabled.
    #[serde(default)]
    pub addr: String,
    /// Explicit audience verified by mcp-jack; never derived from `Host`.
    #[serde(default)]
    pub audience: String,
    /// Encryption policy for requests.
    #[serde(default)]
    pub encryption: JackEncryptionConfig,
    /// Maximum request body size in bytes. Default 1 MiB.
    #[serde(default = "default_max_request_bytes")]
    pub max_request_bytes: usize,
    /// Maximum reply body size in bytes. Default 1 MiB.
    #[serde(default = "default_max_reply_bytes")]
    pub max_reply_bytes: usize,
    /// Per-key session idle limit in seconds. Default 15 minutes.
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
}

impl Default for JackListenerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            addr: String::new(),
            audience: String::new(),
            encryption: JackEncryptionConfig::default(),
            max_request_bytes: default_max_request_bytes(),
            max_reply_bytes: default_max_reply_bytes(),
            idle_timeout_secs: default_idle_timeout_secs(),
        }
    }
}

fn default_max_request_bytes() -> usize {
    1024 * 1024
}

fn default_max_reply_bytes() -> usize {
    1024 * 1024
}

fn default_idle_timeout_secs() -> u64 {
    15 * 60
}

/// Validate JACK settings, then fail closed while this build has no listener.
pub(super) fn validate(config: &JackListenerConfig) -> Result<(), ConfigError> {
    if config.enabled {
        return Err(ConfigError::Validation(
            "security.jack_listener.enabled is not supported yet; this build has no mcp-jack listener".into(),
        ));
    }
    if config.max_request_bytes == 0 {
        return Err(ConfigError::Validation(
            "security.jack_listener.max_request_bytes must be >= 1".into(),
        ));
    }
    if config.max_reply_bytes == 0 {
        return Err(ConfigError::Validation(
            "security.jack_listener.max_reply_bytes must be >= 1".into(),
        ));
    }
    if config.idle_timeout_secs == 0 {
        return Err(ConfigError::Validation(
            "security.jack_listener.idle_timeout_secs must be >= 1".into(),
        ));
    }

    let addr = if config.addr.trim().is_empty() {
        None
    } else {
        Some(config.addr.parse::<SocketAddr>().map_err(|error| {
            ConfigError::Validation(format!(
                "security.jack_listener.addr `{}` is not a valid socket address: {error}",
                config.addr
            ))
        })?)
    };
    if addr.is_some() && config.audience.trim().is_empty() {
        return Err(ConfigError::Validation(
            "security.jack_listener.audience must be nonempty when addr is set".into(),
        ));
    }
    if !config.audience.is_empty() && config.audience.chars().any(char::is_control) {
        return Err(ConfigError::Validation(
            "security.jack_listener.audience must not contain control characters".into(),
        ));
    }
    if config.encryption == JackEncryptionConfig::Optional
        && !addr.is_some_and(|addr| addr.ip().is_loopback())
    {
        return Err(ConfigError::Validation(
            "security.jack_listener.encryption=optional requires a loopback addr".into(),
        ));
    }
    Ok(())
}
