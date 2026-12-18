use std::sync::Arc;

use serde::de::DeserializeOwned;

use shamir_query_types::wire::preflight::ReplyDecodeError;
use thiserror::Error;

/// Maximum scanner depth for generic peer protocols.
const MAX_SCAN_DEPTH: usize = shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;

/// Big-endian `n`-byte integer starting at `skip`, or `None` on truncation.
fn be_int(bytes: &[u8], skip: usize, n: usize) -> Option<u64> {
    if bytes.len() < skip + n {
        return None;
    }
    let mut value = 0u64;
    for byte in &bytes[skip..skip + n] {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

/// Bytes consumed by the ONE leading MessagePack value in `bytes`, or `None`
/// when the bytes are malformed or truncated. Checked lengths and bounded
/// nesting; `0xc1` is never accepted. Lengths convert through `usize` so a
/// 32-bit target rejects overlong declared sizes instead of wrapping.
fn scan_value(bytes: &[u8], parent_depth: usize) -> Option<usize> {
    let marker = bytes.first().copied()?;
    let sized = |head: usize, n: usize| -> Option<usize> {
        let len = usize::try_from(be_int(bytes, head, n)?).ok()?;
        let total = head.checked_add(n)?.checked_add(len)?;
        (bytes.len() >= total).then_some(total)
    };
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => Some(1),
        0xcc | 0xd0 => bytes.get(1).map(|_| 2),
        0xcd | 0xd1 => bytes.get(2).map(|_| 3),
        0xce | 0xd2 => bytes.get(4).map(|_| 5),
        0xcf | 0xd3 => bytes.get(8).map(|_| 9),
        0xc4 => sized(1, 1),
        0xc5 => sized(1, 2),
        0xc6 => sized(1, 4),
        0xa0..=0xbf => {
            let len = usize::from(marker & 0x1f);
            bytes.get(len).map(|_| len + 1)
        }
        0xd9 => sized(1, 1),
        0xda => sized(1, 2),
        0xdb => sized(1, 4),
        0xd4..=0xd8 => {
            let body = 1usize << usize::from(marker - 0xd4);
            let total = body.checked_add(2)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc7 => {
            let len = usize::try_from(be_int(bytes, 1, 1)?).ok()?;
            let total = len.checked_add(3)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc8 => {
            let len = usize::try_from(be_int(bytes, 1, 2)?).ok()?;
            let total = len.checked_add(4)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc9 => {
            let len = usize::try_from(be_int(bytes, 1, 4)?).ok()?;
            let total = len.checked_add(6)?;
            (bytes.len() >= total).then_some(total)
        }
        0x90..=0x9f => scan_container(bytes, 1, u64::from(marker & 0x0f), parent_depth, false),
        0x80..=0x8f => scan_container(bytes, 1, u64::from(marker & 0x0f), parent_depth, true),
        0xca => bytes.get(4).map(|_| 5),
        0xcb => bytes.get(8).map(|_| 9),
        0xdc => scan_container(bytes, 3, be_int(bytes, 1, 2)?, parent_depth, false),
        0xdd => scan_container(bytes, 5, be_int(bytes, 1, 4)?, parent_depth, false),
        0xde => scan_container(bytes, 3, be_int(bytes, 1, 2)?, parent_depth, true),
        0xdf => scan_container(bytes, 5, be_int(bytes, 1, 4)?, parent_depth, true),
        0xc1 => None,
    }
}

fn scan_container(
    bytes: &[u8],
    head: usize,
    count: u64,
    parent_depth: usize,
    paired: bool,
) -> Option<usize> {
    let depth = parent_depth.checked_add(1)?;
    if depth > MAX_SCAN_DEPTH {
        return None;
    }
    scan_repeated(bytes, head, count, depth, paired)
}

/// Consume `count` values (twice as many for maps) after a `head`-byte
/// header. Each element consumes at least one byte, so the loop is bounded
/// by the input length regardless of the declared count.
fn scan_repeated(
    bytes: &[u8],
    head: usize,
    count: u64,
    depth: usize,
    paired: bool,
) -> Option<usize> {
    let mut remaining = usize::try_from(count).ok()?;
    if paired {
        remaining = remaining.checked_mul(2)?;
    }
    let mut offset = head;
    while remaining > 0 {
        offset += scan_value(&bytes[offset..], depth)?;
        remaining -= 1;
    }
    Some(offset)
}

/// Typed `WireFault` rendering (FK1 §15): the SDK renders prose locally
/// from the structured fault — no persisted server text travels. Returns
/// the stable `(code, message)` pair the public `ClientError::Db` shape
/// has always carried; the numeric code value is unchanged.
pub(crate) fn render_fault(fault: &shamir_query_types::wire::WireFault) -> (String, String) {
    let code = fault.code.label();
    let mut detail = String::new();
    if let Some(repo) = fault.repo {
        detail.push_str(&format!(" repo={repo}"));
    }
    if let Some(path) = &fault.path {
        let segments: Vec<String> = path
            .segments()
            .iter()
            .map(|id| id.get().to_string())
            .collect();
        detail.push_str(&format!(" path=[{}]", segments.join(",")));
    }
    if let Some(trace) = &fault.op_trace {
        let slots: Vec<String> = trace.iter().map(|slot| slot.0.to_string()).collect();
        detail.push_str(&format!(" ops=[{}]", slots.join(",")));
    }
    if let Some(row) = fault.row_index {
        detail.push_str(&format!(" row={row}"));
    }
    if let Some(column) = fault.column {
        detail.push_str(&format!(" column={}", column.0));
    }
    if let Some(iteration) = fault.iteration_index {
        detail.push_str(&format!(" iteration={iteration}"));
    }
    if let Some(member) = fault.grammar_member {
        detail.push_str(&format!(" member={member}"));
    }
    if let Some(limit) = fault.numeric_limit {
        detail.push_str(&format!(" limit={limit}"));
    }
    if let Some(leaves) = &fault.faults {
        detail.push_str(&format!(" leaves={}", leaves.len()));
    }
    (code.to_owned(), detail)
}

fn refuse_decode(reason: &str) -> ClientError {
    <rmp_serde::decode::Error as serde::de::Error>::custom(reason).into()
}

/// Compute the leading value's extent with [`scan_value`] for the generic
/// peer protocols served by [`decode_strict`]. The scan enforces the shared
/// physical MessagePack depth bound before recursive deserialization.
/// (Database replies use the shared `decode_db_response` entry of
/// `shamir-query-types` instead.)
fn strict_scan(bytes: &[u8]) -> Result<usize, ClientError> {
    scan_value(bytes, 0)
        .ok_or_else(|| refuse_decode("strict decode refused: malformed or truncated payload"))
}

/// Deserialize the already-validated complete `bytes` body with a borrowed
/// `rmp_serde::from_slice`; str and bin fields stay borrowed from the original
/// input rather than a decoder scratch buffer.
fn strict_decode_full<T: DeserializeOwned>(bytes: &[u8], end: usize) -> Result<T, ClientError> {
    let value = rmp_serde::from_slice(&bytes[..end])?;
    if end != bytes.len() {
        return Err(refuse_decode(&format!(
            "strict decode refused: consumed {end} of {} bytes (trailing data)",
            bytes.len()
        )));
    }
    Ok(value)
}

/// Shared strict MessagePack decode for every peer-byte surface: one value
/// is decoded and the input MUST be fully consumed, otherwise the payload
/// is refused as a typed decode error. The scanner enforces the shared raw
/// wire-depth bound before recursive deserialization; plain rmp-serde
/// `from_slice` otherwise ignores bytes after its first value.
///
/// The leading value's extent is computed by [`scan_value`] over the input
/// WITHOUT copying it; the value itself is then deserialized by
/// `rmp_serde::from_slice` over that prefix of the ORIGINAL slice, so str
/// and bin fields are borrowed, never staged in a decoder scratch buffer.
/// (The read-based `Deserializer::new` copies strings into a non-zeroizing
/// scratch, which is why the scanner exists.)
///
/// The refusal surfaces through [`ClientError::Decode`] (a synthetic
/// `rmp_serde::decode::Error` built via `serde::de::Error::custom`) so the
/// trailing-byte refusal is indistinguishable, at the typed boundary, from
/// any other malformed-payload refusal.
pub(crate) fn decode_strict<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ClientError> {
    let end = strict_scan(bytes)?;
    strict_decode_full(bytes, end)
}

pub(crate) fn reply_decode_refusal(error: ReplyDecodeError) -> ClientError {
    match error {
        ReplyDecodeError::Raw(error) => {
            refuse_decode(&format!("strict decode refused: {error}"))
        }
        ReplyDecodeError::NamedKindTag => refuse_decode(
            "strict decode refused: DbResponse `kind` tag must be a string (numeric variant index is out of contract)",
        ),
        ReplyDecodeError::NamedDecode(error) => ClientError::Decode(error),
        ReplyDecodeError::NumericDecode(error) => {
            ClientError::Decode(rmp_serde::decode::Error::Syntax(error.to_string()))
        }
    }
}

/// All errors surfaced by the SDK.
#[derive(Debug, Error)]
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

    /// Server replied with an envelope-level error. The envelope carries a
    /// single string which IS the spec §14 code (e.g. `session_expired`,
    /// `session_invalidated`, `rate_limited`) — there is no separate
    /// message field to surface.
    #[error("server error [{code}]")]
    Server { code: String },

    /// Server returned a typed `DbResponse::Error`.
    #[error("db error [{code}]: {message}")]
    Db { code: String, message: String },

    #[error("server identity rotation pending: transition until {transition_until_ns}")]
    IdentityRotationPending {
        previous_pin: [u8; 32],
        new_pin: [u8; 32],
        transition_until_ns: u64,
    },

    #[error("transaction not known committed: {0:?}")]
    TransactionOutcome(Box<shamir_query_types::batch::TransactionInfo>),

    #[error("{message}")]
    AsOfVisibilityTimeout {
        code: String,
        message: String,
        requested: u64,
        visible_through: u64,
        blocking_version: u64,
    },
    // These wire errors carry only code/message, not structured positions.
    #[error("as_of_future_version: {message}")]
    AsOfFutureVersion { message: String },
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
    ConnectionClosed(CloseCause),

    /// The TCP connection to the server did not complete within the
    /// configured `ConnectOptions::connect_timeout` budget.
    #[error("connect timed out after {0:?}")]
    ConnectTimeout(std::time::Duration),

    /// A request was sent but no response arrived within the configured
    /// `ConnectOptions::request_timeout` budget.
    #[error("request timed out after {0:?}")]
    RequestTimeout(std::time::Duration),

    /// The handshake (or its DNS stage) did not complete within the
    /// configured `ConnectOptions::handshake_timeout` budget. The phase
    /// string is the stage the handshake was actually in when the deadline
    /// elapsed (`dns`, `tcp`, `tls`, `scram`, `kdf`) — never guessed.
    #[error("handshake timed out after {0:?} (phase: {1})")]
    HandshakeTimeout(std::time::Duration, std::sync::Arc<str>),

    /// HTTP-level failure of the token REST client (status table). `code` is
    /// set only when it matches `[a-z][a-z0-9_]{0,63}`. Display never contains
    /// a body or headers.
    #[error("http: status {status}{}", http_code_suffix(.code))]
    Http {
        status: u16,
        code: Option<String>,
        retry_after: Option<std::time::Duration>,
    },

    #[error("invalid api token")]
    InvalidToken,
}

fn http_code_suffix(code: &Option<String>) -> String {
    match code {
        Some(c) => format!(" (code {c})"),
        None => String::new(),
    }
}

/// Why the connection reached its terminal closed state. Shared by every
/// waiter and registry after shutdown; the first cause recorded wins.
#[non_exhaustive]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloseCause {
    /// Server closed its write side / peer EOF.
    PeerEof,
    /// Read error from the transport (formatted `std::io::Error`).
    Io(Arc<str>),
    /// An invalid post-handshake frame was received.
    Protocol(Arc<str>),
    /// The connection cannot allocate another unique request id.
    RequestIdExhausted,
    /// Explicit [`Client::close()`](crate::Client::close).
    LocalClose,
    /// The [`Client`](crate::Client) was dropped without an explicit close.
    ClientDropped,
    /// The background reader task was aborted/cancelled before its loop ran
    /// to completion.
    ReaderCancelled,
    /// The server sent a WebSocket Close frame with a code. Codes: 4003 no
    /// pong, 4010 sid mismatch, 4011 token revoked, 4012 token/session
    /// expired, 1013 server busy, 1000 normal.
    PeerClosed {
        /// WebSocket close code.
        code: u16,
        /// Sanitised close reason.
        reason: Arc<str>,
    },
}

impl std::fmt::Display for CloseCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloseCause::PeerEof => write!(f, "peer eof"),
            CloseCause::Io(e) => write!(f, "io: {e}"),
            CloseCause::Protocol(e) => write!(f, "protocol: {e}"),
            CloseCause::RequestIdExhausted => write!(f, "request id exhausted"),
            CloseCause::LocalClose => write!(f, "local close"),
            CloseCause::ClientDropped => write!(f, "client dropped"),
            CloseCause::ReaderCancelled => write!(f, "reader cancelled"),
            CloseCause::PeerClosed { code, reason } => {
                write!(f, "peer closed: {code} {reason}")
            }
        }
    }
}

