use std::sync::Arc;
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::sync::{watch, RwLock};

use shamir_client as core;

use super::push::Subscriptions;
use crate::connect_variants::{
    self, ConnectKeyLocalOptions, ConnectKeyOptions, ConnectKeyPlainOptions,
    ConnectKeyWsBrowserOptions, ConnectLocalOptions, ConnectPlainOptions, ConnectWsBrowserOptions,
    ReconnectLocalOptions, ReconnectOptions, ReconnectPlainOptions, ReconnectWsBrowserOptions,
    Source,
};
use crate::execute::rest_session::RestSession;
use crate::request_state::State;
use crate::secrets::{self, Snapshot};
use crate::{checked_port, infra_error, millis, optional_pin, run_request, unresolved_addr};

// --------------------------------------------------------------------------
// Connect options — JS sees a plain object with camelCase fields.
// --------------------------------------------------------------------------

/// Connection parameters passed to `ShamirClient.connect`.
#[napi(object)]
pub struct ConnectOptions {
    /// Server host (e.g. `"127.0.0.1"` or `"db.example.com"`).
    pub host: String,
    /// Server port.
    pub port: u32,
    /// SNI hostname for TLS — usually matches the cert's CN.
    pub server_name: String,
    /// Username (raw — server-side normalisation applies).
    pub username: String,
    /// Plaintext password. The owned native buffer is zeroized on drop;
    /// JavaScript strings and copies outside this buffer are not erased.
    pub password: String,
    /// Trust-on-first-use: accept whatever Ed25519 pubkey the server
    /// presents on first connection. `true` for first connect; once you
    /// persist the pin, switch to `false` and pass `trustedPin`.
    pub accept_new_host: Option<bool>,
    /// Pre-pinned `SHA256(server_ed25519_pub_key)` — 32 bytes. When
    /// supplied, mismatch fails the handshake.
    pub trusted_pin: Option<Buffer>,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the WHOLE TCP→TLS→SCRAM handshake — covers the
    /// TLS and SCRAM awaits that `connectTimeoutMs` does not
    /// (RV-CLIENT-NODE-1CFB3796). Omitted is 30 000, 0 is no deadline.
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip after connect.
    pub request_timeout_ms: Option<u32>,
}

/// Validated core options plus the host and port that still need resolving.
pub(crate) struct PreparedConnect {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) core_opts: core::ConnectOptions,
}

impl ConnectOptions {
    /// Synchronous half of every `host:port` SCRAM connect: protects the
    /// password first, then validates and converts the rest.
    pub(crate) fn prepare(self) -> Result<PreparedConnect> {
        let (password, port) =
            secrets::protect_before(self.password.into_bytes(), || checked_port(self.port))?;
        let trusted_pin = optional_pin(self.trusted_pin)?;
        let core_opts = {
            let mut new_options = core::ConnectOptions::new(
                unresolved_addr(),
                self.server_name,
                self.username,
                password,
            );
            new_options.accept_new_host = self.accept_new_host.unwrap_or(false);
            new_options.trusted_pin = trusted_pin;
            new_options.connect_timeout = millis(self.connect_timeout_ms);
            new_options.handshake_timeout = millis(self.handshake_timeout_ms);
            new_options.request_timeout = millis(self.request_timeout_ms);
            new_options
        };
        Ok(PreparedConnect {
            host: self.host,
            port,
            core_opts,
        })
    }
}

pub(crate) type SharedState = State<core::Client>;

// --------------------------------------------------------------------------
// Client wrapper — holds the connected core::Client behind an async RwLock
// so that close() can `take()` it (since core::Client::close consumes self)
// while shared read guards let requests multiplex.
// --------------------------------------------------------------------------

/// Connected, authenticated client (password or key login over TLS /
/// WebSocket / QUIC / plain loopback / local IPC).
#[napi]
pub struct ShamirClient {
    pub(super) inner: SharedState,
    pub(super) shutdown: watch::Sender<bool>,
    /// Cached at connect time so JS callers can read it without the
    /// async lock — useful for persisting the TOFU pin.
    pin: [u8; 32],
    pub(super) session_id: Snapshot<Vec<u8>>,
    expires_at_ns: u64,
    generation: u64,
    /// The `requestTimeoutMs` option as given. The deadline it stands for
    /// bounds each JS call (lock wait + write + response wait) from the moment
    /// it starts (RV-CLIENT-NODE-1CFB3796).
    pub(super) request_timeout: Option<Duration>,
    /// Query-language major negotiated at the connection (the highest both
    /// sides support), kept for synchronous reads.
    pub(super) server_query_version: u8,
    pub(super) kdf_upgrade_required: bool,
    /// `(previous server public key, end of the overlap)`.
    pub(super) rotation: Option<([u8; 32], u64)>,
    /// Open subscriptions; touched only on the JavaScript thread.
    pub(super) subscriptions: Subscriptions,
}

