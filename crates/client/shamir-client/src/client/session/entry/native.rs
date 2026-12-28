//! Handshake entry points: [`Client::connect`]/[`Client::connect_key`]
//! (TCP+TLS), [`Client::connect_local`]/[`Client::connect_key_local`] (IPC)
//! and [`Client::connect_key_plain`] (loopback plain TCP).

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::aws_lc_rs::default_provider;
use tokio::io::AsyncRead;

use shamir_connect::common::types::ProtocolVersion;
use shamir_connect::common::username::NormalizedUsername;
use shamir_types::core::own_frame::on_heap;

use crate::client::handshake::{
    run_key_login, run_scram, CredentialKey, KeyLoginOutcome, KeyLoginRequest, ScramOutcome,
    ScramRequest, PHASE_KDF, PHASE_KEY_LOGIN, PHASE_SCRAM,
};
use crate::client::session::client::{Client, SessionMeta};
use crate::client::session::entry::bound_handshake;
use crate::client::session::options::{
    effective_timeout, ConnectLocalOptions, ConnectOptions, KeyConnectOptions, KeyLocalOptions,
    DEFAULT_HANDSHAKE_TIMEOUT,
};
use crate::client::transport::{
    dial_ipc, dial_tcp_plain, dial_tcp_tls, ChannelBinding, Dialed, LifecycleHooks,
};
use crate::error::ClientError;

/// Handshake phases for [`ClientError::HandshakeTimeout`] diagnostics —
/// stored in a shared atomic and updated before each stage.
const PHASE_DNS: u8 = 0;
pub(in crate::client) const PHASE_TCP: u8 = 1;
pub(in crate::client) const PHASE_TLS: u8 = 2;
pub(in crate::client) const PHASE_RECONNECT: u8 = 6;
pub(in crate::client) const PHASE_QUIC: u8 = 7;

pub(in crate::client) fn phase_name(phase: u8) -> &'static str {
    match phase {
        PHASE_DNS => "dns",
        PHASE_TCP => "tcp",
        PHASE_TLS => "tls",
        PHASE_SCRAM => "scram",
        PHASE_KDF => "kdf",
        PHASE_KEY_LOGIN => "key_login",
        PHASE_RECONNECT => "reconnect",
        PHASE_QUIC => "quic",
        _ => "unknown",
    }
}

pub(in crate::client) fn session_meta(
    outcome: ScramOutcome,
    binding: ChannelBinding,
    account: String,
    request_timeout: Option<Duration>,
    origin: Option<String>,
) -> SessionMeta {
    let ScramOutcome {
        verified,
        grant,
        holder,
        server_query_version,
        kdf_upgrade_required,
    } = outcome;
    SessionMeta {
        internal_identity: *grant.internal_identity.as_bytes(),
        handle: *grant.handle.as_bytes(),
        generation: grant.generation.as_u64(),
        generation_nonce: *grant.generation_nonce.as_bytes(),
        connection_nonce: *grant.connection_nonce.as_bytes(),
        holder: Arc::new(holder),
        pinned_hash: verified.pinned_hash,
        expires_at_ns: grant.expires_at_ns,
        server_query_version,
        request_timeout,
        rotation_in_progress: verified.auth_ok.rotation_in_progress,
        kdf_upgrade_required,
        // FK1-D §4: dictionaries delivered at THIS authorization (moved out
        // of the verified reply — consumed exactly once).
        dictionaries: grant.dictionaries,
        server_identity_version: 0,
        origin,
        binding,
        account: Some(account),
        ended: Arc::default(),
    }
}

/// Bundled key-login inputs (keeps helper signatures under the
/// `too_many_arguments` lint threshold).
pub(super) struct KeyLoginInputs {
    pub(super) username: NormalizedUsername,
    pub(super) kid: String,
    pub(super) credential: CredentialKey,
    pub(super) trusted_pin: [u8; 32],
    pub(super) canonical_authority: String,
    pub(super) origin: Option<String>,
    pub(super) request_timeout: Option<Duration>,
}

