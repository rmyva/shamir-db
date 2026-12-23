//! REST server configuration and per-connection limits.

use std::time::Duration;

use shamir_connect::server::rest_nonce::audience::rest_audience_for_authority;

/// Default maximum request head size in bytes.
pub const DEFAULT_MAX_HEAD_BYTES: usize = 8 * 1024;

/// Default maximum number of request headers.
pub const DEFAULT_MAX_HEADERS: usize = 64;

/// Default maximum request body size in bytes.
pub const DEFAULT_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Default TLS handshake timeout.
pub const DEFAULT_TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default request head read timeout.
pub const DEFAULT_HEAD_TIMEOUT: Duration = Duration::from_secs(5);

/// Default request body read timeout.
pub const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// Default response write timeout.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Default timeout for draining in-flight connections after shutdown.
pub const DEFAULT_CONNECTION_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Per-connection resource limits and timeouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestLimits {
    /// Maximum request head size in bytes; larger heads fail with `431`.
    pub max_head_bytes: usize,
    /// Maximum number of request headers; more headers fail with `431`.
    pub max_headers: usize,
    /// Maximum request body size in bytes; larger bodies fail with `413`.
    pub max_body_bytes: usize,
    /// Timeout for completing the TLS handshake.
    pub tls_handshake_timeout: Duration,
    /// Timeout for reading the complete request head.
    pub head_timeout: Duration,
    /// Timeout for reading the request body.
    pub body_timeout: Duration,
    /// Timeout for writing the response.
    pub write_timeout: Duration,
    /// Timeout for draining in-flight connections after shutdown.
    pub connection_drain_timeout: Duration,
}

impl Default for RestLimits {
    fn default() -> Self {
        Self {
            max_head_bytes: DEFAULT_MAX_HEAD_BYTES,
            max_headers: DEFAULT_MAX_HEADERS,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            tls_handshake_timeout: DEFAULT_TLS_HANDSHAKE_TIMEOUT,
            head_timeout: DEFAULT_HEAD_TIMEOUT,
            body_timeout: DEFAULT_BODY_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            connection_drain_timeout: DEFAULT_CONNECTION_DRAIN_TIMEOUT,
        }
    }
}

/// REST server configuration.
///
/// The canonical lowercase `authority` is required to derive the REST
/// session audience; construction fails for non-canonical authorities.
#[derive(Debug, Clone)]
pub struct RestServerConfig {
    authority: String,
    audience: String,
    limits: RestLimits,
}

impl RestServerConfig {
    /// Build a configuration for a canonical lowercase `authority`.
    ///
    /// Returns [`RestConfigError::InvalidAuthority`] when the authority is
    /// not canonical.
    pub fn new(authority: impl Into<String>) -> Result<Self, RestConfigError> {
        let authority = authority.into();
        let audience =
            rest_audience_for_authority(&authority).ok_or(RestConfigError::InvalidAuthority)?;
        Ok(Self {
            authority,
            audience,
            limits: RestLimits::default(),
        })
    }

    /// Override the per-connection limits.
    pub fn with_limits(mut self, limits: RestLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Canonical lowercase authority this server answers for.
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// REST session audience derived from the authority.
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// Per-connection limits and timeouts.
    pub fn limits(&self) -> &RestLimits {
        &self.limits
    }
}

/// Configuration rejection reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestConfigError {
    /// The authority was not canonical lowercase.
    #[error("REST authority is not canonical lowercase")]
    InvalidAuthority,
}
