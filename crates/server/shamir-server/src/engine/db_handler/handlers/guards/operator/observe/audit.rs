//! `read_audit`: a page of the audit log, which is itself an audit event.

use std::io;
use std::sync::Arc;

use serde::Serialize;
use shamir_connect::server::session::Session;
use shamir_query_types::admin::observe::{AuditRecord, ReadAuditReply, ReadAuditReq};
use shamir_query_types::wire::DbResponse;
use shamir_server_security::ops::{
    AuditContinuation, AuditFilter, AuditReader, AuditRecord as FileRecord,
};

use super::continuation::Continuation;
use super::request::{check_filters, expired, failed, invalid, limit, Answer, Page, Room};
use crate::db_handler::repo_audit::required_event;
use crate::db_handler::{db_error_response, ShamirDbHandler};

/// The reader reads less at once.
const NO_BYTE_LIMIT: usize = usize::MAX;
/// Details of an event that says nothing more: one MessagePack nil.
const NO_DETAILS: u8 = 0xc0;

/// What the event of one read says: which records were asked for, and how many
/// were given out.
#[derive(Serialize)]
struct ReadAuditDetails<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    from_time_ns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    through_time_ns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a str>,
    /// The request went on with an earlier one.
    continued: bool,
    records: usize,
}

impl ShamirDbHandler {
    pub(super) async fn read_audit(
        &self,
        session: &Session,
        request: &ReadAuditReq,
        room: Room,
    ) -> Answer {
        let records = limit(
            request.limit,
            ReadAuditReq::DEFAULT_LIMIT,
            ReadAuditReq::MAX_LIMIT,
        )?;
        check_filters([&request.user, &request.event, &request.result])?;
        let after = match &request.continuation {
            None => None,
            Some(text) => match Continuation::decode(text) {
                Some(Continuation::Audit(position)) => Some(position),
                _ => return Err(invalid("the continuation is not one of the audit log")),
            },
        };
        let (Some(reader), Some(writer)) = (&self.server_reads.audit, &self.audit) else {
            return Err(Box::new(db_error_response(
                "not_supported",
                "read_audit needs the audit log of a launched server",
            )));
        };
        let filter = AuditFilter {
            from_time_ns: request.from_time_ns,
            through_time_ns: request.through_time_ns,
            user: request.user.clone(),
            event: request.event.clone(),
            result: request.result.clone(),
        };
        let reader = Arc::clone(reader);
        let record_read = required_event(writer, session, "read_audit");
        let cancel = Arc::clone(&room.cancel);
        self.in_turn_off_worker(&cancel, move || {
            let page = room.fit(records, |records| {
                audit_page(&reader, &filter, after, records).map_err(|error| match error.kind() {
                    // The file was removed, or a rotation has moved the rest of
                    // the active file into an archive.
                    io::ErrorKind::InvalidData => {
                        expired("the place in the audit log is no longer there")
                    }
                    _ => failed(error),
                })
            })?;
            let details = ReadAuditDetails {
                from_time_ns: filter.from_time_ns,
                through_time_ns: filter.through_time_ns,
                user: filter.user.as_deref(),
                event: filter.event.as_deref(),
                result: filter.result.as_deref(),
                continued: after.is_some(),
                records: page.records.len(),
            };
            // Before the records leave: a read that nobody can see later is
            // refused.
            let details = rmp_serde::to_vec_named(&details).map_err(failed)?;
            if !record_read(details) {
                return Err(failed("the read is not in the audit log"));
            }
            Ok(DbResponse::ReadAudit(page))
        })
        .await
    }
}

fn audit_page(
    reader: &AuditReader,
    filter: &AuditFilter,
    after: Option<AuditContinuation>,
    records: usize,
) -> io::Result<ReadAuditReply> {
    let page = reader.read_page(after, filter, NO_BYTE_LIMIT, records)?;
    Ok(ReadAuditReply {
        records: page.records.into_iter().map(from_file).collect(),
        continuation: page
            .continuation
            .map(|position| Continuation::Audit(position).encode()),
        damaged_lines: page.damaged_lines,
        too_long_lines: page.too_long_lines,
        damaged_files: page.damaged_files,
        unreadable_files: page.unreadable_files,
        bytes_read: page.bytes_read as u64,
    })
}

fn from_file(record: FileRecord) -> AuditRecord {
    let FileRecord {
        seq,
        time_ns,
        event,
        transport,
        user,
        ip_subnet,
        session_id_prefix,
        result,
        details_canonical_msgpack: mut details,
    } = record;
    if details.is_empty() {
        details.push(NO_DETAILS);
    }
    AuditRecord {
        seq,
        time_ns,
        event,
        transport,
        user,
        ip_subnet,
        session_id_prefix: match session_id_prefix {
            [0, 0, 0, 0, 0, 0, 0, 0] => Vec::new(),
            prefix => prefix.to_vec(),
        },
        result,
        details,
    }
}

impl Page for ReadAuditReply {
    type Record = AuditRecord;

    fn records(&mut self) -> &mut Vec<AuditRecord> {
        &mut self.records
    }

    fn squeeze(&mut self, _over: usize) {
        self.records.clear();
        self.too_long_lines += 1;
    }
}
