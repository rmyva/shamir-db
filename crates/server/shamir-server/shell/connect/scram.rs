//! Native TLS-TCP, WSS, QUIC and IPC SCRAM through the existing
//! SDK (`shamir-client`), verified-pin only
//! (`docs/dev-artifacts/design/admin-shell.md` §3.2 R5a PR1, §6).
//!
//! Contract with the shell runner/parser worker:
//! * [`Connection::prepare`] validates a loaded [`Profile`] **before any
//!   secret is read or any dial is attempted**; every unsupported transport,
//!   plaintext alias, deferral, resume marker, missing pin and incompatible
//!   profile field is refused here as a typed [`ShellError`] (exit 6 rows of
//!   the §3.2 table). For a missing pin only, the runner then dials the
//!   [`Connection::prepare_unpinned`] target to show the presented pin: the
//!   login stops at the verified challenge and no secret is read or sent.
//! * [`Connection::connect`] dials with absolute deadlines: one 10 s
//!   budget covering DNS and the TCP connect (or the IPC dial) and a
//!   separate 30 s budget for the whole auth (TLS + SCRAM). ONE resolved
//!   address is used — no fallback address and no retry after any
//!   failure. A bad password/proof surfaces as the typed peer EOF at the
//!   `read auth_ok` phase (the server closes without a wire error) and
//!   [`request_error`] maps it to [`ShellError::Authentication`].
//! * [`REQUEST_TIMEOUT`] is the 60 s per-command deadline the runner
//!   applies (send + wait). The SDK's own `request_timeout` is off, so the
//!   runner alone decides; a long operation gets no deadline and waits for
//!   the server or Ctrl+C. [`request_error`] maps every SDK error to the
//!   bounded typed [`ShellError`] set — never a verbatim server string,
//!   never argv, never handshake metadata.
//!
//! No plaintext path, no resume, no `--accept-new-host`, no CA bypass, no
//! fallback: `accept_new_host` is always `false`, so without a pin no
//! session can ever be established.

use shamir_types::core::own_frame::on_heap;
use std::io::Read;
use std::time::Duration;

use zeroize::Zeroizing;

use shamir_client::{
    Client, ClientError, CloseCause, ConnectLocalOptions, ConnectOptions, CredentialKey,
    KeyConnectOptions, KeyLocalOptions, LostOutcome,
};
use shamir_connect::common::key_login::canonical_authority;
use shamir_connect::Error as ConnectError;
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::wire::WireFaultCode;
use shamir_transport_ipc::validate_endpoint;
use shamir_transport_tcp::framing::FrameError;
use tokio_tungstenite::tungstenite::Error as WsError;

use super::profile::{Profile, Transport as ProfileTransport};
use crate::shell::output::ShellError;
use crate::shell::terminal::secret::Terminal;

/// Per-command deadline: 60 s including send and wait, applied by the runner
/// around each command that is not a long operation (design §3.2 timeouts,
/// §6 outcome-after-send rules).
pub(in crate::shell) const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Zero is no SDK deadline: the runner bounds each command itself.
const NO_SDK_DEADLINE: Duration = Duration::ZERO;

/// ONE absolute deadline covering DNS resolution AND the TCP connect (or
/// the IPC dial). Never re-armed per attempt.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

/// ONE absolute deadline for the whole auth step: TLS + SCRAM (or the IPC
/// SCRAM frames), started at dial begin.
const CONNECT_TOTAL: Duration = Duration::from_secs(30);

/// SCRAM transport selected during [`Connection::prepare`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    /// T1: fresh SCRAM over TLS TCP, application-pin validated.
    TlsTcp,
    NativeWss,
    /// QUIC, pin validated as over TLS TCP.
    Quic,
    /// T4: fresh SCRAM over local IPC (Unix socket / named pipe), no TLS.
    Ipc,
}

