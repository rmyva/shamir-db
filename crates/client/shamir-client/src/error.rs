use std::fmt::Write as _;
use std::sync::Arc;

use serde::de::DeserializeOwned;

use shamir_query_types::wire::preflight::ReplyDecodeError;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use thiserror::Error;

use crate::LostOutcome;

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

/// One-line prose meaning of each stable fault code. The client-side
/// rendering never relies on server text, so every code names itself in
/// words here; the message is NEVER empty even when no structured member
/// is present.
fn code_words(code: WireFaultCode) -> &'static str {
    match code {
        WireFaultCode::InvalidRequest => "the request was refused as invalid",
        WireFaultCode::UnknownFieldId => "the request named a field id this database does not know",
        WireFaultCode::DictionaryMismatch => "the wire dictionary does not match the server's",
        WireFaultCode::AccessDenied => "the caller is not allowed to perform this operation",
        WireFaultCode::InternerQuotaExceeded => "the interner quota was exceeded",
        WireFaultCode::BadSlot => "an operation slot is malformed or out of range",
        WireFaultCode::Validation => "a limit, timeout or validation rule refused the request",
        WireFaultCode::UniqueViolation => "a uniqueness constraint was violated",
        WireFaultCode::FkViolation => "a foreign-key constraint was violated",
        WireFaultCode::UnsupportedOperation => "the requested operation is not supported here",
        WireFaultCode::Internal => "an internal server error occurred",
        WireFaultCode::ConflictingBinding => "a parameter binding conflicts with another",
        WireFaultCode::MissingBinding => "a required parameter binding is missing",
        WireFaultCode::AmbiguousOutput => "an output name is ambiguous",
        WireFaultCode::WalDurability => "the write-ahead log could not confirm durability",
        WireFaultCode::TxConflict => "the transaction conflicted with concurrent work",
        WireFaultCode::VersionConflict => "an optimistic version check conflicted",
        WireFaultCode::WalRequiresReopen => "the repository must be reopened after a WAL event",
        WireFaultCode::WalOutcomeUnknown => "the commit outcome is unknown; reopen to resolve",
        WireFaultCode::WalRetentionExceeded => "the WAL retention limit was exceeded",
        WireFaultCode::CommitAdmissionRefused => "the commit was refused by admission control",
        WireFaultCode::Cancelled => "the operation was cancelled",
        WireFaultCode::MigrationFrozen => "the table is frozen by a schema migration",
        WireFaultCode::CallInTxNotSupported => "this call is not supported inside a transaction",
        WireFaultCode::UnboundParam => "a parameter was used without a bound value",
        WireFaultCode::TxExpired => "the transaction expired",
        WireFaultCode::SkipAborted => "a conditional skip aborted the operation",
        WireFaultCode::AsOfFutureVersion => {
            "the requested as-of version is ahead of the repository's history"
        }
        WireFaultCode::AsOfReopenRequired => "the as-of read requires reopening the repository",
        WireFaultCode::VisibilityFutureVersion => {
            "the visibility target version is ahead of the commit history"
        }
        WireFaultCode::VisibilityWaitInvalid => "the visibility wait request was invalid",
        WireFaultCode::WriteCommittedVisibilityPending => {
            "the write committed; visibility is still pending and the write must never be resent"
        }
        WireFaultCode::ResyncRequired => "the repository is quarantined and requires a resync",
        WireFaultCode::AsOfVisibilityTimeout => "the bounded as-of visibility wait timed out",
        WireFaultCode::CursorExpired => "the pagination cursor expired",
        WireFaultCode::CursorLimitExceeded => "the cursor limit was exceeded",
        WireFaultCode::CursorPageTooLarge => "the requested page exceeds the cursor page limit",
        WireFaultCode::CursorTemporalNotSupported => {
            "temporal (as-of) cursors are not supported here"
        }
        WireFaultCode::UnknownDb => {
            "the selected database was not found; correct or refresh the database selection"
        }
        WireFaultCode::UnknownRepo => {
            "the selected repository was not found; correct or refresh the repository selection"
        }
        WireFaultCode::UnknownTable => {
            "the table was not found; refresh schema metadata or correct the table"
        }
        WireFaultCode::CursorNotFound => {
            "the cursor handle was not found; discard it and recreate the query if appropriate"
        }
        WireFaultCode::NotFound => {
            "the requested object was not found; refresh the relevant admin object or operation handle"
        }
        WireFaultCode::AlreadyExists => {
            "the object already exists; inspect it or use the supported idempotent form"
        }
        WireFaultCode::StillReferenced => {
            "the object is still referenced; remove dependencies or explicitly request permitted cascading"
        }
        WireFaultCode::OnlineExportNotFound => {
            "the online export job was not found; discard the stale export handle"
        }
        WireFaultCode::OnlineExportUnavailable => {
            "online export is unavailable; check server configuration, transport or feature availability"
        }
        WireFaultCode::OnlineExportAlreadyRunning => {
            "an online export job is already running; inspect or wait for the existing job"
        }
        WireFaultCode::OnlineExportScopeUnavailable => {
            "the export scope is temporarily unavailable; refresh the scope or retry later with bounded backoff"
        }
        WireFaultCode::BackupAlreadyRunning => {
            "a backup is already running; inspect or wait for the existing backup"
        }
        WireFaultCode::BackupUnavailable => {
            "backup is unavailable; check backup configuration or node capability"
        }
        WireFaultCode::MigrationRestartRequired => {
            "the migration requires a restart through the supported recovery procedure"
        }
        WireFaultCode::MigrationStateChanged => {
            "the migration state changed; refresh migration state before deciding the next action"
        }
        WireFaultCode::MigrationResidualLag => {
            "migration shadow lag remains; retry the migration commit after catch-up"
        }
        WireFaultCode::ReplicationDestinationBound => {
            "the replication destination is bound; resolve the replication binding before lifecycle changes"
        }
        WireFaultCode::ReplicationDestinationQuarantined => {
            "the replication destination is quarantined; perform the required quarantine recovery"
        }
        WireFaultCode::PendingCreationBarrier => {
            "the subscription has an unfinished creation barrier; complete or remove the unfinished creation"
        }
        WireFaultCode::IndexDrainInProgress => {
            "an index lifecycle transition is draining; wait for it before retrying"
        }
        WireFaultCode::ServerShuttingDown => {
            "the server is shutting down; reconnect or select another server and reconcile writes before replay"
        }
        WireFaultCode::ResultTooLarge => {
            "the result is too large; reduce the result size, projection or page size"
        }
        WireFaultCode::SchemaMigrationInProgress => {
            "a schema migration is in progress; retry after it completes"
        }
        WireFaultCode::SchemaMigrationInDoubt => {
            "a schema migration is unresolved; read status and recover it"
        }
        WireFaultCode::SchemaMigrationChecksumMismatch => {
            "a migration body differs from the recorded one"
        }
        WireFaultCode::SchemaMigrationGap => {
            "the migration ordinals are not contiguous with the journal"
        }
        WireFaultCode::SchemaMigrationPredecessorMismatch => {
            "the expected predecessor is not the journal head; read status"
        }
        WireFaultCode::SchemaMigrationFollowerReadOnly => {
            "a follower refuses schema migrations; use the primary"
        }
        WireFaultCode::SchemaMigrationDurabilityUnavailable => {
            "the migration journal could not be read or made durable"
        }
        WireFaultCode::SchemaMigrationPostconditionFailed => {
            "a migration operation failed its postcondition"
        }
        WireFaultCode::SchemaMigrationIdentityMismatch => {
            "the migration targets a different database identity"
        }
        WireFaultCode::SchemaMigrationOperationDeferred => {
            "the migration operation is deferred by this server"
        }
        WireFaultCode::ServerBusy => {
            "the server is busy and refused this operation; retry after a backoff"
        }
        WireFaultCode::UserExists => "a user with this name already exists",
        WireFaultCode::TxNotFound => {
            "the transaction handle is not open; begin a new transaction"
        }
        WireFaultCode::TxTooLarge => {
            "the transaction exceeded its staged size cap and was rolled back"
        }
        WireFaultCode::TxHandleConflict => {
            "the new transaction handle collided; begin again"
        }
        WireFaultCode::Timeout => {
            "the execution time budget was exceeded"
        }
        WireFaultCode::LockTimeout => {
            "locks were not acquired within the timeout"
        }
        WireFaultCode::ReadOnlyReplica => {
            "this node is a read-only replica; write on the leader"
        }
        WireFaultCode::OnlineBackupFollowerReadOnly => {
            "a follower refuses online backup start and cancel; use the leader"
        }
        WireFaultCode::PermissionDenied => {
            "the session lacks the privilege this operation requires"
        }
        WireFaultCode::HmacRequired => {
            "the destructive operation carries no HMAC tag"
        }
        WireFaultCode::HmacMismatch => {
            "the HMAC tag does not match the request"
        }
        WireFaultCode::InvalidOwner => {
            "the named owner or group is not acceptable"
        }
        WireFaultCode::BackupInvalidDestination => {
            "the server refused the backup destination"
        }
        WireFaultCode::BackupIoError => {
            "the backup failed on an I/O error on the server"
        }
        WireFaultCode::NestingTooDeep => {
            "the request is nested past a server limit; simplify it"
        }
        WireFaultCode::MissingRequired => {
            "a required field is missing"
        }
        WireFaultCode::TypeMismatch => {
            "a field has the wrong type"
        }
        WireFaultCode::OutOfRange => {
            "a number is outside the allowed range"
        }
        WireFaultCode::NotInEnum => {
            "a value is not one of the allowed values"
        }
        WireFaultCode::WrongLength => {
            "a value does not have the required length"
        }
        WireFaultCode::TooShort => {
            "a value is shorter than allowed"
        }
        WireFaultCode::TooLong => {
            "a value is longer than allowed"
        }
        WireFaultCode::NullNotAllowed => {
            "a field does not accept null"
        }
        WireFaultCode::BadFormat => {
            "a value does not have the required format"
        }
        WireFaultCode::CompareViolation => {
            "a comparison between fields of the record does not hold"
        }
        WireFaultCode::FkRequiresIndex => {
            "the referenced field needs an index before a foreign key can use it"
        }
        WireFaultCode::UniqueRequiresIndex => {
            "the field needs an index before it can be declared unique"
        }
        WireFaultCode::RenameIndexFailed => {
            "the index could not be renamed"
        }
        WireFaultCode::CrossFamilyCollision => {
            "the index name exists in several index families; drop it first"
        }
        WireFaultCode::RepositoryReplaced => {
            "the repository was replaced while the batch was running"
        }
        WireFaultCode::GatewayOpDisallowed => {
            "a function may not run this operation"
        }
        WireFaultCode::InvalidUsername => {
            "the username is not acceptable"
        }
        WireFaultCode::TxAlreadyOpen => {
            "the session already has an open transaction"
        }
        WireFaultCode::TxWrongDb => {
            "the transaction belongs to another database"
        }
        WireFaultCode::TxWrongRepo => {
            "the transaction belongs to another repository"
        }
        WireFaultCode::UnknownRepoScope => {
            "field ids were sent for a repository without its scope"
        }
        WireFaultCode::BufferConfigNoEffect => {
            "the buffer configuration would have no effect"
        }
        WireFaultCode::CursorIdConflict => {
            "the cursor id is already in use"
        }
        WireFaultCode::UnsupportedQueryVersion => {
            "the server does not support this query language version"
        }
        WireFaultCode::TransactionAborted => {
            "the transaction was aborted"
        }
        WireFaultCode::TxRollbackOnly => "roll back the transaction and start again",
    }
}

