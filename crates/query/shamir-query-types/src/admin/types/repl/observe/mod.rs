//! What an operator asks the server about itself: its log, its audit log and
//! its metrics (`read_log`, `read_audit`, `server_metrics`). Superuser only,
//! read-only, about this node alone.

mod audit;
mod filter_limit;
mod log;
mod metrics;

pub use audit::{AuditRecord, ReadAuditReply, ReadAuditReq};
pub use filter_limit::MAX_FILTER_BYTES;
pub use log::{LogFileChange, LogLevel, LogRecord, LogSource, ReadLogReply, ReadLogReq};
pub use metrics::{
    MetricBucket, MetricKind, MetricLabel, MetricQuantile, MetricSample, MetricValue,
    ServerMetricsReply, ServerMetricsReq,
};

#[cfg(test)]
mod tests;