/// A validated, ready-to-dial connection target. Built only by
/// [`Connection::prepare`] from an already-loaded [`Profile`]; carries no
/// secret — the password enters separately in [`Connection::connect`].
#[derive(Debug, Clone)]
pub(in crate::shell) struct Connection {
    transport: Transport,
    /// TLS only: host as written in the profile (name or IP literal), the
    /// DNS lookup key and the SNI default.
    host: String,
    /// TLS only: required, nonzero port.
    port: u16,
    /// TLS only: SNI host (profile value, else the profile host).
    sni: String,
    /// IPC only: raw platform endpoint, already `validate_endpoint`-checked.
    endpoint: String,
    username: String,
    /// Canonical authority bound into the challenge transcript: the profile's
    /// `host:port` for TLS/WSS, the platform endpoint for IPC.
    authority: String,
    /// Verified `SHA256(server_pub_key)` pin from the profile; `None` only
    /// for the target that learns the presented pin.
    pin: Option<[u8; 32]>,
}

impl Connection {
    /// Validate a profile into a dial target **before any secret or dial**:
    /// the transport is classified first (§3.2 R5a refusals), then the pin
    /// and the transport-specific address/fields. Incompatible fields (SNI
    /// on IPC) are rejected, never ignored.
    pub(in crate::shell) fn prepare(profile: &Profile) -> Result<Connection, ShellError> {
        let transport = classify(profile)?;

        // Verified pin only (§3.2, §6): missing pin is a hard refusal and
        // the stored value must be a 64-hex-digit SHA256 capture.
        let pin = match profile.pin.as_deref() {
            None => return Err(ShellError::MissingPin),
            Some(pin) => decode_pin(pin).ok_or(ShellError::InvalidProfile)?,
        };
        Connection::target(profile, transport, Some(pin))
    }

    /// The dial target of a profile without a pin, for
    /// [`Connection::presented_pin`] only.
    pub(in crate::shell) fn prepare_unpinned(profile: &Profile) -> Result<Connection, ShellError> {
        Connection::target(profile, classify(profile)?, None)
    }

    fn target(
        profile: &Profile,
        transport: Transport,
        pin: Option<[u8; 32]>,
    ) -> Result<Connection, ShellError> {
        let username = profile.username.clone().ok_or(ShellError::InvalidProfile)?;
        match transport {
            Transport::TlsTcp | Transport::NativeWss | Transport::Quic => {
                let (host, port) = profile.tls_address()?;
                // SNI defaults to the profile host when absent.
                let sni = match profile.sni.as_deref() {
                    Some(sni) if !sni.trim().is_empty() => sni.trim().to_string(),
                    _ => host.clone(),
                };
                let authority = canonical_authority(&host, port);
                Ok(Connection {
                    transport,
                    host,
                    port,
                    sni,
                    endpoint: String::new(),
                    username,
                    authority,
                    pin,
                })
            }
            Transport::Ipc => {
                // IPC has no TLS: SNI is meaningless — reject it rather than
                // silently ignore a configured field.
                if profile.sni.is_some() {
                    return Err(ShellError::InvalidProfile);
                }
                // The existing platform endpoint validator runs before any
                // dial; its diagnostics are local, never peer text.
                let endpoint = profile.address.trim().to_string();
                validate_endpoint(&endpoint).map_err(|_| ShellError::InvalidProfile)?;
                Ok(Connection {
                    transport,
                    host: String::new(),
                    port: 0,
                    sni: String::new(),
                    endpoint: endpoint.clone(),
                    username,
                    authority: endpoint,
                    pin,
                })
            }
        }
    }

    /// Learn the pin of the server behind an unpinned target: the login stops
    /// at the verified challenge, so no password is needed or sent.
    pub(in crate::shell) async fn presented_pin(self) -> Result<[u8; 32], ShellError> {
        match on_heap(|| self.connect(Zeroizing::new(Vec::new()))).await {
            Err(ClientError::UnknownServer { presented_pin }) => Ok(presented_pin),
            Err(error) => Err(request_error(error)),
            // Without a pin and without consent no session is established.
            Ok(_) => Err(ShellError::MissingPin),
        }
    }

