//! Connection option structs for the ShamirDB client.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use shamir_connect::common::key_login::canonical_authority;
use shamir_query_types::admin::schema_migration::SchemaMigrationAdminOp;
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::wire::DbRequest;
use zeroize::Zeroizing;

use crate::client::handshake::CredentialKey;
use crate::client::transport::WssTrust;
use crate::error::ClientError;

/// Deadline of the TCP or IPC dial when `connect_timeout` is `None`.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Deadline of the whole login or reconnect when `handshake_timeout` is `None`.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Deadline of one request when `request_timeout` is `None`: above the server's
/// default execution limit of 30 s, so a slow batch is bounded by the server.
/// A long operation ([`is_long_operation`]) has no default.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(35);

/// The deadline a timeout option stands for, the same rule in every SDK:
/// `None` takes `default`, zero is no deadline.
pub fn effective_timeout(option: Option<Duration>, default: Option<Duration>) -> Option<Duration> {
    match option {
        None => default,
        Some(limit) => Some(limit).filter(|d| !d.is_zero()),
    }
}

/// Absolute deadline for a timeout limit, measured from now; `None` is no
/// deadline. A limit beyond the monotonic clock's range (e.g.
/// `Duration::MAX` as a "very long" budget) is REFUSED with an error instead
/// of panicking on the unrepresentable `Instant + Duration` — it is never
/// silently turned into an unlimited wait.
pub(crate) fn deadline_from_now(
    limit: Option<Duration>,
) -> Result<Option<tokio::time::Instant>, ClientError> {
    match limit {
        None => Ok(None),
        Some(d) => tokio::time::Instant::now()
            .checked_add(d)
            .map(Some)
            .ok_or_else(|| ClientError::handshake("timeout is beyond the monotonic clock range")),
    }
}

/// Whether the server's work for `op` grows with the stored data or compiles
/// code. It replies only when done, so a request that carries it has no default
/// deadline, in every SDK.
pub fn is_long_operation(op: &BatchOp) -> bool {
    match op {
        BatchOp::CreateIndex(_)
        | BatchOp::RenameIndex(_)
        | BatchOp::RenameTable(_)
        | BatchOp::SetTableSchema(_)
        | BatchOp::AddSchemaRule(_)
        | BatchOp::RemoveSchemaRule(_)
        | BatchOp::PurgeHistory(_)
        | BatchOp::CreateFunction(_)
        | BatchOp::AlterFunction(_)
        | BatchOp::CheckFunction(_)
        | BatchOp::CreateValidator(_) => true,
        BatchOp::ApplicationSchema(admin) => matches!(
            admin,
            SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(_)
        ),
        BatchOp::Batch(sub) => long_batch(&sub.batch),
        BatchOp::ForEach(for_each) => long_batch(&for_each.batch),
        _ => false,
    }
}

fn long_batch(batch: &BatchRequest) -> bool {
    #[cfg(test)]
    LONG_BATCH_WALKS.with(|walks| walks.set(walks.get() + 1));
    batch
        .queries
        .values()
        .any(|entry| is_long_operation(&entry.op))
}

