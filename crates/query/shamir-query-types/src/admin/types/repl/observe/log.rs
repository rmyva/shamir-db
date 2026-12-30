//! `read_log` request and reply DTOs.

use crate::wire::codec::{serialize_indexed, WireCodec};
use serde::{Deserialize, Serialize, Serializer};

/// Minimum severity accepted by a log query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WireCodec)]
#[wire_codec(crate = "crate")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Source queried by [`ReadLogReq`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, WireCodec)]
#[wire_codec(crate = "crate")]
pub enum ReadLogSource {
    /// The bounded in-memory log ring.
    Ring,
    /// The configured log file, read in bounded chunks.
    File,
}

/// One log entry returned by a read-log request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogRecord {
    /// Monotonic sequence assigned by the in-memory ring.
    pub seq: u64,
    /// Unix timestamp in nanoseconds.
    pub timestamp_ns: u64,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

impl Serialize for LogRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            seq: &'a u64,
            timestamp_ns: &'a u64,
            level: &'a LogLevel,
            target: &'a str,
            message: &'a str,
        }
        serialize_indexed(
            &Wire {
                seq: &self.seq,
                timestamp_ns: &self.timestamp_ns,
                level: &self.level,
                target: &self.target,
                message: &self.message,
            },
            serializer,
        )
    }
}

/// Filters and page controls for `read_log`. The server defaults `limit` to
/// 100 and caps each request at 1000 entries.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadLogReq {
    /// `None` selects the default in-memory ring source.
    #[serde(default)]
    pub source: Option<ReadLogSource>,
    #[serde(default)]
    pub min_level: Option<LogLevel>,
    #[serde(default)]
    pub target_prefix: Option<String>,
    #[serde(default)]
    pub substring: Option<String>,
    /// Inclusive lower bound, Unix nanoseconds.
    #[serde(default)]
    pub from_ns: Option<u64>,
    /// Inclusive upper bound, Unix nanoseconds.
    #[serde(default)]
    pub to_ns: Option<u64>,
    /// Requested page size; server default is 100, with a maximum of 1000.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Canonical continuation cursor (opaque to clients).
    #[serde(default)]
    pub continuation: Option<String>,
}

impl Serialize for ReadLogReq {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            source: Option<&'a ReadLogSource>,
            #[serde(skip_serializing_if = "Option::is_none")]
            min_level: Option<&'a LogLevel>,
            #[serde(skip_serializing_if = "Option::is_none")]
            target_prefix: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            substring: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            from_ns: Option<&'a u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            to_ns: Option<&'a u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            limit: Option<&'a u32>,
            #[serde(skip_serializing_if = "Option::is_none")]
            continuation: Option<&'a str>,
        }
        serialize_indexed(
            &Wire {
                source: self.source.as_ref(),
                min_level: self.min_level.as_ref(),
                target_prefix: self.target_prefix.as_deref(),
                substring: self.substring.as_deref(),
                from_ns: self.from_ns.as_ref(),
                to_ns: self.to_ns.as_ref(),
                limit: self.limit.as_ref(),
                continuation: self.continuation.as_deref(),
            },
            serializer,
        )
    }
}

/// Page returned by `read_log`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadLogReply {
    pub entries: Vec<LogRecord>,
    /// Opaque continuation cursor for the next ring page, if one exists.
    #[serde(default)]
    pub continuation: Option<String>,
    /// True when ring entries were dropped between the requested cursor and
    /// the first returned entry.
    pub dropped: bool,
}

impl Serialize for ReadLogReply {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            entries: &'a Vec<LogRecord>,
            #[serde(skip_serializing_if = "Option::is_none")]
            continuation: Option<&'a str>,
            dropped: &'a bool,
        }
        serialize_indexed(
            &Wire {
                entries: &self.entries,
                continuation: self.continuation.as_deref(),
                dropped: &self.dropped,
            },
            serializer,
        )
    }
}