    /// Dial and run the fresh SCRAM handshake. Absolute deadlines: 10 s
    /// for dial (DNS + TCP, or the IPC dial), 30 s for the whole auth.
    /// ONE resolved address, no fallback, no retry. Errors stay typed
    /// [`ClientError`] — the caller maps them through [`request_error`].
    pub(in crate::shell) async fn connect(
        self,
        password: Zeroizing<Vec<u8>>,
    ) -> Result<Client, ClientError> {
        match self.transport {
            Transport::TlsTcp | Transport::NativeWss | Transport::Quic => {
                on_heap(|| self.connect_network(password)).await
            }
            Transport::Ipc => on_heap(|| self.connect_ipc(password)).await,
        }
    }

    /// TLS TCP / native WSS: ONE absolute 10 s budget covers the bounded
    /// `lookup_host` (IPv6-capable tuple form) AND the TCP connect; the
    /// absolute 30 s budget covers TLS + SCRAM. Only the FIRST resolved
    /// address is used — no fallback address, no retry. The password is
    /// moved into the options, never cloned.
    async fn connect_network(self, password: Zeroizing<Vec<u8>>) -> Result<Client, ClientError> {
        let transport = self.transport;
        let start = tokio::time::Instant::now();
        let dial_deadline = start + DIAL_TIMEOUT;
        let auth_deadline = start + CONNECT_TOTAL;
        let lookup = tokio::net::lookup_host((self.host.as_str(), self.port));
        let addr = tokio::time::timeout_at(dial_deadline, lookup)
            .await
            // Dial budget (DNS included) exhausted.
            .map_err(|_| ClientError::ConnectTimeout(DIAL_TIMEOUT))?
            .map_err(ClientError::from)?
            .next()
            .ok_or_else(|| {
                ClientError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "host resolved to no addresses",
                ))
            })?;
        let opts = {
            let mut new_options = ConnectOptions::new(addr, self.sni, self.username, password);
            new_options.trusted_pin = self.pin;
            new_options.connect_timeout = Some(
                dial_deadline
                    .saturating_duration_since(tokio::time::Instant::now())
                    .max(Duration::from_nanos(1)),
            );
            new_options.handshake_timeout = Some(CONNECT_TOTAL);
            new_options.request_timeout = Some(NO_SDK_DEADLINE);
            new_options
        };
        // Absolute 30 s backstop around the whole auth; the SDK's own
        // `HandshakeTimeout` (same budget, started at handshake begin) is
        // the typed primary outcome, this only fires if it cannot.
        tokio::time::timeout_at(auth_deadline, async {
            match transport {
                Transport::NativeWss => on_heap(|| Client::connect_ws(opts)).await,
                Transport::Quic => on_heap(|| Client::connect_quic(opts)).await,
                _ => on_heap(|| Client::connect(opts)).await,
            }
        })
        .await
        .map_err(|_| ClientError::HandshakeTimeout(CONNECT_TOTAL, "scram".into()))?
    }

    /// IPC path: the endpoint was validated in `prepare`; a 10 s dial
    /// deadline inside the absolute 30 s auth budget. One dial, no retry.
    async fn connect_ipc(self, password: Zeroizing<Vec<u8>>) -> Result<Client, ClientError> {
        let auth_deadline = tokio::time::Instant::now() + CONNECT_TOTAL;
        let opts = {
            let mut new_options = ConnectLocalOptions::new(self.endpoint, self.username, password);
            new_options.trusted_pin = self.pin;
            new_options.connect_timeout = Some(DIAL_TIMEOUT);
            new_options.handshake_timeout = Some(CONNECT_TOTAL);
            new_options.request_timeout = Some(NO_SDK_DEADLINE);
            new_options
        };
        tokio::time::timeout_at(auth_deadline, on_heap(|| Client::connect_local(opts)))
            .await
            .map_err(|_| ClientError::HandshakeTimeout(CONNECT_TOTAL, "scram".into()))?
    }
}

/// The transport of a profile; plaintext is refused.
fn classify(profile: &Profile) -> Result<Transport, ShellError> {
    Ok(match profile.transport_kind()? {
        ProfileTransport::TlsTcp => Transport::TlsTcp,
        ProfileTransport::Ipc => Transport::Ipc,
        ProfileTransport::NativeWss => Transport::NativeWss,
        ProfileTransport::Quic => Transport::Quic,
        ProfileTransport::Plaintext => return Err(ShellError::Plaintext),
    })
}

