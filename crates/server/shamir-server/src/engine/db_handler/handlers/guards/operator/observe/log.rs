//! `read_log`: from the ring in memory or from the configured file.

use std::io;
use std::sync::Arc;

use shamir_query_types::admin::observe::{
    LogFileChange, LogLevel, LogRecord, LogSource, ReadLogReply, ReadLogReq,
};
use shamir_query_types::wire::DbResponse;
use shamir_server_security::ops::{
    FileChange, FileContinuation, FileLogRecord, LogCursor, LogFileSource, LogFilter,
    LogLevel as Level, LogRecord as RingRecord, LogRing,
};

use super::continuation::Continuation;
use super::request::{check_filters, expired, failed, invalid, limit, Answer, Page, Room};
use crate::db_handler::{db_error_response, ShamirDbHandler};

/// The reader reads less at once.
const NO_BYTE_LIMIT: usize = usize::MAX;

impl ShamirDbHandler {
    pub(super) async fn read_log(&self, request: &ReadLogReq, room: Room) -> Answer {
        let lines = limit(
            request.limit,
            ReadLogReq::DEFAULT_LIMIT,
            ReadLogReq::MAX_LIMIT,
        )?;
        check_filters([&request.target_prefix, &request.substring])?;
        let after = match &request.continuation {
            None => None,
            Some(text) => Some(Continuation::decode(text).ok_or_else(foreign)?),
        };
        let filter = LogFilter {
            min_level: request.min_level.map(ring_level),
            target_prefix: request.target_prefix.clone(),
            substring: request.substring.clone(),
            from_time_ns: request.from_time_ns,
            through_time_ns: request.through_time_ns,
        };
        let (cancel, deadline) = (Arc::clone(&room.cancel), room.deadline);
        match request.source.unwrap_or(LogSource::Ring) {
            LogSource::Ring => {
                let after = match after {
                    None => None,
                    Some(Continuation::Ring(cursor)) => Some(cursor),
                    Some(_) => return Err(foreign()),
                };
                let ring = Arc::clone(&self.server_reads.ring);
                let places = &self.server_reads.memory_places;
                self.in_turn_off_worker(places, &cancel, deadline, move || {
                    room.fit(lines, |lines| Ok(ring_page(&ring, &filter, after, lines)))
                        .map(DbResponse::ReadLog)
                })
                .await
            }
            LogSource::File => {
                let after = match after {
                    None => None,
                    Some(Continuation::File(position)) => Some(position),
                    Some(_) => return Err(foreign()),
                };
                let Some(file) = self.server_reads.log_file.clone() else {
                    return Err(no_file("the server writes no log file"));
                };
                let places = &self.server_reads.file_places;
                self.in_turn_off_worker(places, &cancel, deadline, move || {
                    room.fit(lines, |lines| {
                        let page = file_page(&file, &filter, after, lines).map_err(|error| {
                            match error.kind() {
                                // Something else has the name now.
                                io::ErrorKind::InvalidInput => no_file("no regular file"),
                                _ => failed(error),
                            }
                        })?;
                        if after.is_some() && page.file_change == Some(LogFileChange::Rotated) {
                            return Err(expired("another log file has the name now"));
                        }
                        Ok(page)
                    })
                    .map(DbResponse::ReadLog)
                })
                .await
            }
        }
    }
}

fn no_file(why: &str) -> Box<DbResponse> {
    Box::new(db_error_response("not_found", why))
}

fn foreign() -> Box<DbResponse> {
    invalid("the continuation is not one of this source")
}

/// Without a cursor the newest `lines` come, and no continuation leads back to
/// the older ones, so one line more is read to know whether there are any. A
/// page that was cut for its size is read again and finds them the same way.
fn ring_page(
    ring: &LogRing,
    filter: &LogFilter,
    after: Option<LogCursor>,
    lines: usize,
) -> ReadLogReply {
    let first = after.is_none();
    let mut page = ring.read(filter, after, lines + usize::from(first));
    let truncated = first && page.records.len() > lines;
    page.records.truncate(lines);
    ReadLogReply {
        records: page.records.into_iter().map(from_ring).collect(),
        continuation: Some(Continuation::Ring(page.cursor).encode()),
        ring_id: Some(page.cursor.ring_id),
        lost: page.lost,
        restarted: page.restarted,
        truncated,
        ..ReadLogReply::default()
    }
}

/// The file is opened anew for every page: after a rotation another one has the
/// name.
fn file_page(
    file: &LogFileSource,
    filter: &LogFilter,
    after: Option<FileContinuation>,
    lines: usize,
) -> io::Result<ReadLogReply> {
    let page = match file.open() {
        Ok(reader) => reader.read_page(after, filter, NO_BYTE_LIMIT, lines)?,
        // Between the two steps of a rotation.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ReadLogReply {
                continuation: after.map(|position| Continuation::File(position).encode()),
                file_change: Some(LogFileChange::Unavailable),
                ..ReadLogReply::default()
            });
        }
        Err(error) => return Err(error),
    };
    let ended = page.continuation.offset == 0 || page.change == Some(FileChange::Rotated);
    Ok(ReadLogReply {
        records: page.records.into_iter().map(from_file).collect(),
        continuation: (!ended).then(|| Continuation::File(page.continuation).encode()),
        file_change: page.change.map(|change| match change {
            FileChange::Rotated => LogFileChange::Rotated,
            FileChange::Unavailable => LogFileChange::Unavailable,
        }),
        damaged_lines: page.damaged_lines,
        too_long_lines: page.too_long_lines,
        bytes_read: page.bytes_read as u64,
        ..ReadLogReply::default()
    })
}

fn from_ring(line: RingRecord) -> LogRecord {
    LogRecord {
        seq: Some(line.seq),
        offset: None,
        time_ns: Some(line.time_ns),
        level: wire_level(line.level),
        target: line.target,
        message: line.message,
        truncated: line.truncated,
    }
}

fn from_file(line: FileLogRecord) -> LogRecord {
    LogRecord {
        seq: None,
        offset: Some(line.offset),
        time_ns: line.time_ns,
        level: wire_level(line.level),
        target: line.target,
        message: line.message,
        truncated: false,
    }
}

fn ring_level(level: LogLevel) -> Level {
    match level {
        LogLevel::Trace => Level::Trace,
        LogLevel::Debug => Level::Debug,
        LogLevel::Info => Level::Info,
        LogLevel::Warn => Level::Warn,
        LogLevel::Error => Level::Error,
    }
}

fn wire_level(level: Level) -> LogLevel {
    match level {
        Level::Trace => LogLevel::Trace,
        Level::Debug => LogLevel::Debug,
        Level::Info => LogLevel::Info,
        Level::Warn => LogLevel::Warn,
        Level::Error => LogLevel::Error,
    }
}

impl Page for ReadLogReply {
    type Record = LogRecord;

    fn records(&mut self) -> &mut Vec<LogRecord> {
        &mut self.records
    }

    /// The ring cuts its long lines anyway, so one more cut says what the record
    /// can say. A line of the file is counted like the other long ones.
    fn squeeze(&mut self, over: usize) {
        if self.ring_id.is_none() {
            self.records.clear();
            self.too_long_lines += 1;
            return;
        }
        for line in &mut self.records {
            let over = shorten(&mut line.message, over);
            shorten(&mut line.target, over);
            line.truncated = true;
        }
    }
}

/// Takes `over` bytes off the end of `text`, whole characters only. Returns how
/// many are still over when the text was shorter.
fn shorten(text: &mut String, over: usize) -> usize {
    let before = text.len();
    let mut end = before.saturating_sub(over);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    over.saturating_sub(before - end)
}
