//! Listener limits and encryption policy.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

/// Required or optional mcp-jack request encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JackEncryption {
    /// Reject plaintext requests in the Jack layer.
    Required,
    /// Permit plaintext only when the listener binds a loopback address.
    Optional,
}

/// Limits and independent deadlines for an accepted HTTP request.
#[derive(Debug, Clone, Copy)]
pub struct JackLimits {
    /// Maximum bytes in one HTTP request head.
    pub max_head_bytes: usize,
    /// Maximum parsed HTTP header fields.
    pub max_headers: usize,
    /// Maximum request body bytes.
    pub max_body_bytes: usize,
    /// Maximum request body bytes retained across all in-flight connections (default 64 MiB); >= `max_body_bytes`.
    pub max_buffered_bytes: usize,
    /// Maximum signed response body bytes.
    pub max_response_bytes: usize,
    /// Maximum wall time to receive request head.
    pub head_timeout: Duration,
    /// Maximum wall time to receive request body.
    pub body_timeout: Duration,
    /// Maximum wall time for authentication and dispatch.
    pub dispatch_timeout: Duration,
    /// Maximum wall time to write the response.
    pub write_timeout: Duration,
    /// Maximum time to drain active connections after shutdown.
    pub connection_drain_timeout: Duration,
    /// Maximum concurrently accepted connections.
    pub max_connections: usize,
    /// Maximum concurrent signature-verification/dispatch requests.
    pub max_requests: usize,
    /// Maximum active request admission tokens per source address.
    pub max_per_address: usize,
    /// Maximum requests accepted per source address in the rate window.
    pub max_requests_per_address: usize,
    /// Fixed window for the per-address request rate limit.
    pub per_address_window: Duration,
    /// Retention bound for nonces belonging to one key.
    pub max_nonces_per_key: usize,
    /// Total retained nonce bound.
    pub max_nonces_total: usize,
}

impl Default for JackLimits {
    fn default() -> Self {
        Self {
            max_head_bytes: 8 * 1024,
            max_headers: 64,
            max_body_bytes: 16 * 1024 * 1024,
            max_buffered_bytes: 64 * 1024 * 1024,
            max_response_bytes: 1 << 20,
            head_timeout: Duration::from_secs(5),
            body_timeout: Duration::from_secs(30),
            dispatch_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(30),
            connection_drain_timeout: Duration::from_secs(5),
            max_connections: 128,
            max_requests: 64,
            max_per_address: 16,
            max_requests_per_address: 60,
            per_address_window: Duration::from_secs(60),
            max_nonces_per_key: 4096,
            max_nonces_total: 65536,
        }
    }
}

/// Per-connection outcome reported by the optional transport observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JackServerEvent {
    /// The injected connection gate refused the peer.
    GateRefused,
    /// The per-address concurrent connection quota was reached.
    AddressActiveLimit,
    /// The per-address request-rate quota was reached.
    AddressRateLimit,
    /// The global connection quota was reached.
    ConnectionLimit,
    /// The global request-verification quota was reached.
    RequestLimit,
    /// Authentication was refused by mcp-jack.
    AuthenticationRefused(JackAuthenticationRefusal),
    /// A request or connection deadline expired.
    Timeout(JackTimeoutPhase),
    /// A connection completed without another reported refusal.
    Served,
    /// The peer or listener was cancelled during a connection.
    Cancellation,
    /// An I/O operation failed.
    IoError,
    /// The HTTP request head exceeded the configured byte cap.
    HeadLimit,
    /// The request body exceeded the configured byte cap.
    BodyLimit,
    /// The wrapped application reply exceeded the configured byte cap.
    ReplyLimit,
    /// The global request-body buffer budget was reached.
    BufferLimit,
    /// A dispatcher returned bytes that are not a valid structured JSON reply.
    InvalidDispatcherReply,
    /// Dispatch failed and the execution outcome may be unknown.
    DispatchFailed,
    /// Another malformed, incomplete, or unsupported request was refused.
    RequestRefused,
}