/// Free-function alias of [`Connection::prepare_unpinned`].
pub(in crate::shell) fn prepare_unpinned(profile: &Profile) -> Result<Connection, ShellError> {
    Connection::prepare_unpinned(profile)
}

/// Free-function alias of [`Connection::prepare`] — the parser-facing
/// form of the pre-dial validation seam.
pub(in crate::shell) fn prepare(profile: &Profile) -> Result<Connection, ShellError> {
    Connection::prepare(profile)
}

/// Validated key-login target built from a profile before any secret read
/// or dial. Carries the key id only; the credential enters separately in
/// [`KeyConnection::connect_key`].
#[derive(Debug, Clone)]
pub(in crate::shell) struct KeyConnection {
    inner: Connection,
    kid: String,
    pin: [u8; 32],
}

pub(in crate::shell) fn prepare_key(profile: &Profile) -> Result<KeyConnection, ShellError> {
    let inner = Connection::prepare(profile)?;
    let kid = profile.kid.clone().ok_or(ShellError::InvalidProfile)?;
    let pin = inner.pin.ok_or(ShellError::MissingPin)?;
    Ok(KeyConnection { inner, kid, pin })
}

impl KeyConnection {
    /// Dial and run the fresh key-login handshake. Same absolute deadline
    /// discipline as [`Connection::connect`]: 10 s dial, 30 s whole auth,
    /// one resolved address, no fallback, no retry.
    pub(in crate::shell) async fn connect_key(
        self,
        credential: CredentialKey,
    ) -> Result<Client, ClientError> {
        match self.inner.transport {
            Transport::TlsTcp | Transport::NativeWss | Transport::Quic => {
                on_heap(|| self.connect_key_network(credential)).await
            }
            Transport::Ipc => on_heap(|| self.connect_key_ipc(credential)).await,
        }
    }

    /// TLS TCP / native WSS key login; mirrors `Connection::connect_network`.
    async fn connect_key_network(self, credential: CredentialKey) -> Result<Client, ClientError> {
        let transport = self.inner.transport;
        let start = tokio::time::Instant::now();
        let dial_deadline = start + DIAL_TIMEOUT;
        let auth_deadline = start + CONNECT_TOTAL;
        let lookup = tokio::net::lookup_host((self.inner.host.as_str(), self.inner.port));
        let addr = tokio::time::timeout_at(dial_deadline, lookup)
            .await
            .map_err(|_| ClientError::ConnectTimeout(DIAL_TIMEOUT))?
            .map_err(ClientError::from)?
            .next()
            .ok_or_else(|| {
                ClientError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "host resolved to no addresses",
                ))
            })?;
        let opts = {
            let mut new_options = KeyConnectOptions::new(
                addr,
                self.inner.sni,
                self.inner.username,
                self.kid,
                credential,
                self.pin,
                self.inner.authority,
            );
            new_options.connect_timeout = Some(
                dial_deadline
                    .saturating_duration_since(tokio::time::Instant::now())
                    .max(Duration::from_nanos(1)),
            );
            new_options.handshake_timeout = Some(CONNECT_TOTAL);
            new_options.request_timeout = Some(NO_SDK_DEADLINE);
            new_options
        };
        tokio::time::timeout_at(auth_deadline, async {
            match transport {
                Transport::NativeWss => on_heap(|| Client::connect_key_ws(opts)).await,
                Transport::Quic => on_heap(|| Client::connect_key_quic(opts)).await,
                _ => on_heap(|| Client::connect_key(opts)).await,
            }
        })
        .await
        .map_err(|_| ClientError::HandshakeTimeout(CONNECT_TOTAL, "key_login".into()))?
    }

    /// IPC key login; mirrors `Connection::connect_ipc`.
    async fn connect_key_ipc(self, credential: CredentialKey) -> Result<Client, ClientError> {
        let auth_deadline = tokio::time::Instant::now() + CONNECT_TOTAL;
        let opts = {
            let mut new_options = KeyLocalOptions::new(
                self.inner.endpoint,
                self.inner.username,
                self.kid,
                credential,
                self.pin,
                self.inner.authority,
            );
            new_options.connect_timeout = Some(DIAL_TIMEOUT);
            new_options.handshake_timeout = Some(CONNECT_TOTAL);
            new_options.request_timeout = Some(NO_SDK_DEADLINE);
            new_options
        };
        tokio::time::timeout_at(auth_deadline, on_heap(|| Client::connect_key_local(opts)))
            .await
            .map_err(|_| ClientError::HandshakeTimeout(CONNECT_TOTAL, "key_login".into()))?
    }
}

