//! `read_audit`: records of the server's audit log.

use serde::{Deserialize, Serialize};

/// `read_audit` request: one page of the audit log. A filter that is absent
/// lets every record pass, a text has to be equal; the filters are not part of
/// a continuation and are sent again with it. The server writes a record about
/// the request itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAuditReq {
    /// Earliest time, inclusive, in nanoseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_time_ns: Option<u64>,
    /// Latest time, inclusive, in nanoseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_time_ns: Option<u64>,
    /// [`AuditRecord::user`] to look for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// [`AuditRecord::event`] to look for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// [`AuditRecord::result`] to look for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Most records in the reply: [`Self::DEFAULT_LIMIT`] when absent. A number
    /// above [`Self::MAX_LIMIT`] counts as that one, 0 is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// [`ReadAuditReply::continuation`] of an earlier reply, unchanged: an
    /// opaque text of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
}

impl ReadAuditReq {
    pub const DEFAULT_LIMIT: u32 = 100;
    pub const MAX_LIMIT: u32 = 1000;
}

/// One record of the audit log, without its authentication codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Number of the record; it grows by one with every record.
    pub seq: u64,
    /// Nanoseconds since the Unix epoch.
    pub time_ns: u64,
    pub event: String,
    pub transport: String,
    /// Empty when the event has no user.
    pub user: String,
    /// Network of the client, not its full address. Empty when unknown.
    pub ip_subnet: String,
    /// The first eight bytes of the session id, empty for an event outside of a
    /// session.
    #[serde(with = "serde_bytes")]
    pub session_id_prefix: Vec<u8>,
    pub result: String,
    /// What the event says beyond the members above, as one MessagePack value
    /// with texts for keys; nil when that is nothing.
    #[serde(with = "serde_bytes")]
    pub details: Vec<u8>,
}

/// `read_audit` reply. A file that is damaged or cannot be read does not end the
/// reading: it is named, and the older files follow.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAuditReply {
    /// Newest first.
    pub records: Vec<AuditRecord>,
    /// Where the next request goes on, to older records. Absent once the whole
    /// history has been read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
    /// Lines that are no audit records.
    pub damaged_lines: u64,
    /// Lines that were skipped because of their length.
    pub too_long_lines: u64,
    /// Names of the files that hold the lines counted above.
    pub damaged_files: Vec<String>,
    /// Names of the files that could not be opened or read.
    pub unreadable_files: Vec<String>,
    /// Bytes that were read for this reply.
    pub bytes_read: u64,
}