/// Why mcp-jack refused authentication, without exposing a key id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JackAuthenticationRefusal {
    /// Missing authentication material.
    Missing,
    /// Malformed authentication material.
    Malformed,
    /// Unsupported authentication version.
    UnsupportedVersion,
    /// Unknown key identifier (the identifier itself is not exposed).
    UnknownKey,
    /// Inactive key.
    InactiveKey,
    /// Timestamp outside the accepted window.
    Timestamp,
    /// Invalid signature.
    Signature,
    /// A nonce was already used.
    Replay,
    /// Nonce admission was unavailable or its result was unknown.
    Unavailable,
    /// Server refused a plaintext request when encryption was required.
    EncryptionRequired,
    /// Encryption session was unknown or unusable.
    EncryptionSession,
    /// Encrypted request could not be decrypted.
    Decryption,
    /// Encryption session admission reached its cap.
    SessionLimit,
    /// Another SDK authentication refusal.
    Other,
}

/// Phase whose deadline expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JackTimeoutPhase {
    /// HTTP request head was not received in time.
    Head,
    /// HTTP request body was not received in time.
    Body,
    /// Authentication or application dispatch exceeded its deadline.
    Dispatch,
    /// Response writing exceeded its deadline.
    Write,
    /// The connection exceeded its aggregate lifetime.
    Connection,
}

/// Optional observer for refused and completed Jack connections.
pub trait JackServerObserver: Send + Sync {
    /// Receives one privacy-preserving outcome for a refused or finished connection.
    fn on_event(&self, event: JackServerEvent);
}

struct NoopObserver;
impl JackServerObserver for NoopObserver {
    fn on_event(&self, _event: JackServerEvent) {}
}

/// Immutable listener identity, encryption mode and request limits.
#[derive(Clone)]
pub struct JackServerConfig {
    addr: SocketAddr,
    audience: String,
    encryption: JackEncryption,
    limits: JackLimits,
    observer: Arc<dyn JackServerObserver>,
}

impl fmt::Debug for JackServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JackServerConfig")
            .field("addr", &self.addr)
            .field("audience", &self.audience)
            .field("encryption", &self.encryption)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// Every fixed reply and every error fits into this many bytes.
const MIN_RESPONSE_BYTES: usize = 1024;

impl JackServerConfig {
    /// Constructs a listener config. Optional encryption on a public address is refused.
    pub fn new(
        addr: SocketAddr,
        audience: impl Into<String>,
        encryption: JackEncryption,
    ) -> Result<Self, JackConfigError> {
        let audience = audience.into();
        if audience.is_empty() || audience.chars().any(char::is_control) {
            return Err(JackConfigError::InvalidAudience);
        }
        if encryption == JackEncryption::Optional && !addr.ip().is_loopback() {
            return Err(JackConfigError::OptionalEncryptionRequiresLoopback);
        }
        Ok(Self {
            addr,
            audience,
            encryption,
            limits: JackLimits::default(),
            observer: Arc::new(NoopObserver),
        })
    }