/// Hard cap for a key credential file. Files of exactly 32 bytes are raw
/// Ed25519 seeds; all other accepted file contents retain the legacy 64-hex
/// parser, including its ASCII-whitespace behavior. Longer files are refused.
const MAX_KEY_FILE_BYTES: usize = 4096;

/// A file another account can read or change is refused unread, and the
/// command that repairs it is written to `stderr`.
pub(in crate::shell) fn read_credential_file(
    path: &str,
    stderr: &mut dyn std::io::Write,
) -> Result<CredentialKey, ShellError> {
    read_credential_file_inner(path, stderr, false)
}

/// Reads an enrollment seed from a protected file; exactly 32 bytes are raw
/// seed bytes, otherwise the legacy 64-hex format is used.
pub(in crate::shell) fn read_enrollment_credential_file(
    path: &str,
    stderr: &mut dyn std::io::Write,
) -> Result<CredentialKey, ShellError> {
    read_credential_file_inner(path, stderr, true)
}

fn read_credential_file_inner(
    path: &str,
    stderr: &mut dyn std::io::Write,
    allow_raw_seed: bool,
) -> Result<CredentialKey, ShellError> {
    let file = std::fs::File::open(path).map_err(|_| ShellError::InvalidSecret)?;
    if let Some(repair) = shamir_private_dir::private_file_repair(&file, std::path::Path::new(path))
        .map_err(|_| ShellError::InvalidSecret)?
    {
        // The refusal stands whether or not the hint can be written.
        let _ = writeln!(stderr, "repair the key file with:\n{repair}");
        return Err(ShellError::KeyFileExposed);
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_KEY_FILE_BYTES + 1));
    file.take((MAX_KEY_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ShellError::InvalidSecret)?;
    if bytes.is_empty() || bytes.len() > MAX_KEY_FILE_BYTES {
        return Err(ShellError::InvalidCredential);
    }
    parse_credential(&bytes, allow_raw_seed)
}

pub(in crate::shell) fn read_credential_prompt(
    terminal: &dyn Terminal,
    stderr: &mut dyn std::io::Write,
) -> Result<CredentialKey, ShellError> {
    let bytes = crate::shell::terminal::secret::read_key_prompt_with_writer(terminal, stderr)?;
    parse_credential(&bytes, false)
}

fn parse_credential(bytes: &[u8], allow_raw_seed: bool) -> Result<CredentialKey, ShellError> {
    if allow_raw_seed {
        if let Ok(seed) = <[u8; 32]>::try_from(bytes) {
            return Ok(CredentialKey::from_seed(seed));
        }
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ShellError::InvalidCredential)?;
    CredentialKey::from_hex(text).map_err(|_| ShellError::InvalidCredential)
}