/// Test seam: how many times `long_batch` walked a batch. An explicit
/// request timeout must keep this at zero.
#[cfg(test)]
pub(crate) fn long_batch_walks() -> u32 {
    LONG_BATCH_WALKS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_long_batch_walks() {
    LONG_BATCH_WALKS.with(|walks| walks.set(0));
}

#[cfg(test)]
thread_local! {
    static LONG_BATCH_WALKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The deadline of one request under a `request_timeout` option: a given value
/// always applies (zero is none); unset is [`DEFAULT_REQUEST_TIMEOUT`], or none
/// for a long operation.
pub fn request_deadline(option: Option<Duration>, request: &DbRequest) -> Option<Duration> {
    match request {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
            batch_deadline(option, batch)
        }
        _ => effective_timeout(option, Some(DEFAULT_REQUEST_TIMEOUT)),
    }
}

/// [`request_deadline`] of a request that carries `batch`.
pub fn batch_deadline(option: Option<Duration>, batch: &BatchRequest) -> Option<Duration> {
    match option {
        // An explicit limit applies as given (zero is none): no need to walk
        // the batch to choose a default.
        Some(limit) => effective_timeout(Some(limit), None),
        // Unset: only then is the batch classified.
        None => (!long_batch(batch)).then_some(DEFAULT_REQUEST_TIMEOUT),
    }
}

/// Connection parameters.
#[derive(Clone)]
#[non_exhaustive]
pub struct ConnectOptions {
    /// Server address (host:port).
    pub addr: SocketAddr,
    /// SNI hostname for TLS — usually the same hostname the server
    /// generated its self-signed certificate for (`localhost` in tests).
    pub server_name: String,
    /// Username (raw — will be NFC + UsernameCaseMapped normalised).
    pub username: String,
    /// Plaintext password. Zeroized after handshake completes.
    pub password: Zeroizing<Vec<u8>>,
    /// Trust-on-first-use: if `trusted_pin` is `None`, accept whatever
    /// Ed25519 public key the server presents on this first connection.
    /// Set to `false` once the pin is known and persisted.
    pub accept_new_host: bool,
    /// Pre-pinned `SHA256(server_ed25519_pub_key)`. When `Some`, the
    /// SDK validates against this hash and refuses on mismatch (spec
    /// `ServerIdentityChanged`). When `None`, requires
    /// `accept_new_host = true` and captures the pin during handshake;
    /// retrieve it via [`Client::server_pub_key_pin`] for persistence.
    /// Without either, the login fails with [`ClientError::UnknownServer`],
    /// which carries the presented pin.
    pub trusted_pin: Option<[u8; 32]>,
    /// Deadline for establishing the underlying TCP connection
    /// ([`TcpStream::connect`]). `None` is [`DEFAULT_CONNECT_TIMEOUT`], zero
    /// is no deadline (the OS TCP stack is the only bound), otherwise the
    /// attempt fails with [`ClientError::ConnectTimeout`] after that long.
    /// Mirrors the TS SDK's `connectTimeoutMs`.
    pub connect_timeout: Option<std::time::Duration>,
    /// Deadline for the WHOLE TCP→TLS→SCRAM handshake ([`Client::connect`]).
    /// `Some(d)` bounds the TLS handshake and the SCRAM frame awaits
    /// (RV-CLIENT-NODE-1CFB3796); elapsing returns
    /// [`ClientError::HandshakeTimeout`]. `None` is
    /// [`DEFAULT_HANDSHAKE_TIMEOUT`], zero is no deadline.
    pub handshake_timeout: Option<std::time::Duration>,
    /// Deadline for a single request/response round-trip in
    /// [`Client::execute`]/[`Client::ping`]/etc.; no reply in time is
    /// [`ClientError::RequestTimeout`], and a sent write then has an unknown
    /// outcome. `None` is [`DEFAULT_REQUEST_TIMEOUT`], except that a long
    /// operation ([`is_long_operation`]) then has no deadline; zero is no
    /// deadline at all; a given value applies to every request. Mirrors the TS
    /// SDK's `requestTimeoutMs`.
    pub request_timeout: Option<std::time::Duration>,
}

impl ConnectOptions {
    /// The required parameters; every other one starts unset.
    pub fn new(
        addr: SocketAddr,
        server_name: String,
        username: String,
        password: Zeroizing<Vec<u8>>,
    ) -> Self {
        Self {
            addr,
            server_name,
            username,
            password,
            accept_new_host: false,
            trusted_pin: None,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        }
    }
}

/// Race `fut` against an ABSOLUTE deadline (RV-CLIENT-NODE-1CFB3796 request
/// deadlines): `None` runs `fut` unbounded; `Some(dl)` returns `Ok(None)`
/// when the deadline elapses first — the CALLER maps that to its own typed
/// timeout error. `Ok(Some(v))` is `fut`'s value; errors from `fut` pass
/// through unchanged. Deterministic under `tokio::time::pause()`.
pub async fn bound_until<T, F>(
    deadline: Option<tokio::time::Instant>,
    fut: F,
) -> Result<Option<T>, ClientError>
where
    // NOTE: `T` is the future's WHOLE output — callers pass futures with
    // `Output = Result<V, ClientError>`, so the success arm carries the
    // inner `Result` and the caller destructures `Ok(Some(Ok(v)))` /
    // `Ok(Some(Err(e)))` (errors pass through inside `Some`, unchanged).
    F: std::future::Future<Output = T>,
{
    match deadline {
        None => Ok(Some(fut.await)),
        Some(dl) => Ok(tokio::time::timeout_at(dl, fut).await.ok()),
    }
}

/// Resolve a `host:port` pair into a [`SocketAddr`] for
/// [`ConnectOptions::addr`] (RV-CLIENT-NODE-8FB7D9BF): IP literals (IPv4,
/// bare or bracketed IPv6) are used as-is; any other hostname is resolved
/// through the system resolver and the first address is returned.
pub async fn resolve_host(host: &str, port: u16) -> Result<SocketAddr, ClientError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let candidate = format!("{host}:{port}");
    let mut addrs = tokio::net::lookup_host(&candidate).await?;
    addrs.next().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("host resolved to no addresses: {candidate}"),
        )
        .into()
    })
}

