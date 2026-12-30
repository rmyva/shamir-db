//! What `read_log`, `read_audit` and `server_metrics` read.

use std::io;
use std::sync::Arc;

use shamir_server_security::ops::{global_log_ring, AuditReader, LogFileSource, LogRing};
use tokio::sync::Semaphore;

use crate::audit_appender::FjallAuditAppender;
use crate::config::LoggingConfig;
use crate::observability::ObservabilityState;

/// Reads of the server itself that run at once, those of all sessions
/// together. More of them wait.
const MAX_PARALLEL_READS: usize = 4;

/// The sources of the server's own log, audit log and metrics. A handler that
/// no server launch has made has the log ring alone.
pub(in crate::engine) struct ServerReads {
    pub(in crate::engine::db_handler) ring: Arc<LogRing>,
    /// `None` without a log file.
    pub(in crate::engine::db_handler) log_file: Option<LogFileSource>,
    pub(in crate::engine::db_handler) audit: Option<Arc<AuditReader>>,
    pub(in crate::engine::db_handler) metrics: Option<Arc<ObservabilityState>>,
    pub(in crate::engine::db_handler) places: Arc<Semaphore>,
}

impl Default for ServerReads {
    fn default() -> Self {
        Self {
            ring: global_log_ring(),
            log_file: None,
            audit: None,
            metrics: None,
            places: Arc::new(Semaphore::new(MAX_PARALLEL_READS)),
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
        let log_file = match LogFileSource::resolve(logging) {
            Ok(source) => Some(source),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(%error, "read_log cannot use the configured log file");
                }
                None
            }
        };
        Self {
            log_file,
            audit: Some(Arc::new(AuditReader::new(audit))),
            metrics: Some(metrics),
            ..Self::default()
        }
    }
}