/// Wrap a freshly connected core client, caching everything JS reads
/// synchronously.
pub(crate) fn from_core(client: core::Client, request_timeout: Option<Duration>) -> ShamirClient {
    let pin = client.server_pub_key_pin();
    let session_id = client.session_id().to_vec();
    let expires_at_ns = client.expires_at_ns();
    let generation = client.generation();
    let server_query_version = client.server_query_version();
    let kdf_upgrade_required = client.kdf_upgrade_required();
    let rotation = client
        .rotation_in_progress()
        .map(|hint| (hint.previous_pub, hint.transition_until_ns));
    let (shutdown, _) = watch::channel(false);

    ShamirClient {
        inner: Arc::new(RwLock::new(Some(client))),
        shutdown,
        pin,
        session_id: Snapshot::new(session_id),
        expires_at_ns,
        generation,
        request_timeout,
        server_query_version,
        kdf_upgrade_required,
        rotation,
        subscriptions: Subscriptions::new(),
    }
}

#[napi]
impl ShamirClient {
    /// Run the full TCP→TLS→SCRAM handshake; resolves to a connected
    /// client.
    #[napi]
    pub fn connect<'env>(
        env: &'env Env,
        opts: ConnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        let PreparedConnect {
            host,
            port,
            core_opts,
        } = opts.prepare()?;
        let req_timeout = core_opts.request_timeout;
        // Single production hostname path: resolution + connect live in the
        // core (`connect_host`); the Node layer parses nothing.
        env.spawn_future(async move {
            let client = core::Client::connect_host(&host, port, core_opts)
                .await
                .map_err(infra_error)?;
            Ok(from_core(client, req_timeout))
        })
    }

    /// Same as `connect` over the native WebSocket listener. Only the first
    /// resolved address of `host` is tried.
    #[napi]
    pub fn connect_ws<'env>(
        env: &'env Env,
        opts: ConnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_ws(env, opts)
    }

    /// Same as `connect` over a QUIC listener (`kind: quic`, UDP). Only the
    /// first resolved address of `host` is tried; `connectTimeoutMs` bounds
    /// the QUIC handshake, and there is no fallback to TCP.
    #[napi]
    pub fn connect_quic<'env>(
        env: &'env Env,
        opts: ConnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_quic(env, opts)
    }

    /// SCRAM over plain TCP; the core refuses non-loopback addresses.
    #[napi]
    pub fn connect_plain<'env>(
        env: &'env Env,
        opts: ConnectPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_plain(env, opts)
    }

    /// SCRAM over a Unix domain socket or Windows named pipe.
    #[napi]
    pub fn connect_local<'env>(
        env: &'env Env,
        opts: ConnectLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_local(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over TLS.
    #[napi]
    pub fn connect_key<'env>(
        env: &'env Env,
        opts: ConnectKeyOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over the native WebSocket listener.
    #[napi]
    pub fn connect_key_ws<'env>(
        env: &'env Env,
        opts: ConnectKeyOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_ws(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over a QUIC listener.
    #[napi]
    pub fn connect_key_quic<'env>(
        env: &'env Env,
        opts: ConnectKeyOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_quic(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over plain loopback TCP.
    #[napi]
    pub fn connect_key_plain<'env>(
        env: &'env Env,
        opts: ConnectKeyPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_plain(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over local IPC.
    #[napi]
    pub fn connect_key_local<'env>(
        env: &'env Env,
        opts: ConnectKeyLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_local(env, opts)
    }

    /// Session over the browser-profile WebSocket listener (`kind: ws`,
    /// `profile: tls_no_export`, path `/shamir/v1/browser`, binding 0x02).
    /// The listener refuses upgrades whose `Origin` is not allowlisted; TLS
    /// trusts WebPKI roots or `caPem`, and the Ed25519 TOFU-pin dance
    /// applies on top.
    #[napi]
    pub fn connect_ws_browser<'env>(
        env: &'env Env,
        opts: ConnectWsBrowserOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_ws_browser(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over the browser-profile WebSocket
    /// listener; the transport and trust of `connectWsBrowser`.
    #[napi]
    pub fn connect_key_ws_browser<'env>(
        env: &'env Env,
        opts: ConnectKeyWsBrowserOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_ws_browser(env, opts)
    }

    /// Continue this session on a new TLS connection without a password.
    /// The resolved client replaces this one: the old connection stops
    /// serving requests, but still has to be closed. The new connection must
    /// have the same channel binding as this one.
    #[napi]
    pub fn reconnect<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect(env, Source::Client(self), opts)
    }

    /// Same as `reconnect` over the native WebSocket listener.
    #[napi]
    pub fn reconnect_ws<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_ws(env, Source::Client(self), opts)
    }

    /// Same as `reconnect` over a QUIC listener.
    #[napi]
    pub fn reconnect_quic<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_quic(env, Source::Client(self), opts)
    }

    /// Same as `reconnect` over plain loopback TCP.
    #[napi]
    pub fn reconnect_plain<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_plain(env, Source::Client(self), opts)
    }

    /// Same as `reconnect` over local IPC.
    #[napi]
    pub fn reconnect_local<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_local(env, Source::Client(self), opts)
    }

    /// Continue a browser-profile session (binding 0x02) on a new WebSocket
    /// connection, with the `Origin` it was opened with.
    #[napi]
    pub fn reconnect_ws_browser<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectWsBrowserOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_ws_browser(env, Source::Client(self), opts)
    }

    /// `SHA256(server_ed25519_pub_key)` — persist this and pass back
    /// as `trustedPin` on subsequent connections.
    #[napi]
    pub fn server_pub_key_pin(&self) -> Buffer {
        Buffer::from(self.pin.to_vec())
    }

    /// 32-byte session id assigned by the server; empty after close.
    #[napi]
    pub fn session_id(&self) -> Buffer {
        self.session_id
            .get()
            .map_or_else(|| Buffer::from(Vec::new()), |id| Buffer::from(id.to_vec()))
    }

    /// Absolute session expiry (unix nanoseconds). Returned as `BigInt`
    /// in JS because nanoseconds since epoch overflow `Number`.
    #[napi]
    pub fn expires_at_ns(&self) -> BigInt {
        BigInt::from(self.expires_at_ns)
    }

    /// Session generation: it grows with every reconnect.
    #[napi]
    pub fn generation(&self) -> BigInt {
        BigInt::from(self.generation)
    }

    /// Open the REST session for `authority`, the `host[:port]` of the
    /// server's REST listener. Its certificate is the one this connection
    /// names; `caPem` trusts that CA instead, for a proxy in front.
    /// `requestTimeoutMs` is the deadline of its requests (`0`: none) instead
    /// of the connection's.
    #[napi]
    pub fn open_rest_session<'env>(
        &self,
        env: &'env Env,
        authority: String,
        ca_pem: Option<String>,
        request_timeout_ms: Option<u32>,
    ) -> Result<PromiseRaw<'env, RestSession>> {
        let trust = ca_pem
            .map(|pem| core::WssTrust::pem(pem.as_bytes()))
            .transpose()
            .map_err(infra_error)?;
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        let closed = self.shutdown.subscribe();
        let own_timeout = millis(request_timeout_ms);
        let configured = own_timeout.or(self.configured_timeout());
        env.spawn_future(async move {
            let lost = core::LostOutcome::NothingApplied;
            let session = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move { client.open_rest_session(&authority).await })
            })
            .await?
            .map_err(infra_error)?;
            let session = match trust {
                Some(trust) => session.with_trust(&trust).map_err(infra_error)?,
                None => session,
            };
            let session = match own_timeout {
                Some(timeout) => session.with_request_timeout(timeout),
                None => session,
            };
            Ok(RestSession::new(session, state, closed, configured))
        })
    }

    /// Health check.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn ping<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        env.spawn_future(async move {
            let lost = core::LostOutcome::NothingApplied;
            let result: std::result::Result<(), core::ClientError> =
                run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                    Box::pin(client.ping())
                })
                .await?;
            result.map_err(infra_error)
        })
    }
}

impl ShamirClient {
    /// Shared-request-state parts, captured before dispatch (105a725d).
    pub(crate) fn request_parts(
        &self,
    ) -> (
        SharedState,
        watch::Receiver<bool>,
        Option<tokio::time::Instant>,
        Option<Duration>,
    ) {
        (
            Arc::clone(&self.inner),
            self.shutdown.subscribe(),
            self.request_deadline(),
            self.default_timeout(),
        )
    }

    /// The `requestTimeoutMs` option, for a long request or a successor.
    pub(crate) fn configured_timeout(&self) -> Option<Duration> {
        self.request_timeout
    }

    /// The deadline of a request that is no long operation.
    pub(super) fn default_timeout(&self) -> Option<Duration> {
        core::effective_timeout(self.request_timeout, Some(core::DEFAULT_REQUEST_TIMEOUT))
    }

    /// Absolute per-request deadline, captured at the FIRST statement of
    /// every async method so the budget covers decoding, the client-mutex
    /// wait, the write and the response wait (RV-CLIENT-NODE-1CFB3796).
    pub(super) fn request_deadline(&self) -> Option<tokio::time::Instant> {
        self.default_timeout()
            .map(|d| tokio::time::Instant::now() + d)
    }
}
