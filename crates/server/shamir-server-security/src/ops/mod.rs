//! Bounded operator reads for logs, audits, and metrics.

mod audit_reader;
mod file_reader;
mod log_ring;
mod metrics;
mod regular_file;

pub use audit_reader::{AuditContinuation, AuditFilter, AuditPage, AuditReader, AuditRecord};
pub use file_reader::{
    FileChange, FileContinuation, FileLogPage, FileLogRecord, LogFileReader, LogFileSource,
};
pub use log_ring::{
    global_log_ring, LogCursor, LogFilter, LogLevel, LogLineFields, LogRecord, LogRing,
    LogRingLayer, LogRingPage,
};
pub use metrics::{
    install_metrics_recorder, installed_metrics_handle, read_metrics, read_metrics_from_exposition,
    read_metrics_from_handle, read_metrics_in, MetricBucket, MetricKind, MetricPage,
    MetricQuantile, MetricReadError, MetricSample, MetricValue,
};

#[cfg(test)]
mod tests;
