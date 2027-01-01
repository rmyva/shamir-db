//! [`ClientError`] and what a caller asks of it.

use std::fmt::Write as _;

use shamir_query_types::wire::{WireFault, WireFaultCode};
use thiserror::Error;

use super::{CloseCause, ServerIdentityChange};
use crate::LostOutcome;

/// Lowercase hex of a server pin.
fn pin_hex(pin: &[u8; 32]) -> String {
    pin.iter().fold(String::with_capacity(64), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The server's announced query-version slot rendered for the message:
/// the `[min,max]` range, or the fact that none was announced. Takes the
/// `&Option<u8>` bindings the `#[error(...)]` match arms hold.
fn server_slot(min: &Option<u8>, max: &Option<u8>) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!("[{min},{max}]"),
        _ => "no query-version range".to_owned(),
    }
}

/// All errors surfaced by the SDK.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ClientError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("tls: {context}: {source}")]
    Tls {
        /// What failed (`client config`, `server name`, `rustls`).
        context: &'static str,
        /// Typed TLS-layer source (rustls / pki-types / config error).
        /// `Box<dyn Error>` is the sanctioned boundary last resort here: the
        /// client boundary aggregates TLS sources of several distinct
        /// concrete types (rustls::Error, InvalidDnsNameError,
        /// TlsConfigError), none of which this crate owns.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error("transport: {context}: {source}")]
    Transport {
        /// Wire phase that failed (`send auth_init`, `read challenge`, …).
        context: &'static str,
        /// The real framing/IO failure (`FrameError::Io` wraps the typed
        /// `std::io::Error` one hop further down the chain).
        #[source]
        source: shamir_transport_tcp::framing::FrameError,
    },

    #[error("handshake: {context}")]
    Handshake {
        /// Failure description (SCRAM stage, exporter availability, …).
        context: String,
        /// Typed SCRAM/KDF source when one exists (`model::Error`,
        /// `JoinError`). `Box<dyn Error>` is the sanctioned boundary last
        /// resort: the handshake mixes sources of unrelated concrete types
        /// (shamir-connect `model::Error`, tokio `JoinError`) that this
        /// crate does not own.
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// Server replied but the response shape is not what we expected
    /// (e.g. `Pong` for an `Execute`, or msgpack decode failed).
    #[error("protocol: {0}")]
    Protocol(String),

    /// The client did not send the caller's request: it cannot be built, or a
    /// local validation step refused it. A prerequisite request may already
    /// have been sent.
    #[error("not sent: {0}")]
    NotSent(String),

    /// The caller's request was not sent because a prerequisite failed. The
    /// server may have replied to the prerequisite, and the source keeps that
    /// typed error and error chain intact.
    #[error("not sent: {0}")]
    BeforeSending(#[source] Box<ClientError>),

    /// Refreshing a dictionary after the server refused the caller's request
    /// failed. Keep the typed refresh failure and its source chain intact.
    #[error("dictionary refresh failed after refusal: {0}")]
    RefreshFailed(#[source] Box<ClientError>),

    /// The server replied but did not establish the named subscription.
    #[error("named subscription unavailable for op slot {slot}")]
    NamedSubscriptionUnavailable { slot: u64 },

    /// Server replied with an envelope-level error. The envelope carries a
    /// single string which IS the spec §14 code (e.g. `session_expired`,
    /// `session_invalidated`, `rate_limited`) — there is no separate
    /// message field to surface.
    #[error("server error [{code}]")]
    Server { code: String, outcome: LostOutcome },

    /// Server returned a typed `DbResponse::Error`; `fault` is kept when it says
    /// more than the code. `outcome` is what the refused request can have applied.
    #[error("db error [{code}]: {message}")]
    Db {
        code: String,
        message: String,
        fault: Option<Box<WireFault>>,
        outcome: LostOutcome,
    },

    /// A refusal that would pass, of a request whose one-time proof or
    /// challenge it used up: the same request can not be sent again. The
    /// source is the server's refusal.
    #[error("the one-time proof of the request is used up: {0}")]
    ProofSpent(#[source] Box<ClientError>),

    /// The server is not the pinned one: its key differs, or its proof of the
    /// key did not verify. A verified signed rotation rides on the error and is
    /// not a separate outcome.
    #[error(transparent)]
    ServerIdentityChanged(Box<ServerIdentityChange>),

    #[error("transaction not known committed: {0:?}")]
    TransactionOutcome(Box<shamir_query_types::batch::TransactionInfo>),

    #[error("{message}")]
    AsOfVisibilityTimeout {
        code: String,
        message: String,
        requested: u64,
        visible_through: u64,
        blocking_version: u64,
        outcome: LostOutcome,
    },
    // These wire errors carry only code/message, not structured positions.
    #[error("as_of_future_version: {message}")]
    AsOfFutureVersion { message: String },
    #[error("as_of_below_history_floor: {message}")]
    AsOfBelowHistoryFloor { message: String },
    #[error("as_of_reopen_required: {message}")]
    AsOfReopenRequired { message: String },
    #[error("resync_required: {message}")]
    ResyncRequired { message: String },
    #[error("visibility_future_version: {message}")]
    VisibilityFutureVersion { message: String },
    #[error("visibility_wait_invalid: {message}")]
    VisibilityWaitInvalid { message: String },
    #[error("write committed; never resend: {message}")]
    WriteCommittedVisibilityPending { message: String },

    #[error("primary login required")]
    PrimaryLoginRequired,

    /// No `trusted_pin` and no `accept_new_host`: the login stopped after the
    /// verified challenge, before anything derived from the password was sent.
    /// Show `presented_pin` and retry with it as `trusted_pin`.
    #[error(
        "unknown server: no trusted_pin and accept_new_host is not set (presented pin {})",
        pin_hex(.presented_pin)
    )]
    UnknownServer {
        /// `SHA256(server_pub_key)` the server presented.
        presented_pin: [u8; 32],
    },

    /// The server's announced query-language range and the range this client
    /// supports do not overlap — or the server announced no range at all.
    /// Raised during the handshake, before any request was sent.
    #[error(
        "query protocol versions incompatible: client supports [{client_min},{client_max}], server announced {}",
        server_slot(.server_min, .server_max)
    )]
    QueryVersionIncompatible {
        /// Lowest query-language version this client supports.
        client_min: u8,
        /// Highest query-language version this client supports.
        client_max: u8,
        /// Lowest version the server announced (`None` when it announced
        /// no range).
        server_min: Option<u8>,
        /// Highest version the server announced (`None` when it announced
        /// no range).
        server_max: Option<u8>,
    },

    /// The new password does not meet the password policy; nothing was sent.
    #[error("new password refused: {0}")]
    InvalidPassword(&'static str),

    #[error("invalid credential key: {0}")]
    InvalidCredential(&'static str),
    #[error("credential signer failed: {0}")]
    CredentialSigner(#[source] crate::SignerError),

    /// Reserved for compatibility; this variant is not currently emitted.
    /// Its fields describe the sent and received request IDs.
    #[error("request_id mismatch: sent {sent:?}, got {got:?}")]
    RequestIdMismatch { sent: Option<u32>, got: Option<u32> },

    /// The caller explicitly set `result_encoding = Id` on a batch carrying
    /// `$query` / `$param` refs (or a sub-batch). Under Id encoding the
    /// referenced intermediate becomes an opaque `QueryRecord::IdBytes`
    /// whose `as_value()` is `Null`, so ref path-resolution silently
    /// resolves to `Null` instead of the earlier alias's result. The
    /// request is rejected before it is sent.
    #[error("result_encoding=Id on ref-bearing batch (alias '{alias}'): the referenced intermediate would become an opaque IdBytes whose as_value() is Null")]
    IdEncodingWithRefs {
        /// Alias of the FIRST ref-bearing query in the batch.
        alias: String,
    },

    #[error("encode: {0}")]
    Encode(#[from] rmp_serde::encode::Error),

    #[error("decode: {0}")]
    Decode(#[from] rmp_serde::decode::Error),

    /// Username failed normalisation (NFC + UsernameCaseMapped).
    #[error("invalid username: {0}")]
    InvalidUsername(String),

    /// The connection was closed (EOF, I/O error, explicit `close()`, client
    /// drop, or reader-task cancellation) before the response arrived. The
    /// first cause observed by [`CloseCause`]-producing shutdown wins.
    #[error("connection closed ({0})")]
    ConnectionClosed(CloseCause, LostOutcome),

    /// The connection to the server (TCP, IPC or the QUIC handshake) did not
    /// complete within the configured `ConnectOptions::connect_timeout`
    /// budget.
    #[error(
        "connect timed out after {0:?}: no answer from the server \
         (over QUIC, check that its UDP port is reachable)"
    )]
    ConnectTimeout(std::time::Duration),

    /// A request was sent but no response arrived within the configured
    /// `ConnectOptions::request_timeout` budget.
    #[error("request timed out after {0:?}")]
    RequestTimeout(std::time::Duration, LostOutcome),

    /// The handshake (or its DNS stage) did not complete within the
    /// configured `ConnectOptions::handshake_timeout` budget. The phase
    /// string is the stage the handshake was actually in when the deadline
    /// elapsed (`dns`, `tcp`, `tls`, `scram`, `kdf`) — never guessed.
    #[error("handshake timed out after {0:?} (phase: {1})")]
    HandshakeTimeout(std::time::Duration, std::sync::Arc<str>),

    /// The REST listener refused a request with this HTTP status; `outcome`
    /// says whether a write may still have been applied.
    #[error("rest request refused: HTTP {status}")]
    RestStatus { status: u16, outcome: LostOutcome },

    /// The REST request was sent and no usable reply arrived. A write may
    /// have been applied (`outcome`): never resend it.
    #[error("rest outcome unknown: {detail}")]
    RestOutcomeUnknown {
        detail: String,
        outcome: LostOutcome,
    },

    /// The REST listener could not be reached: nothing was sent.
    #[error("rest request not sent: {detail}")]
    RestNotSent { detail: String },
}

impl ClientError {
    /// The refusals of a refused write, each with its code and field path (ids
    /// of the dictionary of the repo at scope slot `repo`): the nested faults,
    /// or the one fault that names a field. Empty otherwise.
    pub fn field_faults(&self) -> &[WireFault] {
        let fault = match self {
            ClientError::Db { fault, .. } => fault.as_deref(),
            ClientError::TransactionOutcome(info) => info.reason.as_ref(),
            _ => None,
        };
        match fault {
            Some(WireFault {
                faults: Some(leaves),
                ..
            }) => leaves,
            Some(fault) if fault.path.is_some() => std::slice::from_ref(fault),
            _ => &[],
        }
    }

    /// Typed abort reason carried by a non-committed transactional outcome.
    ///
    /// The client renders other `WireFault` codes locally (`render_fault`);
    /// a transaction outcome keeps its closed numeric reason on
    /// [`shamir_query_types::batch::TransactionInfo`] and exposes it here.
    pub fn abort_reason(&self) -> Option<shamir_query_types::batch::TransactionAbortReason> {
        match self {
            ClientError::TransactionOutcome(info) => info.abort_reason(),
            _ => None,
        }
    }

    /// Stable numeric abort code carried by a non-committed transactional outcome.
    pub fn abort_reason_code(&self) -> Option<WireFaultCode> {
        self.abort_reason().map(|reason| reason.code())
    }

    /// An optimistic-concurrency refusal: read the record again, then write
    /// with its new `expected_version`.
    pub fn is_version_conflict(&self) -> bool {
        matches!(self.fault_code(), Some(WireFaultCode::VersionConflict))
    }

    /// A cursor handle that is not found or expired: discard it.
    pub fn is_cursor_handle_lost(&self) -> bool {
        matches!(
            self.fault_code(),
            Some(WireFaultCode::CursorNotFound | WireFaultCode::CursorExpired)
        )
    }

    /// The code of the server's refusal, or of the abort it gave.
    fn fault_code(&self) -> Option<WireFaultCode> {
        match self {
            ClientError::Db { code, .. } => WireFaultCode::from_label(code),
            _ => self.abort_reason_code(),
        }
    }
}
