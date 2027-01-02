//! Listener limits and encryption policy.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use mcp_jack::client::transport::MAX_BODY_BYTES;
use mcp_jack::encryption::SessionLimits;
use tokio::sync::Semaphore;

/// Required or optional mcp-jack request encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JackEncryption {
    /// Reject plaintext requests in the Jack layer.
    Required,
    /// Permit plaintext only when the listener binds a loopback address. For the first 30
    /// seconds after a start such a listener refuses every request (see the crate documentation).
    Optional,
}

/// Limits and independent deadlines for an accepted HTTP request.
#[derive(Debug, Clone, Copy)]
pub struct JackLimits {
    /// Maximum bytes in one HTTP request head.
    pub max_head_bytes: usize,
    /// Maximum parsed HTTP header fields.
    pub max_headers: usize,
    /// Maximum request body bytes. **Raise it with care: a signed body can take about 90 times
    /// its size in memory**, so 1 MiB can take 90 MiB. The SDK parses the whole body into a tree,
    /// in which every 8 bytes of `{"a":0},` become a map node of over 600 bytes. The tree lives
    /// for one parse, so at most one per runtime worker exists at a time. Apart from it a body
    /// takes about 8 times its size in copies while it is checked and 3 times during dispatch.
    pub max_body_bytes: usize,
    /// Request body bytes that all connections together may hold, at least `max_body_bytes`.
    /// Bytes are charged as they arrive, once each, and until the reply is built. The body of a
    /// request that is refused anyway reserves its room before it arrives. For the memory that
    /// they take see `max_body_bytes`.
    pub max_buffered_bytes: usize,
    /// Share of one host in `max_buffered_bytes`, at least `max_body_bytes`. `None` is a quarter
    /// of `max_buffered_bytes`, but never less than one full body.
    pub max_buffered_bytes_per_address: Option<usize>,
    /// Maximum signed response body bytes, at most the 1 MiB that the SDK client accepts.
    pub max_response_bytes: usize,
    /// Maximum wall time to receive request head, and the longest pause within a body.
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
    /// Maximum requests of one verified key in dispatch. `None` is a quarter of `max_requests`,
    /// but never less than one.
    pub max_requests_per_key: Option<usize>,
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
    /// Encrypted sessions per user name. One more session ends the oldest one of that user, whose
    /// client then opens another, so more client processes than sessions disturb each other.
    pub max_sessions_per_user: usize,
    /// Encrypted sessions in total; further ones are refused.
    pub max_sessions_total: usize,
}

impl JackLimits {
    /// The share of one host in the body budget that is in force.
    pub fn buffered_bytes_per_address(&self) -> usize {
        self.max_buffered_bytes_per_address
            .unwrap_or_else(|| (self.max_buffered_bytes / 4).max(self.max_body_bytes))
    }

    /// The limit of requests in dispatch per key that is in force.
    pub fn requests_per_key(&self) -> usize {
        self.max_requests_per_key
            .unwrap_or_else(|| (self.max_requests / 4).max(1))
    }
}

