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

/// The details of a record whose own ones were left out for their size.
#[derive(Serialize)]
struct LeftOutDetails {
    details_left_out_bytes: u64,
}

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
        let (cancel, deadline) = (Arc::clone(&room.cancel), room.deadline);
        let places = &self.server_reads.file_places;
        self.in_turn_off_worker(places, &cancel, deadline, move || {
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
                records: page.reply.records.len(),
            };
            // Before the records leave: a read that nobody can see later is
            // refused.
            let details = rmp_serde::to_vec_named(&details).map_err(failed)?;
            if !record_read(details) {
                return Err(failed("the read is not in the audit log"));
            }
            Ok(DbResponse::ReadAudit(page.reply))
        })
        .await
    }
}

/// A reply, and the file that holds the last of its records.
#[derive(Serialize)]
#[serde(transparent)]
struct AuditPage {
    reply: ReadAuditReply,
    #[serde(skip)]
    last_record_file: Option<String>,
}

fn audit_page(
    reader: &AuditReader,
    filter: &AuditFilter,
    after: Option<AuditContinuation>,
    records: usize,
) -> io::Result<AuditPage> {
    let page = reader.read_page(after, filter, NO_BYTE_LIMIT, records)?;
    let reply = ReadAuditReply {
        records: page.records.into_iter().map(from_file).collect(),
        continuation: page
            .continuation
            .map(|position| Continuation::Audit(position).encode()),
        damaged_lines: page.damaged_lines,
        too_long_lines: page.too_long_lines,
        damaged_files: page.damaged_files,
        unreadable_files: page.unreadable_files,
        bytes_read: page.bytes_read as u64,
    };
    Ok(AuditPage {
        reply,
        last_record_file: page.last_record_file,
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
        left_out_details,
    } = record;
    if left_out_details > 0 {
        details = left_out(left_out_details);
    } else if details.is_empty() {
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

fn left_out(details_left_out_bytes: u64) -> Vec<u8> {
    let details = LeftOutDetails {
        details_left_out_bytes,
    };
    rmp_serde::to_vec_named(&details).unwrap_or_else(|_| vec![NO_DETAILS])
}

impl Page for AuditPage {
    type Record = AuditRecord;

    fn records(&mut self) -> &mut Vec<AuditRecord> {
        &mut self.reply.records
    }

    /// The details go first: the other members still say who did what. A record
    /// without room even then is counted like a line that is too long.
    fn squeeze(&mut self, over: usize) {
        for record in &mut self.reply.records {
            let note = left_out(record.details.len() as u64);
            if record.details.len() >= note.len().saturating_add(over) {
                record.details = note;
                return;
            }
        }
        self.reply.records.clear();
        self.reply.too_long_lines += 1;
        if let Some(file) = self.last_record_file.take() {
            if !self.reply.damaged_files.contains(&file) {
                self.reply.damaged_files.push(file);
            }
        }
    }
}