/// Map a completed-request or handshake [`ClientError`] onto the bounded
/// typed [`ShellError`] set for `ping` and the catalogue commands (and for
/// connect outcomes). Only stable, allowlisted server codes are recognised —
/// the server's message text and any other peer-supplied string are dropped,
/// never reproduced (§5 redaction; §6 typed denials).
pub(in crate::shell) fn request_error(error: ClientError) -> ShellError {
    match error {
        ClientError::Handshake {
            ref context,
            source: Some(ref source),
        } if matches!(
            source.downcast_ref::<ConnectError>(),
            Some(ConnectError::LoginRefused)
        ) && !context.starts_with("login refused after the proof") =>
        {
            ShellError::LoginRefused {
                retryable: error.is_retryable(),
            }
        }
        // The next run of the command asks for a new challenge.
        ClientError::ProofSpent(refusal) => request_error(*refusal),
        // Sent and no response within the deadline: outcome unknown (§6).
        ClientError::RequestTimeout(..) => ShellError::Timeout,
        // A bad-password proof is the one SCRAM rejection without a server
        // code in a reply. The shell treats the typed peer-close at this phase
        // as an authentication failure; other server replies keep their code.
        // A REST request left and no reply arrived: never resent.
        ClientError::RestOutcomeUnknown { .. } => ShellError::OutcomeUnknown,
        // The REST listener refused: only the status class is classified.
        ClientError::RestStatus { status: 401, .. } => ShellError::PrimaryLoginRequired,
        ClientError::RestStatus { status: 403, .. } => ShellError::Denied,
        ClientError::RestStatus { .. } => ShellError::Server,
        ClientError::Transport {
            context: "read auth_ok" | "read key login challenge" | "read key login grant",
            source: FrameError::PeerEof | FrameError::PeerClose,
        } => ShellError::Authentication,
        // Session-level invalidation after a successful connect (typed
        // server code): the authenticated session is gone; re-login.
        ClientError::PrimaryLoginRequired => ShellError::PrimaryLoginRequired,
        // Malformed private key material (64 ASCII hex digits expected);
        // the detail string is dropped, never reproduced.
        ClientError::InvalidCredential(_) | ClientError::CredentialSigner(_) => {
            ShellError::InvalidCredential
        }
        // Every shell dial pins, so this is the missing-pin refusal.
        ClientError::UnknownServer { .. } => ShellError::MissingPin,
        ClientError::InvalidPassword(_) => ShellError::PasswordPolicy,
        // This session changed the password, so the server ended it.
        ClientError::ConnectionClosed(CloseCause::PasswordChanged, _) => {
            ShellError::PrimaryLoginRequired
        }
        // A changed identity, pending rotation included: hard shell-policy
        // refusal (§3.2/§6).
        ClientError::ServerIdentityChanged(_) => ShellError::PinMismatch,
        // Native WSS upgrade rejected BEFORE SCRAM: dial_ws.rs wraps the
        // typed tungstenite error under `Handshake.source` — a connection
        // failure, not an authentication failure. Real SCRAM failures
        // carry a `ConnectError` source and fall through to the generic
        // `Handshake` arm below.
        ClientError::Handshake {
            source: Some(source),
            ..
        } if source.is::<WsError>() => ShellError::Connection,
        // SCRAM/KDF stage failure; classify by the typed source when one
        // exists (bad password surfaces the server's wire `AuthFailed`
        // wrapped here — pre-auth framing, auth_ok.rs wraps the typed
        // shamir-connect error under `Handshake.source`).
        ClientError::Handshake { source, .. } => handshake_source(source),
        // Connect-side timeouts are pre-send: connection failure (exit 2),
        // never the post-send unknown-outcome code.
        ClientError::ConnectTimeout(_) | ClientError::HandshakeTimeout(..) => {
            ShellError::Connection
        }
        // A write was sent and the connection ended: never a repeatable
        // connection failure, for a script that reads the exit code either.
        ClientError::ConnectionClosed(_, LostOutcome::Unknown) => ShellError::WriteLost,
        // Transport/TLS framing failures, typed and local.
        ClientError::Io(_)
        | ClientError::Tls { .. }
        | ClientError::Transport { .. }
        | ClientError::ConnectionClosed(..)
        | ClientError::RestNotSent { .. } => ShellError::Connection,
        // Typed replication-quarantine refusal: the SDK's response mapper
        // rewrites the server's stable `resync_required` code into this
        // variant BEFORE the shell sees it, so the `Db` code match below
        // never fires for it — classify the variant directly (the typed
        // `resync_required` outcome, exit 5).
        ClientError::ResyncRequired { .. } => ShellError::ResyncRequired,
        // A refused write with a reply that may follow earlier effects keeps
        // only its stable, known server code beside the outcome; arbitrary and
        // unknown peer strings stay redacted. `cancelled` has its own code 5.
        ClientError::Db {
            ref code,
            outcome: LostOutcome::Unknown,
            ..
        } if code != "cancelled" => {
            ShellError::OutcomeUnknownWithCode(WireFaultCode::from_label(code))
        }
        // Envelope or DB error: only the allowlisted stable codes are
        // classified; the code/message strings are never carried onward.
        ClientError::Server { code, .. } | ClientError::Db { code, .. } => server_code(&code),
        // Profile-shaped input problem (username normalisation).
        ClientError::InvalidUsername(_) => ShellError::InvalidProfile,
        // A commit whose outcome is known to be unknown, or an abort.
        ClientError::TransactionOutcome(info)
            if info.status == TransactionStatus::Indeterminate =>
        {
            ShellError::Timeout
        }
        ClientError::TransactionOutcome(_) => ShellError::TransactionAborted {
            retryable: error.is_retryable(),
        },
        // Local request-construction failures: server-side classification
        // (exit 5), no detail forwarded.
        ClientError::BeforeSending(_)
        | ClientError::Protocol(_)
        | ClientError::NotSent(_)
        | ClientError::Encode(_)
        | ClientError::Decode(_)
        | ClientError::RequestIdMismatch { .. }
        | ClientError::AsOfVisibilityTimeout { .. }
        | ClientError::AsOfFutureVersion { .. }
        | ClientError::AsOfBelowHistoryFloor { .. }
        | ClientError::AsOfReopenRequired { .. }
        | ClientError::VisibilityFutureVersion { .. }
        | ClientError::VisibilityWaitInvalid { .. }
        | ClientError::WriteCommittedVisibilityPending { .. }
        | ClientError::IdEncodingWithRefs { .. } => ShellError::Server,
        // The enum is open: a new kind must not read as a safe repeat.
        _ => ShellError::Server,
    }
}