/// Connection parameters for [`Client::connect_local`] — local IPC
/// transport (Unix domain socket / Windows Named Pipe), spec
/// TRANSPORT_UNIX.md. No TLS, no `server_name`/CA — the OS-level access
/// boundary (file permissions / DACL, enforced by `shamir-transport-ipc`
/// on the SERVER side) replaces transport encryption; the Ed25519 identity
/// TOFU-pin dance still applies exactly as it does for [`ConnectOptions`],
/// since that is layered on SCRAM, not on TLS.
#[non_exhaustive]
pub struct ConnectLocalOptions {
    /// Raw platform endpoint: an absolute Unix socket path or a `\\.\pipe\name` Windows pipe. Validity is platform-specific; no logical-name resolution or prefixing occurs.
    pub addr: String,
    /// Username (raw — will be NFC + UsernameCaseMapped normalised).
    pub username: String,
    /// Plaintext password. Zeroized after handshake completes.
    pub password: Zeroizing<Vec<u8>>,
    /// Trust-on-first-use — see [`ConnectOptions::accept_new_host`].
    pub accept_new_host: bool,
    /// Pre-pinned `SHA256(server_ed25519_pub_key)` — see
    /// [`ConnectOptions::trusted_pin`].
    pub trusted_pin: Option<[u8; 32]>,
    /// Deadline for establishing the underlying IPC connection — see
    /// [`ConnectOptions::connect_timeout`].
    pub connect_timeout: Option<std::time::Duration>,
    /// Deadline for the WHOLE handshake — see
    /// [`ConnectOptions::handshake_timeout`].
    pub handshake_timeout: Option<std::time::Duration>,
    /// Deadline for a single request/response round-trip — see
    /// [`ConnectOptions::request_timeout`].
    pub request_timeout: Option<std::time::Duration>,
}

impl ConnectLocalOptions {
    /// The required parameters; every other one starts unset.
    pub fn new(addr: String, username: String, password: Zeroizing<Vec<u8>>) -> Self {
        Self {
            addr,
            username,
            password,
            accept_new_host: false,
            trusted_pin: None,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        }
    }
}

/// Options for
/// [`Client::connect_ws_browser`](crate::Client::connect_ws_browser)
/// — a SCRAM session over the browser-profile WebSocket listener (`kind: ws`,
/// `profile: tls_no_export`, path `/shamir/v1/browser`, binding mode 0x02,
/// `Origin` required). Built for TLS-terminating proxies that break the TLS
/// exporter: the TLS server is authenticated by the ordinary certificate
/// check against `trust` (WebPKI roots by default, caller-supplied anchors
/// when given); the Ed25519 identity TOFU-pin handling of [`ConnectOptions`]
/// is unchanged and still applies on top.
#[non_exhaustive]
pub struct BrowserWsOptions {
    /// Session options (address, credentials, pins, timeouts). `server_name`
    /// is the TLS SNI / hostname the certificate is checked against.
    pub inner: ConnectOptions,
    /// `Origin` header value sent on the WebSocket upgrade. The listener
    /// rejects the upgrade without an allowed `Origin`; an empty string means
    /// the header is omitted entirely (and is refused by the listener).
    pub origin: String,
    /// Which certificate authorities the TLS connection trusts.
    pub trust: WssTrust,
}