impl From<rustls::Error> for ClientError {
    fn from(e: rustls::Error) -> Self {
        ClientError::Tls {
            context: "rustls",
            source: Box::new(e),
        }
    }
}

impl ClientError {
    /// TLS failure with a typed source (rustls, pki-types, config build).
    pub(crate) fn tls(
        context: &'static str,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        ClientError::Tls {
            context,
            source: source.into(),
        }
    }

    /// Wire send/read failure; the typed `std::io::Error` source survives.
    pub(crate) fn transport(
        context: &'static str,
        source: shamir_transport_tcp::framing::FrameError,
    ) -> Self {
        ClientError::Transport { context, source }
    }

    /// Handshake failure carrying no typed source (plain diagnostic).
    pub(crate) fn handshake(context: impl Into<String>) -> Self {
        ClientError::Handshake {
            context: context.into(),
            source: None,
        }
    }

    /// Handshake failure carrying a typed source (SCRAM `model::Error`,
    /// tokio `JoinError`, …); the source joins the error chain.
    pub(crate) fn handshake_with(
        context: impl Into<String>,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        let source = source.into();
        let detail = source.to_string();
        let context = context.into();
        let context = if context == detail {
            context
        } else {
            format!("{context}: {detail}")
        };
        ClientError::Handshake {
            context,
            source: Some(source),
        }
    }
}

/// Map a [`shamir_query_builder::batch::BuildError`] into a [`ClientError`] — the
/// single conversion used by every call site that turns a builder `Batch`
/// into a sent request via `try_build` (batch validation must surface, never
/// silently drop deferred registration errors).
pub(crate) fn client_batch_error(e: shamir_query_builder::batch::BuildError) -> ClientError {
    ClientError::Protocol(format!("batch validation: {e}"))
}