/// The member-9 bound in a `ClientError::Db` message (`... limit=<n>`), for a
/// binding that re-encodes the rendered error as a typed fault.
pub fn rendered_limit(message: &str) -> Option<u64> {
    let (_, rest) = message.rsplit_once(" limit=")?;
    rest.split(' ').next()?.parse().ok()
}

/// `code path=[id,…]` of one nested fault.
fn leaf_summary(fault: &shamir_query_types::wire::WireFault) -> String {
    let mut summary = fault.code.label().to_owned();
    if let Some(path) = &fault.path {
        let segments: Vec<String> = path
            .segments()
            .iter()
            .map(|id| id.get().to_string())
            .collect();
        summary.push_str(&format!(" path=[{}]", segments.join(",")));
    }
    summary
}

/// The fault of a reply when it says more than its code: a field path, nested
/// faults or the refused operation.
pub(crate) fn detailed_fault(fault: Box<WireFault>) -> Option<Box<WireFault>> {
    (fault.path.is_some() || fault.faults.is_some() || fault.op_trace.is_some()).then_some(fault)
}

/// Typed `WireFault` rendering (FK1 §15): the SDK renders prose locally
/// from the structured fault — no persisted server text travels. Returns
/// the stable `(code, message)` pair the public `ClientError::Db` shape
/// has always carried; the numeric code value is unchanged. The message
/// names the code and every present member; it is never empty.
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
        let leaves: Vec<String> = leaves.iter().map(leaf_summary).collect();
        detail.push_str(&format!(" leaves=[{}]", leaves.join("; ")));
    }
    let message = format!("{} ({}){}", code_words(fault.code), code, detail);
    (code.to_owned(), message)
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
        ReplyDecodeError::Raw(error) => refuse_decode(&format!("strict decode refused: {error}")),
        error @ ReplyDecodeError::NotNumeric => refuse_decode(&error.to_string()),
        ReplyDecodeError::NumericDecode(error) => {
            ClientError::Decode(rmp_serde::decode::Error::Syntax(error.to_string()))
        }
    }
}