impl BrowserWsOptions {
    pub fn new(inner: ConnectOptions, origin: impl Into<String>, trust: WssTrust) -> Self {
        Self {
            inner,
            origin: origin.into(),
            trust,
        }
    }

    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = origin.into();
        self
    }

    pub fn with_trust(mut self, trust: WssTrust) -> Self {
        self.trust = trust;
        self
    }
}

impl fmt::Debug for BrowserWsOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `inner` carries the password: it is never delegated to `Debug`.
        f.debug_struct("BrowserWsOptions")
            .field("addr", &self.inner.addr)
            .field("server_name", &self.inner.server_name)
            .field("username", &self.inner.username)
            .field("origin", &self.origin)
            .field("trust", &self.trust)
            .finish_non_exhaustive()
    }
}

/// Connection parameters for a key-based (Ed25519 credential) login over
/// TCP+TLS. The credential never travels as a password: the handshake signs
/// a server challenge and the session is then bound to a holder proof.
#[derive(Clone)]
#[non_exhaustive]
pub struct KeyConnectOptions {
    /// Server address (host:port).
    pub addr: SocketAddr,
    /// SNI hostname for TLS — see [`ConnectOptions::server_name`].
    pub server_name: String,
    /// Username (raw — will be NFC + UsernameCaseMapped normalised).
    pub username: String,
    /// Key id selecting the enrolled credential on the server.
    pub kid: String,
    /// The credential signing key.
    pub credential: CredentialKey,
    /// Pre-pinned `SHA256(server_ed25519_pub_key)` — the key login REQUIRES a
    /// pin; there is no accept-on-first-use path. A signed rotation away from
    /// it fails with [`ClientError::ServerIdentityChanged`].
    pub trusted_pin: [u8; 32],
    /// Canonical authority bound into the challenge transcript. Empty: the
    /// address when it is loopback, else `server_name` and the port.
    pub canonical_authority: String,
    /// `Origin` header value (browser profile) — `None` on native transports.
    pub origin: Option<String>,
    /// Deadline for establishing the TCP connection — see
    /// [`ConnectOptions::connect_timeout`].
    pub connect_timeout: Option<std::time::Duration>,
    /// Deadline for the WHOLE handshake — see
    /// [`ConnectOptions::handshake_timeout`].
    pub handshake_timeout: Option<std::time::Duration>,
    /// Deadline for a single request/response round-trip — see
    /// [`ConnectOptions::request_timeout`].
    pub request_timeout: Option<std::time::Duration>,
}

impl KeyConnectOptions {
    /// The required parameters; every other one starts unset.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        addr: SocketAddr,
        server_name: String,
        username: String,
        kid: String,
        credential: CredentialKey,
        trusted_pin: [u8; 32],
        canonical_authority: String,
    ) -> Self {
        Self {
            addr,
            server_name,
            username,
            kid,
            credential,
            trusted_pin,
            canonical_authority,
            origin: None,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        }
    }
}

impl fmt::Debug for KeyConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The credential signing key never appears in `Debug`.
        f.debug_struct("KeyConnectOptions")
            .field("addr", &self.addr)
            .field("server_name", &self.server_name)
            .field("username", &self.username)
            .field("kid", &self.kid)
            .field("connect_timeout", &self.connect_timeout)
            .field("handshake_timeout", &self.handshake_timeout)
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

impl KeyConnectOptions {
    /// The authority to sign: `canonical_authority`, or for an empty one the
    /// endpoint a server without a configured `authority` (loopback) or a
    /// normal deployment (the dialled name) expects.
    pub(crate) fn authority_to_sign(&self) -> String {
        if !self.canonical_authority.is_empty() {
            self.canonical_authority.clone()
        } else if self.addr.ip().to_canonical().is_loopback() {
            self.addr.to_string()
        } else {
            canonical_authority(&self.server_name, self.addr.port())
        }
    }
}

