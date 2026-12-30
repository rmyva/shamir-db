//! `read_audit` request and reply DTOs.

use crate::wire::codec::{serialize_indexed, WireCodec};
use serde::{Deserialize, Serialize, Serializer};

/// Filters and page controls for `read_audit`. The server defaults `limit`
/// to 100 and caps each request at 1000 records.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAuditReq {
    /// Inclusive lower bound, Unix nanoseconds.
    #[serde(default)]
    pub from_ns: Option<u64>,
    /// Inclusive upper bound, Unix nanoseconds.
    #[serde(default)]
    pub to_ns: Option<u64>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    /// Requested page size; server default is 100, with a maximum of 1000.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Opaque continuation token from a previous page.
    #[serde(default)]
    pub continuation: Option<String>,
}

impl Serialize for ReadAuditReq {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            from_ns: Option<&'a u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            to_ns: Option<&'a u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            user: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            event: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            result: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            limit: Option<&'a u32>,
            #[serde(skip_serializing_if = "Option::is_none")]
            continuation: Option<&'a str>,
        }
        serialize_indexed(
            &Wire {
                from_ns: self.from_ns.as_ref(),
                to_ns: self.to_ns.as_ref(),
                user: self.user.as_deref(),
                event: self.event.as_deref(),
                result: self.result.as_deref(),
                limit: self.limit.as_ref(),
                continuation: self.continuation.as_deref(),
            },
            serializer,
        )
    }
}

/// One HMAC-free audit record returned by `read_audit`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    /// Unix timestamp in nanoseconds.
    pub timestamp_ns: u64,
    #[serde(default)]
    pub user: Option<String>,
    pub event: String,
    pub result: String,
}

impl Serialize for AuditRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            timestamp_ns: &'a u64,
            #[serde(skip_serializing_if = "Option::is_none")]
            user: Option<&'a str>,
            event: &'a str,
            result: &'a str,
        }
        serialize_indexed(
            &Wire {
                timestamp_ns: &self.timestamp_ns,
                user: self.user.as_deref(),
                event: &self.event,
                result: &self.result,
            },
            serializer,
        )
    }
}

/// Page returned by `read_audit`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAuditReply {
    /// Records are ordered newest first.
    pub records: Vec<AuditRecord>,
    #[serde(default)]
    pub continuation: Option<String>,
    /// Names of rotated or current audit files that could not be read.
    #[serde(default)]
    pub unreadable_files: Vec<String>,
}

impl Serialize for ReadAuditReply {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            records: &'a Vec<AuditRecord>,
            #[serde(skip_serializing_if = "Option::is_none")]
            continuation: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            unreadable_files: Option<&'a Vec<String>>,
        }
        serialize_indexed(
            &Wire {
                records: &self.records,
                continuation: self.continuation.as_deref(),
                unreadable_files: (!self.unreadable_files.is_empty())
                    .then_some(&self.unreadable_files),
            },
            serializer,
        )
    }
}
