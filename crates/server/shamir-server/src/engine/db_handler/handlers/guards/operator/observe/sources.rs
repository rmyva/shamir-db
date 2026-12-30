//! What `read_log`, `read_audit` and `server_metrics` read.

use std::sync::Arc;

use shamir_server_security::ops::{global_log_ring, AuditReader, LogFileSource, LogRing};
use tokio::sync::Semaphore;

use crate::audit_appender::FjallAuditAppender;
use crate::config::LoggingConfig;
use crate::observability::ObservabilityState;

/// Reads of one kind that run at once, those of all sessions together. More of
/// them wait.
const MAX_PARALLEL_READS: usize = 4;

/// The sources of the server's own log, audit log and metrics. A handler that
/// no server launch has made has the log ring alone.
pub(in crate::engine) struct ServerReads {
    pub(in crate::engine::db_handler) ring: Arc<LogRing>,
    /// `None` without a log file.
    pub(in crate::engine::db_handler) log_file: Option<LogFileSource>,
    pub(in crate::engine::db_handler) audit: Option<Arc<AuditReader>>,
    pub(in crate::engine::db_handler) metrics: Option<Arc<ObservabilityState>>,
    /// The places of the reads from files.
    pub(in crate::engine::db_handler) file_places: Arc<Semaphore>,
    /// Those of the ring and of the metrics: a disk that hangs keeps the first
    /// ones, but the server can still say what is wrong.
    pub(in crate::engine::db_handler) memory_places: Arc<Semaphore>,
}

impl Default for ServerReads {
    fn default() -> Self {
        Self {
            ring: global_log_ring(),
            log_file: None,
            audit: None,
            metrics: None,
            file_places: Arc::new(Semaphore::new(MAX_PARALLEL_READS)),
            memory_places: Arc::new(Semaphore::new(MAX_PARALLEL_READS)),
        }
    }
}

impl ServerReads {
    /// The sources of a launched server. Call it after the logger has opened
    /// its file and the audit log was recovered: the path of the log and the
    /// order of the audit files are looked up here once. A reload of the
    /// settings does not change the path of the log.
    pub(in crate::engine) fn of_server(
        logging: &LoggingConfig,
        audit: &FjallAuditAppender,
        metrics: Arc<ObservabilityState>,
    ) -> Self {
        Self {
            log_file: written_log_file(logging),
            audit: Some(Arc::new(AuditReader::new(audit))),
            metrics: Some(metrics),
            ..Self::default()
        }
    }
}

/// The configured log file, if the logger writes it: when it did not open, the
/// logger went on with stdout, and what the file has is of an earlier start.
fn written_log_file(logging: &LoggingConfig) -> Option<LogFileSource> {
    logging.file.as_ref()?;
    crate::logging::log_file()?;
    LogFileSource::resolve(logging)
        .inspect_err(|error| tracing::warn!(%error, "read_log cannot use the configured log file"))
        .ok()
}

#[cfg(test)]
#[path = "../../../../tests/misc/node/observe/unit/sources_tests.rs"]
mod sources_tests;