    /// Overrides listener limits; all admission bounds must be nonzero.
    pub fn with_limits(mut self, limits: JackLimits) -> Result<Self, JackConfigError> {
        if limits.max_head_bytes < 8 * 1024 {
            return Err(JackConfigError::HeadTooSmall);
        }
        if limits.max_response_bytes < MIN_RESPONSE_BYTES {
            return Err(JackConfigError::ReplyTooSmall);
        }
        if limits.max_body_bytes == 0 || limits.max_buffered_bytes == 0 {
            return Err(JackConfigError::ZeroLimit);
        }
        if limits.max_buffered_bytes < limits.max_body_bytes {
            return Err(JackConfigError::BufferTooSmall);
        }
        if limits.max_body_bytes > u32::MAX as usize
            || limits.max_buffered_bytes > u32::MAX as usize
        {
            return Err(JackConfigError::ByteLimitTooLarge);
        }
        let semaphore_limit = tokio::sync::Semaphore::MAX_PERMITS as usize;
        if limits.max_buffered_bytes > semaphore_limit
            || limits.max_headers > semaphore_limit
            || limits.max_connections > semaphore_limit
            || limits.max_requests > semaphore_limit
            || limits.max_per_address > semaphore_limit
            || limits.max_requests_per_address > semaphore_limit
            || limits.max_nonces_per_key > semaphore_limit
            || limits.max_nonces_total > semaphore_limit
        {
            return Err(JackConfigError::CountLimitTooLarge);
        }
        if limits.head_timeout.is_zero()
            || limits.body_timeout.is_zero()
            || limits.dispatch_timeout.is_zero()
            || limits.write_timeout.is_zero()
            || limits.connection_drain_timeout.is_zero()
            || limits.per_address_window.is_zero()
        {
            return Err(JackConfigError::ZeroTimeout);
        }
        let max_duration = Duration::from_secs(24 * 60 * 60);
        if limits.head_timeout > max_duration
            || limits.body_timeout > max_duration
            || limits.dispatch_timeout > max_duration
            || limits.write_timeout > max_duration
            || limits.connection_drain_timeout > max_duration
            || limits.per_address_window > max_duration
        {
            return Err(JackConfigError::DurationTooLong);
        }
        if limits.max_headers == 0
            || limits.max_body_bytes == 0
            || limits.max_connections == 0
            || limits.max_requests == 0
            || limits.max_per_address == 0
            || limits.max_requests_per_address == 0
            || limits.max_nonces_per_key == 0
            || limits.max_nonces_total == 0
        {
            return Err(JackConfigError::ZeroLimit);
        }
        self.limits = limits;
        Ok(self)
    }

    /// Installs a shared observer without changing the injected server dependencies.
    pub fn with_observer(mut self, observer: Arc<dyn JackServerObserver>) -> Self {
        self.observer = observer;
        self
    }

    /// Address the listener binds.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    /// Audience verified by mcp-jack, never derived from Host.
    pub fn audience(&self) -> &str {
        &self.audience
    }
    /// Encryption mode passed to mcp-jack.
    pub fn encryption(&self) -> JackEncryption {
        self.encryption
    }
    /// Configured transport bounds.
    pub fn limits(&self) -> &JackLimits {
        &self.limits
    }
    /// Configured observer for connection outcomes.
    pub(crate) fn observer(&self) -> &Arc<dyn JackServerObserver> {
        &self.observer
    }
    /// Whether optional mode is safe for the configured listener.
    pub fn is_loopback(&self) -> bool {
        self.addr.ip().is_loopback()
    }
    /// Whether the address is an IP loopback (public helper for diagnostics).
    pub fn is_loopback_ip(ip: IpAddr) -> bool {
        ip.is_loopback()
    }
}

/// Invalid listener construction parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JackConfigError {
    /// Audience was empty or contained a control character.
    #[error("mcp-jack audience must be nonempty and contain no control characters")]
    InvalidAudience,
    /// Optional encryption was requested on a non-loopback address.
    #[error("optional mcp-jack encryption requires a loopback listener")]
    OptionalEncryptionRequiresLoopback,
    /// The HTTP parser requires a request-head limit of at least 8192 bytes.
    #[error("mcp-jack max_head_bytes must be at least 8192")]
    HeadTooSmall,
    /// Fixed replies and errors must fit the response limit.
    #[error("mcp-jack max_response_bytes must be at least 1024")]
    ReplyTooSmall,
    /// Request body budget is smaller than the largest permitted body.
    #[error("mcp-jack max_buffered_bytes must be at least max_body_bytes")]
    BufferTooSmall,
    /// A body or aggregate buffer byte cap cannot be represented by the permit API.
    #[error("mcp-jack body byte limits must not exceed u32::MAX")]
    ByteLimitTooLarge,
    /// A resource count exceeds Tokio's maximum semaphore permit count.
    #[error("mcp-jack resource counts must not exceed Semaphore::MAX_PERMITS")]
    CountLimitTooLarge,
    /// A timeout or rate window was set to zero.
    #[error("mcp-jack timeouts and rate windows must be nonzero")]
    ZeroTimeout,
    /// A timeout or rate window exceeds one day.
    #[error("mcp-jack durations must not exceed one day")]
    DurationTooLong,
    /// A resource bound was set to zero.
    #[error("mcp-jack resource limits must be nonzero")]
    ZeroLimit,
}
