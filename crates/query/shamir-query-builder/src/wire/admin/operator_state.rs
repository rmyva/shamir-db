//! Operator-state request builders (admin-shell R5 PR3).
//!
//! Typed constructors for the two new top-level, read-only
//! [`DbRequest`] variants: the whole-server `status` observation (P1)
//! and the exact-key point read `get_record` (P2, NOT a `BatchOp` —
//! no cursor is created and no cursor path is engaged). Callers never
//! hand-assemble wire values.
//!
//! The server's own log, audit log and metrics are operations of a batch;
//! each of them has to be the only one of a nontransactional batch and needs a
//! superuser.

#![warn(missing_docs)]

use shamir_query_types::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::DbRequest;
use shamir_types::types::record_id::RecordId;

/// Build the read-only operator status observation request (P1).
///
/// Carries no parameters: the reply ([`DbResponse::Status`] with the
/// [`OperatorStatus`] snapshot) describes the whole server, including
/// the boot-time stamp outcome captured by the launcher while the boot
/// lock was held — never re-read at request time. Requires a
/// superuser-class session; a token session never reaches it.
pub fn status() -> DbRequest {
    DbRequest::Status
}

/// Build the typed exact-key point-read request (P2).
///
/// The server applies the `Database` `Read` then `Table` `Read` ACLs
/// (ancestor check before any lookup), the repository quarantine, a
/// typed-key size cap and the existing result-size and in-flight
/// response controls. `key` is a `RecordId` (fixed 16-byte msgpack
/// `bin` on the wire); a malformed key or a missing record is a typed
/// refusal, not a panic and not a scan. The §B.6 scope fence is
/// derived locally from `(repo, incarnation)` and names exactly `repo` —
/// the caller supplies only the 16-byte Inc; the repo comes from the
/// `repo` parameter. The reply is
/// [`DbResponse::Record`] or a typed `not_found`.
pub fn get_record(
    db: impl Into<String>,
    repo: impl Into<String>,
    table: impl Into<String>,
    key: RecordId,
    incarnation: [u8; 16],
) -> DbRequest {
    let repo = repo.into();
    DbRequest::GetRecord {
        db: db.into(),
        repo: repo.clone(),
        table: table.into(),
        key,
        scopes: vec![ScopeTable {
            repo,
            incarnation: incarnation.to_vec(),
        }],
    }
}

/// Build the operation that reads lines of the server log, from memory or from
/// the log file. The reply is `DbResponse::ReadLog`.
pub fn read_log(request: ReadLogReq) -> BatchOp {
    BatchOp::ReadLog(request)
}

/// Build the operation that reads records of the audit log, newest first. The
/// server writes a record about it. The reply is `DbResponse::ReadAudit`.
pub fn read_audit(request: ReadAuditReq) -> BatchOp {
    BatchOp::ReadAudit(request)
}

/// Build the operation that reads the current metrics of the server. The reply
/// is `DbResponse::ServerMetrics`.
pub fn server_metrics(request: ServerMetricsReq) -> BatchOp {
    BatchOp::ServerMetrics(request)
}