impl Default for JackLimits {
    fn default() -> Self {
        let sessions = SessionLimits::default();
        Self {
            max_head_bytes: 8 * 1024,
            max_headers: 64,
            max_body_bytes: 1024 * 1024,
            max_buffered_bytes: 64 * 1024 * 1024,
            max_buffered_bytes_per_address: None,
            max_response_bytes: MAX_BODY_BYTES,
            head_timeout: Duration::from_secs(5),
            body_timeout: Duration::from_secs(30),
            dispatch_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(30),
            connection_drain_timeout: Duration::from_secs(5),
            max_connections: 128,
            max_requests: 64,
            max_requests_per_key: None,
            max_per_address: 16,
            max_requests_per_address: 60,
            per_address_window: Duration::from_secs(60),
            max_nonces_per_key: 4096,
            max_nonces_total: 65536,
            max_sessions_per_user: sessions.per_key(),
            max_sessions_total: sessions.total(),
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
    /// The verified key already had its maximum number of requests in dispatch.
    KeyRequestLimit,
    /// Authentication was refused by mcp-jack.
    AuthenticationRefused(JackAuthenticationRefusal),
    /// A request or connection deadline expired.
    Timeout(JackTimeoutPhase),
    /// A connection completed without another reported refusal. The reply was handed to the
    /// operating system; whether the peer read it is not known.
    Served,
    /// The listener ended a connection whose request had not been dispatched.
    Cancellation,
    /// An I/O operation failed, on a connection whose request had not been dispatched.
    IoError,
    /// A dispatched request ended without a delivered reply: the connection broke, the shutdown
    /// did not wait longer, or the dispatcher panicked. The caller does not know the outcome,
    /// and the request may have been executed.
    DispatchCut,
    /// The HTTP request head exceeded the configured byte cap.
    HeadLimit,
    /// The request body exceeded the configured byte cap.
    BodyLimit,
    /// The wrapped application reply exceeded the configured byte cap.
    ReplyLimit,
    /// The shared budget for request bodies (`max_buffered_bytes`) had no room.
    BufferLimit,
    /// The host used its share of the budget for request bodies.
    AddressBufferLimit,
    /// The dispatcher executed the request but its reply was no JSON object.
    InvalidDispatcherReply,
    /// The dispatcher failed; whether the request was executed is unknown.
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

/// Most header fields of a request; the parser allocates room for all of them.
const MAX_HEADERS: usize = 1024;

/// Longest accepted deadline or rate window.
const MAX_DURATION: Duration = Duration::from_secs(24 * 60 * 60);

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

    /// Overrides listener limits, or names the first rule they break.
    pub fn with_limits(mut self, limits: JackLimits) -> Result<Self, JackConfigError> {
        if limits.max_head_bytes < 8 * 1024 {
            return Err(JackConfigError::HeadTooSmall);
        }
        if limits.max_response_bytes < MIN_RESPONSE_BYTES {
            return Err(JackConfigError::ReplyTooSmall);
        }
        if limits.max_response_bytes > MAX_BODY_BYTES {
            return Err(JackConfigError::ReplyTooLarge);
        }
        let counts = [
            limits.max_headers,
            limits.max_body_bytes,
            limits.max_buffered_bytes,
            limits.buffered_bytes_per_address(),
            limits.max_connections,
            limits.max_requests,
            limits.requests_per_key(),
            limits.max_per_address,
            limits.max_requests_per_address,
            limits.max_nonces_per_key,
            limits.max_nonces_total,
            limits.max_sessions_per_user,
            limits.max_sessions_total,
        ];
        if counts.contains(&0) {
            return Err(JackConfigError::ZeroLimit);
        }
        if counts.iter().any(|count| *count > Semaphore::MAX_PERMITS) {
            return Err(JackConfigError::CountLimitTooLarge);
        }
        if limits.max_headers > MAX_HEADERS {
            return Err(JackConfigError::TooManyHeaders);
        }
        if limits.max_buffered_bytes < limits.max_body_bytes {
            return Err(JackConfigError::BufferTooSmall);
        }
        if limits.buffered_bytes_per_address() < limits.max_body_bytes {
            return Err(JackConfigError::AddressShareTooSmall);
        }
        let durations = [
            limits.head_timeout,
            limits.body_timeout,
            limits.dispatch_timeout,
            limits.write_timeout,
            limits.connection_drain_timeout,
            limits.per_address_window,
        ];
        if durations.iter().any(Duration::is_zero) {
            return Err(JackConfigError::ZeroTimeout);
        }
        if durations.iter().any(|duration| *duration > MAX_DURATION) {
            return Err(JackConfigError::DurationTooLong);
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
    /// The shared body budget is smaller than the largest permitted body.
    #[error("mcp-jack max_buffered_bytes must be at least max_body_bytes")]
    BufferTooSmall,
    /// The share of a host in the body budget is smaller than the largest permitted body.
    #[error("mcp-jack max_buffered_bytes_per_address must be at least max_body_bytes")]
    AddressShareTooSmall,
    /// The SDK client refuses longer replies, although the request was executed.
    #[error("mcp-jack max_response_bytes must be at most 1048576")]
    ReplyTooLarge,
    /// The parser allocates room for every permitted header field.
    #[error("mcp-jack max_headers must be at most 1024")]
    TooManyHeaders,
    /// A count or the shared body budget is over what a Tokio semaphore takes.
    #[error("mcp-jack counts and max_buffered_bytes must be at most Semaphore::MAX_PERMITS")]
    CountLimitTooLarge,
    /// A timeout or the rate window was set to zero.
    #[error("mcp-jack timeouts and the rate window must be nonzero")]
    ZeroTimeout,
    /// A timeout or the rate window exceeds one day.
    #[error("mcp-jack timeouts and the rate window must be at most one day")]
    DurationTooLong,
    /// A resource bound was set to zero.
    #[error("mcp-jack resource limits must be nonzero")]
    ZeroLimit,
}
