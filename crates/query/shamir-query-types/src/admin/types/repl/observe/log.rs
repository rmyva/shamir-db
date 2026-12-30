//! `read_log`: lines of the server's own log.

use serde::{Deserialize, Serialize};

/// Severity of a log line, from the least to the most severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Where the lines come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSource {
    /// The newest lines, kept in memory since the server started.
    Ring,
    /// The log file of the settings.
    File,
}

/// What happened to the log file since the continuation was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFileChange {
    /// Another file has the name now, or the file became shorter. Start again
    /// without a continuation.
    Rotated,
    /// No file has the name at the moment.
    Unavailable,
}

/// `read_log` request: one page of the log. A filter that is absent lets every
/// line pass; the filters are not part of a continuation and are sent again
/// with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadLogReq {
    /// Absent means [`LogSource::Ring`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<LogSource>,
    /// This level and the more severe ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_level: Option<LogLevel>,
    /// How the target of a line begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_prefix: Option<String>,
    /// Text that the message contains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub substring: Option<String>,
    /// Earliest time, inclusive, in nanoseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_time_ns: Option<u64>,
    /// Latest time, inclusive, in nanoseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_time_ns: Option<u64>,
    /// Most lines in the reply: [`Self::DEFAULT_LIMIT`] when absent. A number
    /// above [`Self::MAX_LIMIT`] counts as that one, 0 is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// [`ReadLogReply::continuation`] of an earlier reply from the same source,
    /// unchanged: an opaque text of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
}

impl ReadLogReq {
    pub const DEFAULT_LIMIT: u32 = 100;
    /// As many lines as the ring holds.
    pub const MAX_LIMIT: u32 = 1024;
}

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRecord {
    /// Number of a line of the ring. It grows by one with every line and means
    /// something only together with [`ReadLogReply::ring_id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Where a line of the file begins, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Nanoseconds since the Unix epoch; absent when the line does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ns: Option<u64>,
    pub level: LogLevel,
    /// The part of the server that wrote the line.
    pub target: String,
    /// The message and its fields, as the log prints them.
    pub message: String,
    /// The line was too long for the ring and is cut.
    pub truncated: bool,
}

/// `read_log` reply. Without a continuation in the request the newest lines
/// come, newest first. A continuation of the ring goes on to the lines written
/// since, oldest first; one of the file goes on to the older lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadLogReply {
    pub records: Vec<LogRecord>,
    /// Where the next request goes on. The ring always gives one, also when no
    /// newer line exists yet; the file gives none once its beginning is read or
    /// it was rotated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
    /// Identity of the ring, another one after every start of the server.
    /// Absent for the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_id: Option<u64>,
    /// Lines after the continuation of the request that the ring no longer has.
    pub lost: u64,
    /// The continuation of the request is of an earlier start of the server.
    /// The page begins at the oldest line of this one; what the former ring
    /// still had is not counted in `lost`.
    pub restarted: bool,
    /// The file is no longer the one that was being read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_change: Option<LogFileChange>,
    /// Lines of the file that are no log lines.
    pub damaged_lines: u64,
    /// Lines of the file that were skipped because of their length.
    pub too_long_lines: u64,
    /// Bytes of the file that were read for this reply.
    pub bytes_read: u64,
}
