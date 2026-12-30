use std::borrow::Cow;
use std::sync::Arc;
use tokio::task::JoinHandle;

use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::session::Session;

use super::refused_read_coalescing::RefusedReadKey;
use super::{spawn_detached_audit, CancelRefusalAudit, DetachedAuditJob};

/// Longest name in the event of a refused read, that of a record that can be
/// read. The names are the text of the request, which may be as long as a frame.
const MAX_NAME_BYTES: usize = 255;

/// Successful typed-read payload: scope names only.
#[derive(serde::Serialize)]
struct TypedReadAuditDetails<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    db: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<&'a str>,
}

/// Names-only payload for a refused read; no key, query, values or identity data.
#[derive(serde::Serialize)]
struct RefusedReadAuditDetails<'a> {
    db: &'a str,
    repo: &'a str,
    table: &'a str,
    outcome: &'a str,
    class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeated: Option<u64>,
}

/// Detached successful typed-read audit. This stays observability-class and is
/// unchanged in schema/admission from the existing GetRecord success event.
pub(in crate::engine::db_handler) fn enqueue_typed_read_audit(
    queue: &Arc<CancelRefusalAudit>,
    audit: &Arc<AuditChainWriter>,
    session: &Session,
    operation: &'static str,
    db: &str,
    repo_table: Option<(&str, &str)>,
) -> Option<JoinHandle<()>> {
    let db = (!db.is_empty()).then_some(db);
    let (repo, table) = match repo_table {
        Some((repo, table)) => (Some(repo), Some(table)),
        None => (None, None),
    };
    let details = match rmp_serde::to_vec_named(&TypedReadAuditDetails { db, repo, table }) {
        Ok(details) => details,
        Err(error) => {
            queue.record_observability_drop();
            tracing::error!(%error, "audit append skipped: typed read encoding failed");
            return None;
        }
    };
    spawn_detached_audit(DetachedAuditJob {
        queue,
        audit,
        session,
        operation,
        details,
        class: super::AuditEventClass::Observability,
        dropped_message: "typed read audit job dropped before append completed",
        rejected_message: "audit append rejected typed read",
        result: "ok".to_owned(),
    })
}

/// Record refused reads with a bounded per-principal (operation, scope,
/// outcome) coalescing window, then use the existing bounded audit queue.
pub(in crate::engine::db_handler) fn enqueue_refused_read_audit(
    queue: &Arc<CancelRefusalAudit>,
    audit: &Arc<AuditChainWriter>,
    session: &Session,
    operation: &'static str,
    scope: (&str, &str, &str),
    outcome: &str,
) -> Option<JoinHandle<()>> {
    let scope = (bounded(scope.0), bounded(scope.1), bounded(scope.2));
    let (db, repo, table): (&str, &str, &str) = (&scope.0, &scope.1, &scope.2);
    let result = queue.refused_reads.coalesce_and_enqueue(
        &session.username,
        RefusedReadKey {
            operation: operation.to_owned(),
            db: db.to_owned(),
            repo: repo.to_owned(),
            table: table.to_owned(),
            outcome: outcome.to_owned(),
        },
        |repeated| {
            let details = match rmp_serde::to_vec_named(&RefusedReadAuditDetails {
                db,
                repo,
                table,
                outcome,
                class: super::AuditEventClass::Security.label(),
                repeated,
            }) {
                Ok(details) => details,
                Err(error) => {
                    queue.record_security_drop();
                    tracing::error!(%error, "audit append skipped: refused read encoding failed");
                    return None;
                }
            };
            spawn_detached_audit(DetachedAuditJob {
                queue,
                audit,
                session,
                operation,
                details,
                class: super::AuditEventClass::Security,
                dropped_message: "refused read audit job dropped before append completed",
                rejected_message: "audit append rejected refused read",
                result: outcome.to_owned(),
            })
        },
    );
    match result {
        Ok(Some(job)) => Some(job),
        Ok(None) => None,
        Err(_) => {
            queue.record_security_drop();
            None
        }
    }
}

/// A longer name keeps its beginning and says at its end that it was cut and how
/// long it was.
fn bounded(name: &str) -> Cow<'_, str> {
    if name.len() <= MAX_NAME_BYTES {
        return Cow::Borrowed(name);
    }
    let mark = format!("...[cut, {} bytes]", name.len());
    let mut end = MAX_NAME_BYTES - mark.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Owned(format!("{}{mark}", &name[..end]))
}