/// Classify a handshake failure by its typed shamir-connect source. The
/// context string is dropped — only the variant decides.
fn handshake_source(source: Option<Box<dyn std::error::Error + Send + Sync>>) -> ShellError {
    let Some(source) = source else {
        return ShellError::Authentication;
    };
    match source.downcast::<ConnectError>() {
        Ok(error) => match &*error {
            // The wire authentication failure (unknown user, bad password,
            // bad proof, lockout — spec §14.1 collapse set).
            ConnectError::AuthFailed | ConnectError::LoginRefused => ShellError::Authentication,
            // Client-side server-identity/proof failures: pin-class hard
            // refusals (mismatch semantics, §3.2/§6).
            ConnectError::ServerIdentityChanged
            | ConnectError::ServerAuthFailed
            | ConnectError::ServerSignatureInvalid => ShellError::PinMismatch,
            // Server-side capacity/version conditions; the retry_after
            // values are never surfaced.
            ConnectError::RateLimited { .. } => ShellError::RateLimited,
            ConnectError::ServerBusy { .. } => ShellError::Fault(WireFaultCode::ServerBusy),
            ConnectError::UnsupportedVersion => ShellError::Unsupported,
            ConnectError::HandshakeVersionMismatch => ShellError::Unsupported,
            ConnectError::ChallengeLayout => ShellError::ChallengeLayout,
            // Every other handshake cause (KDF limits, input, storage, …)
            // stays inside the authentication/connection boundary without
            // forwarding its text.
            _ => ShellError::Authentication,
        },
        // Not a verdict on the credentials: a failed task, TLS or a reply
        // that does not decode.
        Err(_) => ShellError::Connection,
    }
}

