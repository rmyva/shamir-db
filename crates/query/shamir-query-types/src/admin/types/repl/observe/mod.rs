//! Typed DTOs for node-local operator-observation operations.
//!
//! These are pure wire types. Continuations are opaque strings, audit replies
//! do not expose HMAC material, and every per-request `limit` defaults to 100
//! and is capped at 1000 by the operation's server-side consumer.

mod audit;
mod log;
mod metrics;

pub use audit::{AuditRecord, ReadAuditReply, ReadAuditReq};
pub use log::{LogLevel, LogRecord, ReadLogReply, ReadLogReq, ReadLogSource};
pub use metrics::{
    MetricBucket, MetricKind, MetricLabel, MetricSample, ServerMetricsReply, ServerMetricsReq,
};

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