impl Client {
    /// Run the full TCP→TLS→SCRAM handshake and return a ready client.
    pub async fn connect(opts: ConnectOptions) -> Result<Self, ClientError> {
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        on_heap(|| Self::connect_until(opts, budget, deadline, phase)).await
    }

    /// [`Self::connect`] against an ABSOLUTE deadline shared by the caller, so
    /// a multi-step connect (DNS + several address attempts) spends ONE
    /// `handshake_timeout` budget in total instead of re-arming per step.
    async fn connect_until(
        opts: ConnectOptions,
        hs_budget: std::time::Duration,
        hs_deadline: Option<tokio::time::Instant>,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        // Install rustls crypto provider once. `install_default` is a
        // no-op on second call.
        let _ = default_provider().install_default();

        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;

        // ONE terminal deadline bounds the WHOLE handshake — the TCP connect,
        // TLS negotiation, every SCRAM frame read/write and the blocking KDF
        // derivation await (RV-CLIENT-NODE-1CFB3796). `connect_timeout`
        // additionally bounds just the TCP-connect step inside it.
        // Phase tracking: the timeout error reports the stage the handshake
        // was ACTUALLY in when the deadline elapsed (never a guessed phase).
        let fut = on_heap(|| Self::handshake(opts, username, phase.clone()));
        match hs_deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    hs_budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    /// Resolve `host:port` and connect — trying the resolved addresses in
    /// order while the TCP connect itself fails (RV-CLIENT-NODE-8FB7D9BF).
    /// Once an address accepts the connection, its error is returned: the
    /// password goes to one server only and `ServerIdentityChanged` is seen. This is the SINGLE production
    /// hostname path: the Node binding calls it directly and performs no
    /// address parsing of its own. IP literals connect directly; a hostname
    /// is DNS-resolved under the `handshake_timeout` budget (a DNS stall
    /// reports the `dns` phase), and each candidate address receives the
    /// SAME absolute deadline: DNS and every address attempt together spend
    /// ONE `handshake_timeout` (it never re-arms per attempt).
    pub async fn connect_host(
        host: &str,
        port: u16,
        mut opts: ConnectOptions,
    ) -> Result<Self, ClientError> {
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);

        // IP literal: no resolver involved.
        if let Ok(ip) = host.parse::<IpAddr>() {
            opts.addr = SocketAddr::new(ip, port);
            let phase = Arc::new(AtomicU8::new(PHASE_TCP));
            return on_heap(|| Self::connect_until(opts, budget, deadline, phase)).await;
        }

        let candidate = format!("{host}:{port}");
        let lookup = tokio::net::lookup_host(&candidate);
        let addrs: Vec<SocketAddr> = match deadline {
            None => lookup.await?.collect(),
            Some(dl) => tokio::time::timeout_at(dl, lookup)
                .await
                .map_err(|_| {
                    ClientError::HandshakeTimeout(budget, Arc::from(phase_name(PHASE_DNS)))
                })?
                .map_err(ClientError::from)?
                .collect(),
        };
        if addrs.is_empty() {
            return Err(ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("host resolved to no addresses: {candidate}"),
            )));
        }

        on_heap(|| Self::try_addresses(addrs, opts, budget, deadline)).await
    }

    /// The address loop of [`Self::connect_host`]; `addrs` must not be empty.
    pub(in crate::client) async fn try_addresses(
        addrs: Vec<SocketAddr>,
        mut opts: ConnectOptions,
        budget: Duration,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Self, ClientError> {
        let mut last: Option<ClientError> = None;
        for addr in addrs {
            opts.addr = addr;
            let phase = Arc::new(AtomicU8::new(PHASE_TCP));
            let attempt = phase.clone();
            match on_heap(|| Self::connect_until(opts.clone(), budget, deadline, attempt)).await {
                Ok(client) => return Ok(client),
                // Past the TCP connect the server has answered; a spent
                // deadline leaves nothing for the next address.
                Err(e)
                    if phase.load(Ordering::Relaxed) != PHASE_TCP
                        || matches!(e, ClientError::HandshakeTimeout(..)) =>
                {
                    return Err(e)
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "host resolved to no addresses",
            ))
        }))
    }

    /// The handshake proper: TCP connect → TLS → SCRAM → [`Self::assemble`].
    /// Bounded as a whole by `ConnectOptions::handshake_timeout` (see
    /// [`Self::connect`]); `connect_timeout` bounds the TCP step inside.
    async fn handshake(
        opts: ConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let mut dialed = on_heap(|| {
            dial_tcp_tls(
                opts.addr,
                &opts.server_name,
                opts.connect_timeout,
                Some(phase.as_ref()),
            )
        })
        .await?;
        let account = username.as_str().to_owned();

        let outcome = on_heap(|| {
            run_scram(
                &mut dialed.read,
                &mut dialed.write,
                ScramRequest {
                    username,
                    binding: dialed.binding,
                    trusted_pin: opts.trusted_pin,
                    protocol_version: ProtocolVersion(2),
                    accept_new_host: opts.accept_new_host,
                    password: &opts.password,
                    origin: None,
                    phase: Some(phase.as_ref()),
                },
            )
        })
        .await?;

        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            session_meta(outcome, dialed.binding, account, opts.request_timeout, None),
            LifecycleHooks::default(),
        ))
    }

    /// Run the full IPC→SCRAM handshake (no TLS) over a local Unix domain
    /// socket / Windows Named Pipe and return a ready client. Shares
    /// `run_scram` with [`Client::connect`] — same SCRAM flow, same
    /// `auth_ok`/TOFU-pin handling — only the transport setup and the
    /// `ChannelBinding` fed to `run_scram` differ (spec TRANSPORT_UNIX.md:
    /// `binding_mode = 0x00`, zeroed channel binding).
    pub async fn connect_local(opts: ConnectLocalOptions) -> Result<Self, ClientError> {
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = opts.handshake_timeout;
        let phase = AtomicU8::new(PHASE_SCRAM);
        let fut = on_heap(|| Self::handshake_local(opts, username, &phase));
        bound_handshake(limit, &phase, fut).await
    }

    async fn handshake_local(
        opts: ConnectLocalOptions,
        username: NormalizedUsername,
        phase: &AtomicU8,
    ) -> Result<Self, ClientError> {
        // ---- IPC connect (no TLS) ----
        let mut dialed = on_heap(|| dial_ipc(&opts.addr, opts.connect_timeout)).await?;
        let account = username.as_str().to_owned();

        let outcome = on_heap(|| {
            run_scram(
                &mut dialed.read,
                &mut dialed.write,
                ScramRequest {
                    username,
                    binding: dialed.binding,
                    trusted_pin: opts.trusted_pin,
                    protocol_version: ProtocolVersion(2),
                    accept_new_host: opts.accept_new_host,
                    password: &opts.password,
                    origin: None,
                    phase: Some(phase),
                },
            )
        })
        .await?;

        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            session_meta(outcome, dialed.binding, account, opts.request_timeout, None),
            LifecycleHooks::default(),
        ))
    }

    /// Shared tail for every key-login path: run the key login on an
    /// already-dialed transport and assemble the client.
    pub(super) async fn key_and_assemble<R>(
        mut dialed: Dialed<R>,
        inputs: KeyLoginInputs,
        phase: Option<&AtomicU8>,
    ) -> Result<Self, ClientError>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let KeyLoginInputs {
            username,
            kid,
            credential,
            trusted_pin,
            canonical_authority,
            origin,
            request_timeout,
        } = inputs;
        let account = username.as_str().to_owned();
        let KeyLoginOutcome {
            grant,
            holder,
            pinned_hash,
            server_identity_version,
        } = on_heap(|| {
            run_key_login(
                &mut dialed.read,
                &mut dialed.write,
                KeyLoginRequest {
                    username: account.clone(),
                    kid,
                    credential: &credential,
                    binding: dialed.binding,
                    trusted_pin,
                    canonical_authority,
                    origin: origin.clone(),
                    phase,
                },
            )
        })
        .await?;
        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            SessionMeta {
                internal_identity: *grant.internal_identity.as_bytes(),
                handle: *grant.handle.as_bytes(),
                generation: grant.generation.as_u64(),
                generation_nonce: *grant.generation_nonce.as_bytes(),
                connection_nonce: *grant.connection_nonce.as_bytes(),
                holder: Arc::new(holder),
                pinned_hash,
                expires_at_ns: grant.expires_at_ns,
                // #2618: the negotiated range overlap replaces the stored
                // scalar; a legacy or nil grant fails the key login here.
                server_query_version: crate::client::handshake::negotiate_query_version(
                    grant.server_min_query_version,
                    Some(grant.server_query_version),
                )?,
                request_timeout,
                rotation_in_progress: None,
                kdf_upgrade_required: false,
                dictionaries: grant.dictionaries,
                server_identity_version,
                origin,
                binding: dialed.binding,
                account: Some(account),
                ended: Arc::default(),
            },
            LifecycleHooks::default(),
        ))
    }

    /// Run the full TCP→TLS→key-login handshake and return a ready client.
    /// Same transport and trust model as [`Client::connect`] but the
    /// credential is an enrolled signing key instead of a password
    /// (no Argon2id KDF on the server).
    pub async fn connect_key(opts: KeyConnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = on_heap(|| Self::handshake_key(opts, username, phase.clone()));
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    async fn handshake_key(
        opts: KeyConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| {
            dial_tcp_tls(
                opts.addr,
                &opts.server_name,
                opts.connect_timeout,
                Some(phase.as_ref()),
            )
        })
        .await?;
        let canonical_authority = opts.authority_to_sign();
        on_heap(|| {
            Self::key_and_assemble(
                dialed,
                KeyLoginInputs {
                    username,
                    kid: opts.kid,
                    credential: opts.credential,
                    trusted_pin: opts.trusted_pin,
                    canonical_authority,
                    origin: opts.origin,
                    request_timeout: opts.request_timeout,
                },
                Some(phase.as_ref()),
            )
        })
        .await
    }

    /// Key login over plain loopback TCP (no TLS). The server accepts plain
    /// TCP on loopback only, so a non-loopback `opts.addr` is refused before
    /// any socket is opened. `opts.server_name` is ignored.
    pub async fn connect_key_plain(opts: KeyConnectOptions) -> Result<Self, ClientError> {
        if !opts.addr.ip().to_canonical().is_loopback() {
            return Err(ClientError::handshake("plain TCP is loopback-only"));
        }
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = on_heap(|| Self::handshake_key_plain(opts, username, phase.clone()));
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    async fn handshake_key_plain(
        opts: KeyConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| dial_tcp_plain(opts.addr, opts.connect_timeout)).await?;
        let canonical_authority = opts.authority_to_sign();
        on_heap(|| {
            Self::key_and_assemble(
                dialed,
                KeyLoginInputs {
                    username,
                    kid: opts.kid,
                    credential: opts.credential,
                    trusted_pin: opts.trusted_pin,
                    canonical_authority,
                    origin: opts.origin,
                    request_timeout: opts.request_timeout,
                },
                Some(phase.as_ref()),
            )
        })
        .await
    }

    /// Key login over local IPC (Unix domain socket / Windows Named Pipe).
    /// No TLS — matching [`Client::connect_local`].
    pub async fn connect_key_local(opts: KeyLocalOptions) -> Result<Self, ClientError> {
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = opts.handshake_timeout;
        let phase = AtomicU8::new(PHASE_KEY_LOGIN);
        let fut = on_heap(|| Self::key_login_local(opts, username, &phase));
        bound_handshake(limit, &phase, fut).await
    }

    async fn key_login_local(
        opts: KeyLocalOptions,
        username: NormalizedUsername,
        phase: &AtomicU8,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| dial_ipc(&opts.addr, opts.connect_timeout)).await?;
        // The server's default authority of a local listener is its endpoint.
        let canonical_authority = if opts.canonical_authority.is_empty() {
            opts.addr.clone()
        } else {
            opts.canonical_authority
        };
        on_heap(|| {
            Self::key_and_assemble(
                dialed,
                KeyLoginInputs {
                    username,
                    kid: opts.kid,
                    credential: opts.credential,
                    trusted_pin: opts.trusted_pin,
                    canonical_authority,
                    origin: opts.origin,
                    request_timeout: opts.request_timeout,
                },
                Some(phase),
            )
        })
        .await
    }
}