/// Lowercase hex of a server pin.
fn pin_hex(pin: &[u8; 32]) -> String {
    pin.iter().fold(String::with_capacity(64), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// A signed rotation of the server identity key, verified against the pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRotation {
    pub previous_pin: [u8; 32],
    pub new_pin: [u8; 32],
    /// End of the overlap window, unix nanoseconds.
    pub transition_until_ns: u64,
}

/// What failed about the server's identity, with the names every SDK reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityFailure {
    /// The server's key is not the pinned one.
    PinMismatch,
    /// The server did not prove the key it presented.
    IdentitySigInvalid,
}

impl IdentityFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PinMismatch => "pin_mismatch",
            Self::IdentitySigInvalid => "identity_sig_invalid",
        }
    }
}

/// Why [`ClientError::ServerIdentityChanged`] was raised.
#[derive(Debug, Error)]
#[error("handshake: {context}")]
pub struct ServerIdentityChange {
    /// Failure description, naming the handshake step.
    pub context: String,
    pub reason: IdentityFailure,
    /// `SHA256(server_pub_key)` the server presented, where the step knows it.
    pub presented_pin: Option<[u8; 32]>,
    /// The server's signed rotation away from the pinned key, when there is
    /// one. It is never accepted by itself: confirm `new_pin` out of band,
    /// then pass it as `trusted_pin`.
    pub rotation: Option<PendingRotation>,
    /// `ServerIdentityChanged` or `ServerSignatureInvalid`.
    #[source]
    pub cause: shamir_connect::Error,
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
    Server { code: String, outcome: LostOutcome },

