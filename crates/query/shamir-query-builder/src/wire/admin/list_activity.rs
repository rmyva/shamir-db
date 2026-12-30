//! Builders for activity and operational-observation admin requests.

#![warn(missing_docs)]

use shamir_query_types::admin::activity::ListActivityReq;
use shamir_query_types::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};
use shamir_query_types::batch::BatchOp;

/// Build a read-only operator activity-view listing operation.
///
/// `scope: Own` is available to authenticated users; `scope: All` is
/// authorized by the server through ActivityView + Manage.
pub fn list_activity(request: ListActivityReq) -> BatchOp {
    BatchOp::ListActivity(request)
}

/// Build a bounded server-log read operation from `request`.
///
/// `None` request options retain the server defaults. The server applies the
/// hard page ceiling and keeps any continuation opaque to the client.
pub fn read_log(request: ReadLogReq) -> BatchOp {
    BatchOp::ReadLog(request)
}

/// Build a bounded audit-log read operation.
///
/// The server authorizes the request and records the read as an audit event.
/// Continuations are opaque and must be returned unchanged by callers.
pub fn read_audit(request: ReadAuditReq) -> BatchOp {
    BatchOp::ReadAudit(request)
}

/// Build a bounded server-metrics observation operation.
///
/// The server applies the default and maximum sample limits; this operation
/// reads the shared metrics registry regardless of HTTP endpoint exposure.
pub fn server_metrics(request: ServerMetricsReq) -> BatchOp {
    BatchOp::ServerMetrics(request)
}
