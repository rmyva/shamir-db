//! `audit`: records of the audit log.

use std::cell::RefCell;
use std::collections::BTreeSet;

use serde_json::{json, Value};
use shamir_query_types::admin::observe::{AuditRecord, ReadAuditReply, ReadAuditReq};
use shamir_types::types::value::QueryValue;

use super::work::{collect, plan, ObserveWork, Page};
use crate::shell::commands::manage::{Plan, Refusal};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// Newest first. Every request to the server is itself a record of the audit
/// log; one command may need several.
#[derive(clap::Args)]
pub(in crate::shell) struct AuditCli {
    /// Exactly this account.
    #[arg(long, value_name = "USER")]
    pub(super) user: Option<String>,
    /// Exactly this event.
    #[arg(long, value_name = "EVENT")]
    pub(super) event: Option<String>,
    /// Exactly this result.
    #[arg(long, value_name = "RESULT")]
    pub(super) result: Option<String>,
    /// Earliest time, in nanoseconds since the Unix epoch.
    #[arg(long, value_name = "NS")]
    pub(super) from_ns: Option<u64>,
    /// Latest time, in nanoseconds since the Unix epoch.
    #[arg(long, value_name = "NS")]
    pub(super) through_ns: Option<u64>,
    #[arg(long, value_name = "N")]
    pub(super) limit: Option<u32>,
    /// Go on where the `continuation` of an earlier `audit` says.
    #[arg(long, value_name = "CONTINUATION")]
    pub(super) after: Option<String>,
}

impl AuditCli {
    pub(in crate::shell) const ID: &'static str = "audit";

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let limit = self.limit;
        let request = ReadAuditReq {
            from_time_ns: self.from_ns,
            through_time_ns: self.through_ns,
            user: self.user,
            event: self.event,
            result: self.result,
            limit,
            continuation: self.after,
        };
        plan(Self::ID, "ReadAudit", limit, ObserveWork::Audit(request))
    }
}

/// What the replies of one command say beside their records.
#[derive(Default)]
pub(super) struct Notes {
    damaged: u64,
    too_long: u64,
    damaged_files: BTreeSet<String>,
    unreadable_files: BTreeSet<String>,
}

impl Notes {
    fn add(&mut self, reply: &mut ReadAuditReply) {
        self.damaged += reply.damaged_lines;
        self.too_long += reply.too_long_lines;
        self.damaged_files
            .append(&mut take(&mut reply.damaged_files));
        self.unreadable_files
            .append(&mut take(&mut reply.unreadable_files));
    }
}

/// A file that spans two pages may be named by both.
fn take(names: &mut Vec<String>) -> BTreeSet<String> {
    std::mem::take(names).into_iter().collect()
}

pub(super) async fn read(
    client: &SessionClient,
    db: &str,
    request: ReadAuditReq,
) -> Result<Value, ShellError> {
    let wanted = request
        .limit
        .unwrap_or(ReadAuditReq::DEFAULT_LIMIT)
        .min(ReadAuditReq::MAX_LIMIT);
    let notes = RefCell::new(Notes::default());
    let page = collect(wanted, request.continuation.clone(), |missing, after| {
        let request = ReadAuditReq {
            limit: Some(missing),
            continuation: after,
            ..request.clone()
        };
        let notes = &notes;
        async move {
            let mut reply = client
                .sdk()
                .read_audit(db, request)
                .await
                .map_err(request_error)?;
            notes.borrow_mut().add(&mut reply);
            Ok(Page {
                records: reply.records,
                continuation: reply.continuation,
            })
        }
    })
    .await?;
    project(&page, &notes.into_inner())
}

pub(super) fn project(page: &Page<AuditRecord>, notes: &Notes) -> Result<Value, ShellError> {
    let records = page
        .records
        .iter()
        .map(row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "records": records,
        "records_returned": page.records.len().to_string(),
        "damaged_lines": notes.damaged.to_string(),
        "too_long_lines": notes.too_long.to_string(),
        "damaged_files": output::serialized(&notes.damaged_files)?,
        "unreadable_files": output::serialized(&notes.unreadable_files)?,
        "continuation": page.continuation.as_deref().map(output::sanitize),
    }))
}

fn row(record: &AuditRecord) -> Result<Value, ShellError> {
    let details: QueryValue =
        rmp_serde::from_slice(&record.details).map_err(|_| ShellError::Server)?;
    Ok(json!({
        "seq": record.seq.to_string(),
        "time_ns": record.time_ns.to_string(),
        "event": output::sanitize(&record.event),
        "transport": output::sanitize(&record.transport),
        "user": output::sanitize(&record.user),
        "ip_subnet": output::sanitize(&record.ip_subnet),
        "session_id_prefix": hex::encode(&record.session_id_prefix),
        "result": output::sanitize(&record.result),
        "details": output::value(&details)?,
    }))
}