    /// Server returned a typed `DbResponse::Error`. `fault` is kept when it
    /// says more than the code; [`ClientError::field_faults`] reads it.
    /// `outcome` is what the refused request can have applied.
    #[error("db error [{code}]: {message}")]
    Db {
        code: String,
        message: String,
        fault: Option<Box<WireFault>>,
        outcome: LostOutcome,
    },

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

    /// The TCP connection to the server did not complete within the
    /// configured `ConnectOptions::connect_timeout` budget.
    #[error("connect timed out after {0:?}")]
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
    /// The request sequence claimer overflowed its allocated space.
    SequenceExhausted,
    /// [`Client::change_password`](crate::Client::change_password) succeeded:
    /// the server ended every session of the account.
    PasswordChanged,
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
            CloseCause::SequenceExhausted => write!(f, "sequence exhausted"),
            CloseCause::PasswordChanged => write!(
                f,
                "password changed: the server ended every session of this account; \
                 log in with the new password"
            ),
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
    /// tokio `JoinError`, …); the source joins the error chain. A server
    /// identity failure is [`ClientError::ServerIdentityChanged`].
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
        match source.downcast::<shamir_connect::Error>() {
            Ok(cause)
                if matches!(
                    *cause,
                    shamir_connect::Error::ServerIdentityChanged
                        | shamir_connect::Error::ServerSignatureInvalid
                ) =>
            {
                let reason = if matches!(*cause, shamir_connect::Error::ServerSignatureInvalid) {
                    IdentityFailure::IdentitySigInvalid
                } else {
                    IdentityFailure::PinMismatch
                };
                Self::ServerIdentityChanged(Box::new(ServerIdentityChange {
                    context,
                    reason,
                    presented_pin: None,
                    rotation: None,
                    cause: *cause,
                }))
            }
            Ok(cause) => ClientError::Handshake {
                context,
                source: Some(cause),
            },
            Err(source) => ClientError::Handshake {
                context,
                source: Some(source),
            },
        }
    }

    /// Record the key an identity failure was raised about.
    pub(crate) fn presenting(mut self, server_pin: [u8; 32]) -> Self {
        if let Self::ServerIdentityChanged(change) = &mut self {
            change.presented_pin = Some(server_pin);
        }
        self
    }

    /// Name the failure where the step knows better than its cause does.
    pub(crate) fn failed_as(mut self, reason: IdentityFailure) -> Self {
        if let Self::ServerIdentityChanged(change) = &mut self {
            change.reason = reason;
        }
        self
    }

    /// The pinned key was rotated: the server proved `rotation` and the caller
    /// decides.
    pub(crate) fn rotation_pending(rotation: PendingRotation) -> Self {
        Self::ServerIdentityChanged(Box::new(ServerIdentityChange {
            context: format!(
                "server identity rotation pending: transition until {}",
                rotation.transition_until_ns
            ),
            reason: IdentityFailure::PinMismatch,
            presented_pin: Some(rotation.new_pin),
            rotation: Some(rotation),
            cause: shamir_connect::Error::ServerIdentityChanged,
        }))
    }
}

/// Map a [`shamir_query_builder::batch::BuildError`] into a [`ClientError`] — the
/// single conversion used by every call site that turns a builder `Batch`
/// into a sent request via `try_build` (batch validation must surface, never
/// silently drop deferred registration errors).
pub(crate) fn client_batch_error(e: shamir_query_builder::batch::BuildError) -> ClientError {
    ClientError::Protocol(format!("batch validation: {e}"))
}