/// Allowlisted stable server codes (§5 bounded mapping). Every code of the
/// wire table keeps its label; anything else is a generic server error, and the
/// arbitrary code string is never reproduced.
fn server_code(code: &str) -> ShellError {
    match code {
        "permission_denied" | "access_denied" => ShellError::Denied,
        // Typed P2 point-read miss (`DbResponse::Error` code `not_found`).
        "not_found" => ShellError::NotFound,
        // Unsupported-operation refusals render as the canonical numeric
        // label (FK1 §15): the SDK folds `not_supported` to
        // `unsupported_operation`.
        "not_supported" | "unsupported_operation" => ShellError::Unsupported,
        // Typed ACL-mutation refusals (§4.5/§5): each keeps its own stable
        // code and a fixed local message; the server text is never echoed.
        "invalid_owner" => ShellError::InvalidOwner,
        "hmac_mismatch" => ShellError::HmacMismatch,
        "hmac_required" => ShellError::HmacRequired,
        // The addressed database does not exist (the mutation path reports this
        // instead of a typed "not found" when the caller is an admin).
        "unknown_db" => ShellError::UnknownDb,
        // Session-level invalidation after a successful connect: the
        // authenticated session is gone; re-login required.
        "session_expired" | "session_invalidated" => ShellError::PrimaryLoginRequired,
        "rate_limited" => ShellError::RateLimited,
        // Typed bounded server conditions (§5 server-error class, exit 5,
        // each with its own stable code and fixed local message; the
        // arbitrary server text is never echoed):
        // missing table, replication quarantine, oversized result.
        "unknown_table" => ShellError::UnknownTable,
        "tx_rollback_only" => ShellError::TransactionRollbackOnly,
        "resync_required" => ShellError::ResyncRequired,
        "result_too_large" => ShellError::ResultTooLarge,
        // Read-only follower write refusal (§6 "follower behavior": the
        // stable diagnostic is surfaced, never retried or redirected).
        "read_only_replica" => ShellError::ReadOnlyReplica,
        // Online-copy and schema-migration refusals: each keeps its own
        // stable code and fixed local message; the server text is never
        // echoed.
        "backup_already_running" => ShellError::BackupAlreadyRunning,
        "backup_invalid_destination" => ShellError::BackupInvalidDestination,
        "backup_unavailable" => ShellError::BackupUnavailable,
        "backup_io_error" => ShellError::BackupIo,
        "online_backup_follower_read_only" => ShellError::OnlineBackupFollowerReadOnly,
        "online_export_already_running" => ShellError::ExportBusy,
        "export_scope_denied" => ShellError::Denied,
        // Invalid form/scope, unsupported scope, and the internal codec error
        // deliberately use the fixed generic server outcome.
        "online_export_invalid_scope"
        | "online_export_unsupported"
        | "online_export_invalid_form"
        | "internal_error" => ShellError::Server,
        "online_export_unavailable" | "online_export_not_configured" => {
            ShellError::ExportUnavailable
        }
        "online_export_not_found" => ShellError::ExportNotFound,

        "schema_migration_follower_read_only" => ShellError::SchemaMigrationFollowerReadOnly,
        "schema_migration_in_progress" => ShellError::SchemaMigrationInProgress,
        "schema_migration_in_doubt" => ShellError::SchemaMigrationInDoubt,
        "schema_migration_checksum_mismatch" => ShellError::SchemaMigrationChecksumMismatch,
        "schema_migration_gap" => ShellError::SchemaMigrationGap,
        "schema_migration_predecessor_mismatch" => ShellError::SchemaMigrationPredecessorMismatch,
        "schema_migration_durability_unavailable" => {
            ShellError::SchemaMigrationDurabilityUnavailable
        }
        "schema_migration_postcondition_failed" => ShellError::SchemaMigrationPostconditionFailed,
        "schema_migration_identity_mismatch" => ShellError::SchemaMigrationIdentityMismatch,
        "schema_migration_operation_deferred" => ShellError::SchemaMigrationOperationDeferred,
        // The VICTIM side of a cooperative cancellation: this session's own
        // batch was cancelled by another operator. Its effects may be partial,
        // so it is its own typed refusal, not a generic server failure.
        "cancelled" => ShellError::Cancelled,
        // A nesting bound refused the request: the command must be simpler.
        "nesting_too_deep" => ShellError::NestingTooDeep,
        other => WireFaultCode::from_label(other).map_or(ShellError::Server, ShellError::Fault),
    }
}

/// Decode the profile pin: exactly 64 hex digits = `SHA256(server_pub_key)`.
fn decode_pin(pin: &str) -> Option<[u8; 32]> {
    let pin = pin.trim();
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&pin[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
#[path = "tests/error_mapping.rs"]
mod error_mapping_tests;
