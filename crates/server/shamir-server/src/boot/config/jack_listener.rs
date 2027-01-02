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
    /// Encrypted sessions one user may have; one more ends the oldest, so give
    /// each process of a user its own. Strictly below the listener-wide total
    /// of 4096. Default 8.
    #[serde(default = "default_max_sessions_per_user")]
    pub max_sessions_per_user: usize,
    /// Requests of one key that may run at once; one more is refused before it
    /// runs. At most 64. Default 16. Above 16, one address may have as many
    /// connections.
    #[serde(default = "default_max_requests_per_key")]
    pub max_requests_per_key: usize,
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
            max_sessions_per_user: default_max_sessions_per_user(),
            max_requests_per_key: default_max_requests_per_key(),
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

/// That of the transport.
fn default_max_sessions_per_user() -> usize {
    JackLimits::default().max_sessions_per_user
}

/// That of the transport.
fn default_max_requests_per_key() -> usize {
    JackLimits::default().requests_per_key()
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
            max_sessions_per_user: self.max_sessions_per_user,
            max_requests_per_key: Some(self.max_requests_per_key),
            // Each request is a connection: a lower limit would refuse, without an
            // answer, what the key may do.
            max_per_address: defaults.max_per_address.max(self.max_requests_per_key),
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

/// Validate the settings. Those of a disabled listener are checked for what is
/// wrong in any case, so that a file from before the listener still starts.
pub(super) fn validate(config: &JackListenerConfig) -> Result<(), ConfigError> {
    let at_least_one = [
        ("max_request_bytes", config.max_request_bytes == 0),
        ("max_reply_bytes", config.max_reply_bytes == 0),
        ("idle_timeout_secs", config.idle_timeout_secs == 0),
        ("max_sessions_per_user", config.max_sessions_per_user == 0),
        ("max_requests_per_key", config.max_requests_per_key == 0),
    ];
    for (name, is_zero) in at_least_one {
        if is_zero {
            return Err(refused(format_args!("{name} must be greater than 0")));
        }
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
    if !config.enabled {
        return Ok(());
    }
    validate_bounds(config)?;
    // What the transport itself refuses, before the server starts.
    config.transport(0).map(drop)
}

/// The bounds a running listener needs.
fn validate_bounds(config: &JackListenerConfig) -> Result<(), ConfigError> {
    let transport = JackLimits::default();
    let limits = [
        (
            "max_request_bytes",
            config.max_request_bytes,
            1..=MAX_REQUEST_BYTES,
        ),
        ("max_reply_bytes", config.max_reply_bytes, REPLY_BYTES),
        (
            "max_sessions_per_user",
            config.max_sessions_per_user,
            1..=transport.max_sessions_total - 1,
        ),
        (
            "max_requests_per_key",
            config.max_requests_per_key,
            1..=transport.max_requests,
        ),
    ];
    for (name, value, allowed) in limits {
        if !allowed.contains(&value) {
            let (least, most) = (allowed.start(), allowed.end());
            if name == "max_sessions_per_user" {
                return Err(refused(format_args!(
                    "{name} must be in {least}..={most} (strictly below the JACK total session limit)"
                )));
            }
            return Err(refused(format_args!("{name} must be in {least}..={most}")));
        }
    }
    if config.idle_timeout_secs > MAX_IDLE_SECS {
        return Err(refused(format_args!(
            "idle_timeout_secs must be in 1..={MAX_IDLE_SECS}"
        )));
    }
    Ok(())
}