/// Connection parameters for a key-based login over local IPC (Unix domain
/// socket / Windows Named Pipe, binding mode 0x00) — see
/// [`ConnectLocalOptions`] for the transport contract.
#[derive(Clone)]
#[non_exhaustive]
pub struct KeyLocalOptions {
    /// Raw platform endpoint, as in [`ConnectLocalOptions::addr`].
    pub addr: String,
    /// Username (raw — will be NFC + UsernameCaseMapped normalised).
    pub username: String,
    /// Key id selecting the enrolled credential on the server.
    pub kid: String,
    /// The credential signing key.
    pub credential: CredentialKey,
    /// Pre-pinned `SHA256(server_ed25519_pub_key)` — always required.
    pub trusted_pin: [u8; 32],
    /// Canonical authority bound into the challenge transcript. Empty: `addr`.
    pub canonical_authority: String,
    /// `Origin` header value — `None` on local IPC.
    pub origin: Option<String>,
    /// Deadline for establishing the IPC connection — see
    /// [`ConnectOptions::connect_timeout`].
    pub connect_timeout: Option<std::time::Duration>,
    /// Deadline for the WHOLE handshake — see
    /// [`ConnectOptions::handshake_timeout`].
    pub handshake_timeout: Option<std::time::Duration>,
    /// Deadline for a single request/response round-trip — see
    /// [`ConnectOptions::request_timeout`].
    pub request_timeout: Option<std::time::Duration>,
}

impl KeyLocalOptions {
    /// The required parameters; every other one starts unset.
    pub fn new(
        addr: String,
        username: String,
        kid: String,
        credential: CredentialKey,
        trusted_pin: [u8; 32],
        canonical_authority: String,
    ) -> Self {
        Self {
            addr,
            username,
            kid,
            credential,
            trusted_pin,
            canonical_authority,
            origin: None,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        }
    }
}

impl fmt::Debug for KeyLocalOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The credential signing key never appears in `Debug`.
        f.debug_struct("KeyLocalOptions")
            .field("addr", &self.addr)
            .field("username", &self.username)
            .field("kid", &self.kid)
            .field("connect_timeout", &self.connect_timeout)
            .field("handshake_timeout", &self.handshake_timeout)
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

/// Reconnection parameters for an existing session endpoint (TCP+TLS): the
/// transport-level counterpart of [`KeyConnectOptions`] without credential
/// material — the caller re-runs its own login handshake over the dialed
/// channel.
#[derive(Clone)]
#[non_exhaustive]
pub struct ReconnectOptions {
    /// Server address (host:port).
    pub addr: SocketAddr,
    /// SNI hostname for TLS — see [`ConnectOptions::server_name`].
    pub server_name: String,
    /// Deadline for establishing the TCP connection — see
    /// [`ConnectOptions::connect_timeout`].
    pub connect_timeout: Option<std::time::Duration>,
    /// Deadline for the WHOLE handshake — see
    /// [`ConnectOptions::handshake_timeout`].
    pub handshake_timeout: Option<std::time::Duration>,
    /// Deadline for a single request/response round-trip — see
    /// [`ConnectOptions::request_timeout`].
    pub request_timeout: Option<std::time::Duration>,
}

impl ReconnectOptions {
    /// The required parameters; every other one starts unset.
    pub fn new(addr: SocketAddr, server_name: String) -> Self {
        Self {
            addr,
            server_name,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        }
    }
}

/// Reconnection parameters for an existing session endpoint over local IPC —
/// the transport-level counterpart of [`KeyLocalOptions`] without credential
/// material.
#[derive(Clone)]
#[non_exhaustive]
pub struct ReconnectLocalOptions {
    /// Raw platform endpoint, as in [`ConnectLocalOptions::addr`].
    pub addr: String,
    /// Deadline for establishing the IPC connection — see
    /// [`ConnectOptions::connect_timeout`].
    pub connect_timeout: Option<std::time::Duration>,
    /// Deadline for the WHOLE reconnect — see
    /// [`ConnectOptions::handshake_timeout`].
    pub handshake_timeout: Option<std::time::Duration>,
    /// Deadline for a single request/response round-trip — see
    /// [`ConnectOptions::request_timeout`].
    pub request_timeout: Option<std::time::Duration>,
}

impl ReconnectLocalOptions {
    /// The required parameters; every other one starts unset.
    pub fn new(addr: String) -> Self {
        Self {
            addr,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        }
    }
}
