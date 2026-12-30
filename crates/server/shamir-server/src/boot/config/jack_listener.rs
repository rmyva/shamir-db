//! Strict settings of the experimental mcp-jack listener.

use std::net::SocketAddr;
use std::time::Duration;

use serde::Deserialize;
use shamir_transport_jack::{JackEncryption, JackLimits, JackServerConfig};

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

/// Settings of the experimental mcp-jack listener.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JackListenerConfig {
    /// Whether the listener runs. Without it no port is opened and no key made.
    #[serde(default)]
    pub enabled: bool,
    /// Socket address (`host:port`); an IPv6 one is written `addr:: [::1]:7444`.
    /// Needed when enabled.
    #[serde(default)]
    pub addr: String,
    /// Explicit audience verified by mcp-jack; never derived from `Host`. Needed
    /// when enabled.
    #[serde(default)]
    pub audience: String,
    /// Encryption policy for requests.
    #[serde(default)]
    pub encryption: JackEncryptionConfig,
    /// Maximum request body size in bytes, at most 16 MiB. Reading a body takes a
    /// large multiple of its size. Default 1 MiB.
    #[serde(default = "default_max_request_bytes")]
    pub max_request_bytes: usize,
    /// Maximum reply body size in bytes, 1024 to 1 MiB: clients refuse a larger
    /// one. Default 1 MiB.
    #[serde(default = "default_max_reply_bytes")]
    pub max_reply_bytes: usize,
    /// Per-key session idle limit in seconds, at most the 15 minutes every
    /// session has. Default 15 minutes.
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

/// The largest text a request in the named form may have.
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

/// What the clients of mcp-jack take, and what a refusal needs.
const REPLY_BYTES: std::ops::RangeInclusive<usize> = 1024..=1024 * 1024;

/// `SESSION_IDLE_TTL_NS` of the session families, which ends a session anyway.
const MAX_IDLE_SECS: u64 = 15 * 60;

/// Requests of one address per minute. Each is a connection of its own, so the
/// limit is far above that of logins and below that of an open session.
const REQUESTS_PER_ADDRESS_AND_MINUTE: usize = 3_000;

/// Time a request may take beside its execution: field names, places and bytes
/// it waits for, a bounded wait for visibility.
const TIME_BESIDE_EXECUTION: Duration = Duration::from_secs(30);

fn refused(message: impl std::fmt::Display) -> ConfigError {
    ConfigError::Validation(format!("security.jack_listener.{message}"))
}

impl JackListenerConfig {
    /// The settings as the transport takes them. A query may run
    /// `max_execution_secs`; its request gets that and a margin.
    pub(crate) fn transport(
        &self,
        max_execution_secs: u64,
    ) -> Result<JackServerConfig, ConfigError> {
        let encryption = match self.encryption {
            JackEncryptionConfig::Required => JackEncryption::Required,
            JackEncryptionConfig::Optional => JackEncryption::Optional,
        };
        let defaults = JackLimits::default();
        let limits = JackLimits {
            max_body_bytes: self.max_request_bytes,
            max_buffered_bytes: defaults
                .max_buffered_bytes
                .max(self.max_request_bytes.saturating_mul(4)),
            max_response_bytes: self.max_reply_bytes,
            dispatch_timeout: Duration::from_secs(max_execution_secs)
                .saturating_add(TIME_BESIDE_EXECUTION),
            max_requests_per_address: REQUESTS_PER_ADDRESS_AND_MINUTE,
            per_address_window: Duration::from_secs(60),
            ..defaults
        };
        JackServerConfig::new(self.socket_addr()?, self.audience.clone(), encryption)
            .and_then(|config| config.with_limits(limits))
            .map_err(|error| ConfigError::Validation(format!("security.jack_listener: {error}")))
    }

    fn socket_addr(&self) -> Result<SocketAddr, ConfigError> {
        self.addr.parse().map_err(|error| {
            refused(format_args!(
                "addr `{}` is not a valid socket address: {error}",
                self.addr
            ))
        })
    }
}

/// Validate the settings, also those of a disabled listener.
pub(super) fn validate(config: &JackListenerConfig) -> Result<(), ConfigError> {
    if !(1..=MAX_REQUEST_BYTES).contains(&config.max_request_bytes) {
        return Err(refused(format_args!(
            "max_request_bytes must be in 1..={MAX_REQUEST_BYTES}"
        )));
    }
    if !REPLY_BYTES.contains(&config.max_reply_bytes) {
        return Err(refused(format_args!(
            "max_reply_bytes must be in {}..={}",
            REPLY_BYTES.start(),
            REPLY_BYTES.end()
        )));
    }
    if !(1..=MAX_IDLE_SECS).contains(&config.idle_timeout_secs) {
        return Err(refused(format_args!(
            "idle_timeout_secs must be in 1..={MAX_IDLE_SECS}"
        )));
    }
    if config.audience.chars().any(char::is_control) {
        return Err(refused("audience must not contain control characters"));
    }

    if config.addr.trim().is_empty() {
        if config.enabled {
            return Err(refused("enabled requires a non-empty `addr`"));
        }
        if config.encryption == JackEncryptionConfig::Optional {
            return Err(refused("encryption=optional requires a loopback addr"));
        }
        return Ok(());
    }
    let addr = config.socket_addr()?;
    if config.audience.trim().is_empty() {
        return Err(refused("audience must be nonempty when addr is set"));
    }
    if config.encryption == JackEncryptionConfig::Optional && !addr.ip().is_loopback() {
        return Err(refused("encryption=optional requires a loopback addr"));
    }
    // What the transport itself refuses, before the server starts.
    config.transport(0).map(drop)
}
