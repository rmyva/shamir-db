//! Bounded reverse reader for the durable audit appender's line format. It
//! never locks, blocks or changes the appender.
use super::regular_file::{entry_id, open_regular, FileId};
use crate::security::observability::logging::audit_appender::{
    archive_number, chain_order, parse_audit_head, parse_audit_projection, AuditProjection,
    FjallAuditAppender,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use shamir_connect::server::audit_chain::MAX_RECORD_BYTES;
use shamir_types::types::value::QueryValue;

const ACTIVE_NAME: &str = "audit.log";
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_PAGE_BYTES: usize = 1024 * 1024;
const MAX_PAGE_RECORDS: usize = 4096;
/// Longest row that the appender writes, with its delimiter.
const MAX_ROW_BYTES: u64 = MAX_RECORD_BYTES as u64 + 1;
/// Room for the columns before the details of a row that is not read whole.
const HEAD_BYTES: u64 = 8 * 1024;
/// The two authentication codes after the details, each with its tab.
const CODES_BYTES: u64 = 2 * 44;
/// Far deeper than any event; an edited file must not exhaust the stack.
const MAX_DETAILS_DEPTH: usize = 64;
/// Empty and unreadable files use up no budget, but each one is opened.
const MAX_PAGE_FILES: usize = 64;

/// Where the next page goes on: plain numbers, no name, path or content. The
/// default value is the newest end of the history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditContinuation {
    /// Number in the name of the archive to read; `None` is the active file.
    pub archive: Option<u64>,
    /// Identity of that file, once a page has opened it.
    pub file_id: Option<[u64; 2]>,
    /// Exclusive end of the next backwards window.
    pub offset: u64,
    /// End of an already reported row while its start is sought: it is longer
    /// than any that the appender writes.
    pub discard_end: u64,
    /// Newest archive when the active file was opened. A rotation during the
    /// walk only adds newer ones, which do not belong to it.
    pub newest_archive: Option<u64>,
}

impl AuditContinuation {
    fn at_archive(number: u64) -> Self {
        Self {
            archive: Some(number),
            ..Self::default()
        }
    }

    fn file_name(&self) -> String {
        self.archive.map_or_else(
            || ACTIVE_NAME.to_owned(),
            |number| format!("{ACTIVE_NAME}.{number:020}"),
        )
    }

    /// The parts come back from a client: refuse what no page has written.
    fn check(&self) -> io::Result<()> {
        let unopened = self.file_id.is_none() && (self.offset != 0 || self.discard_end != 0);
        let discard =
            self.discard_end != 0 && (self.offset == 0 || self.offset >= self.discard_end);
        if unopened || discard {
            return Err(stale());
        }
        Ok(())
    }

    /// Starts at the end of a file that is opened for the first time; a later
    /// page must find the same file, at least as long as it was.
    fn bind(&mut self, id: FileId, length: u64) -> io::Result<()> {
        match self.file_id {
            None => {
                self.file_id = Some(id);
                self.offset = length;
            }
            Some(known) => {
                if known != id || self.offset.max(self.discard_end) > length {
                    return Err(stale());
                }
            }
        }
        Ok(())
    }
}

/// Public audit fields. Authentication columns are intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub seq: u64,
    pub time_ns: u64,
    pub event: String,
    pub transport: String,
    pub user: String,
    pub ip_subnet: String,
    pub session_id_prefix: [u8; 8],
    pub result: String,
    pub details_canonical_msgpack: Vec<u8>,
    /// Bytes of the details that were left out: those of a row over one MiB are
    /// not read, and the details are empty then. Zero for any other record.
    pub left_out_details: u64,
}
#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    pub from_time_ns: Option<u64>,
    pub through_time_ns: Option<u64>,
    pub user: Option<String>,
    pub event: Option<String>,
    pub result: Option<String>,
}
impl AuditFilter {
    fn matches(&self, r: &AuditRecord) -> bool {
        self.from_time_ns.is_none_or(|t| r.time_ns >= t)
            && self.through_time_ns.is_none_or(|t| r.time_ns <= t)
            && self.user.as_ref().is_none_or(|v| r.user == *v)
            && self.event.as_ref().is_none_or(|v| r.event == *v)
            && self.result.as_ref().is_none_or(|v| r.result == *v)
    }
}

/// What one call may read and return.
struct PageLimits<'a> {
    filter: &'a AuditFilter,
    bytes: usize,
    records: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditPage {
    /// Newest first.
    pub records: Vec<AuditRecord>,
    /// Name of the file that holds the last record.
    pub last_record_file: Option<String>,
    /// `None` once the whole history has been read.
    pub continuation: Option<AuditContinuation>,
    pub bytes_read: usize,
    pub too_long_lines: u64,
    pub damaged_lines: u64,
    /// Files that hold the lines counted above.
    pub damaged_files: Vec<String>,
    /// Files that could not be opened or read; the walk went on without them.
    pub unreadable_files: Vec<String>,
}

impl AuditPage {
    fn is_full(&self, limits: &PageLimits<'_>) -> bool {
        self.records.len() >= limits.records || self.bytes_read >= limits.bytes
    }

    fn name_damage(&mut self, name: &str) {
        if self.damaged_files.last().is_none_or(|last| last != name) {
            self.damaged_files.push(name.to_owned());
        }
    }

    fn take(&mut self, record: AuditRecord, name: &str, limits: &PageLimits<'_>) {
        if limits.filter.matches(&record) {
            self.records.push(record);
            if self.last_record_file.as_deref() != Some(name) {
                self.last_record_file = Some(name.to_owned());
            }
        }
    }

    /// Reads one window backwards from the cursor and takes its rows. The
    /// window holds the rest of the file or the rest of the budget, so an
    /// offset above zero afterwards means that this page is full.
    fn read_file(
        &mut self,
        file: &mut File,
        cursor: &mut AuditContinuation,
        limits: &PageLimits<'_>,
    ) -> io::Result<()> {
        let end = cursor.offset;
        if end == 0 {
            return Ok(());
        }
        let extend = self.bytes_read == 0 && cursor.discard_end == 0;
        let window = end.min((limits.bytes - self.bytes_read) as u64) as usize;
        let mut bytes = vec![0; window];
        read_at(file, end - window as u64, &mut bytes, &mut self.bytes_read)?;
        // Look one byte farther for an exact fit, then double. Do not read
        // the suffix again or extend a later partial row on this page.
        while extend
            && (bytes.len() as u64) < end
            && bytes.len() <= MAX_LINE_BYTES
            && !bytes.strip_suffix(b"\n").unwrap_or(&bytes).contains(&b'\n')
        {
            let old = bytes.len();
            let target = if old == window { old + 1 } else { old * 2 };
            let size = end.min(target.min(MAX_LINE_BYTES + 1) as u64) as usize;
            let extra = size - old;
            bytes.resize(size, 0);
            bytes.copy_within(..old, extra);
            let left = &mut bytes[..extra];
            read_at(file, end - size as u64, left, &mut self.bytes_read)?;
        }
        if self.consume(&bytes, cursor, limits) {
            self.pass_long_row(file, &bytes, cursor, limits)?;
        }
        Ok(())
    }

    /// Passes the row at the cursor, whose end is in `seen` and which does not
    /// fit into a window. Its first columns tell who did what and when.
    fn pass_long_row(
        &mut self,
        file: &mut File,
        seen: &[u8],
        cursor: &mut AuditContinuation,
        limits: &PageLimits<'_>,
    ) -> io::Result<()> {
        let end = cursor.offset;
        let (start, found) = self.row_start(file, end, seen.len() as u64)?;
        cursor.offset = start;
        let mut record = None;
        if found {
            let mut head = vec![0; (end - start).min(HEAD_BYTES) as usize];
            read_at(file, start, &mut head, &mut self.bytes_read)?;
            record = parse_long_row(&head, end - start);
        } else {
            cursor.discard_end = end;
        }
        let name = cursor.file_name();
        match record {
            Some(record) if seen.ends_with(b"\n") => self.take(record, &name, limits),
            _ => {
                self.too_long_lines += 1;
                self.name_damage(&name);
            }
        }
        Ok(())
    }

    /// Where the row begins that ends at `end` and has no delimiter in its last
    /// `seen` bytes, or `false` with the place where the search has ended: no
    /// row of the appender is so long.
    fn row_start(&mut self, file: &mut File, end: u64, seen: u64) -> io::Result<(u64, bool)> {
        let mut chunk = vec![0; MAX_PAGE_BYTES];
        let mut start = end - seen;
        while start > 0 {
            if end - start > MAX_ROW_BYTES {
                return Ok((start, false));
            }
            let size = start.min(MAX_PAGE_BYTES as u64) as usize;
            let part = &mut chunk[..size];
            start -= size as u64;
            read_at(file, start, part, &mut self.bytes_read)?;
            if let Some(i) = part.iter().rposition(|b| *b == b'\n') {
                return Ok((start + i as u64 + 1, true));
            }
        }
        Ok((0, true))
    }

    // A row is complete only at BOF or after a visible LF. Leave a partial
    // left edge for the next full window; `true` when even a fresh page cannot
    // fit the row at the cursor.
    fn consume(
        &mut self,
        bytes: &[u8],
        cursor: &mut AuditContinuation,
        limits: &PageLimits<'_>,
    ) -> bool {
        let name = cursor.file_name();
        let start = cursor.offset - bytes.len() as u64;
        let mut end = bytes.len();
        if cursor.discard_end != 0 {
            let Some(i) = bytes.iter().rposition(|b| *b == b'\n') else {
                cursor.offset = start;
                return false;
            };
            end = i + 1;
            cursor.offset = start + end as u64;
            cursor.discard_end = 0;
        }
        while end > 0 && bytes.len() - end < limits.bytes && self.records.len() < limits.records {
            let before = if bytes[end - 1] == b'\n' {
                end - 1
            } else {
                end
            };
            let left = bytes[..before]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1);
            if end - left > MAX_LINE_BYTES {
                return true;
            }
            if left == 0 && start > 0 {
                break;
            }
            match parse_record(&bytes[left..end]) {
                Some(record) => self.take(record, &name, limits),
                None => {
                    self.damaged_lines += 1;
                    self.name_damage(&name);
                }
            }
            end = left;
            cursor.offset = start + end as u64;
        }
        false
    }
}

/// An open file with its identity and its length at that moment.
type Opened = (File, FileId, u64);
/// Paths of the archives by the number in their name.
type Archives = BTreeMap<u64, PathBuf>;
/// Archives before a file in the chain, oldest first.
type Older = Vec<(u64, PathBuf)>;

pub struct AuditReader {
    active: PathBuf,
    /// See [`chain_order`]; `None` when the names increase along the chain.
    legacy_order: Option<Vec<u64>>,
}
impl AuditReader {
    /// Reader of the history that `appender` writes. The appender has verified
    /// the chain order of its archives at boot, so none is opened to find it;
    /// an appender opened without recovery has the order of the names.
    pub fn new(appender: &FjallAuditAppender) -> Self {
        let (active, legacy_order) = appender.history();
        Self {
            active: active.to_owned(),
            legacy_order: legacy_order.map(<[u64]>::to_vec),
        }
    }

    /// One page of the history, newest first; `None` starts at its end.
    ///
    /// Reads at most `byte_budget` bytes (capped at one MiB), with one
    /// exception: a page always gets on, so the window of its FIRST row grows
    /// until the row fits, up to one MiB plus a delimiter. A longer row is
    /// passed on the same page: it is read back to its beginning, MiB by MiB,
    /// and its record comes without the details. Only a row longer than any
    /// that the appender writes takes several pages and is counted instead.
    /// `bytes_read` counts all of it. Finding the files and their order reads
    /// no content. A zero budget or limit opens nothing, and one page opens at
    /// most 64 files.
    ///
    /// A file that cannot be opened or read is named in the page and skipped,
    /// also between two pages. A continuation is refused as stale when its
    /// file opens and is another or a shorter one, when the active file it is
    /// in has lost its name (its rest is in a new archive), or when no page
    /// can have written it.
    pub fn read_page(
        &self,
        continuation: Option<AuditContinuation>,
        filter: &AuditFilter,
        byte_budget: usize,
        limit: usize,
    ) -> io::Result<AuditPage> {
        let mut cursor = continuation.unwrap_or_default();
        cursor.check()?;
        let limits = PageLimits {
            filter,
            bytes: byte_budget.min(MAX_PAGE_BYTES),
            records: limit.min(MAX_PAGE_RECORDS),
        };
        let mut page = AuditPage::default();
        if page.is_full(&limits) {
            page.continuation = Some(cursor);
            return Ok(page);
        }
        let (mut opened, mut older) = self.files_of(&mut cursor)?;
        for files in 1.. {
            let read = match opened {
                Ok((mut file, id, length)) => {
                    cursor.bind(id, length)?;
                    page.read_file(&mut file, &mut cursor, &limits)
                }
                Err(error) => Err(error),
            };
            if read.is_err() {
                page.unreadable_files.push(cursor.file_name());
            } else if cursor.offset > 0 {
                page.continuation = Some(cursor);
                return Ok(page);
            }
            let Some((number, path)) = older.pop() else {
                return Ok(page);
            };
            cursor = AuditContinuation::at_archive(number);
            if page.is_full(&limits) || files == MAX_PAGE_FILES {
                page.continuation = Some(cursor);
                break;
            }
            opened = open_file(&path);
        }
        Ok(page)
    }

    pub async fn read_page_blocking(
        self: &Arc<Self>,
        continuation: Option<AuditContinuation>,
        filter: AuditFilter,
        byte_budget: usize,
        limit: usize,
    ) -> io::Result<AuditPage> {
        let reader = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            reader.read_page(continuation, &filter, byte_budget, limit)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// The file of the cursor, opened, and the archives before it. Every path
    /// comes from this listing.
    fn files_of(&self, cursor: &mut AuditContinuation) -> io::Result<(io::Result<Opened>, Older)> {
        let Some(current) = cursor.archive else {
            let (active, archives) = self.open_active()?;
            if cursor.file_id.is_none() {
                cursor.newest_archive = archives.keys().next_back().copied();
            } else if matches!(&active, Err(error) if error.kind() == io::ErrorKind::NotFound) {
                // Between the two steps of a rotation the rest of the file is
                // in an archive that is no part of this walk.
                return Err(stale());
            }
            let newest = cursor.newest_archive;
            let of_walk = archives
                .into_iter()
                .filter(|(number, _)| Some(*number) <= newest);
            return Ok((active, self.in_order(of_walk)));
        };
        let mut archives = self.archives()?;
        let opened = match archives.get(&current) {
            Some(path) => open_file(path),
            None => Err(io::ErrorKind::NotFound.into()),
        };
        // Pruned since the last page: its place in the order is still known.
        archives.entry(current).or_default();
        let mut older = self.in_order(archives);
        let place = older.iter().position(|(number, _)| *number == current);
        older.truncate(place.unwrap_or(0));
        Ok((opened, older))
    }

    fn in_order(&self, archives: impl IntoIterator<Item = (u64, PathBuf)>) -> Older {
        let numbered = archives
            .into_iter()
            .map(|(number, path)| (number, (number, path)))
            .collect();
        chain_order(numbered, self.legacy_order.as_deref())
    }

    /// The active file, and the archives of a moment at which it was active: a
    /// rotation between the two would show one file twice or not at all.
    fn open_active(&self) -> io::Result<(io::Result<Opened>, Archives)> {
        let mut tries = 3;
        loop {
            tries -= 1;
            let active = open_file(&self.active);
            let archives = self.archives()?;
            let settled = match &active {
                Ok((_, id, _)) => entry_id(&self.active).is_ok_and(|now| now == *id),
                Err(error) => error.kind() != io::ErrorKind::NotFound,
            };
            if settled || tries == 0 {
                return Ok((active, archives));
            }
        }
    }

    fn archives(&self) -> io::Result<Archives> {
        let directory = self.active.parent().unwrap_or(Path::new("."));
        let mut archives = Archives::new();
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            // A number out of range is no part of a chain: recovery refuses it.
            if let Ok(Some(number)) = archive_number(&path) {
                archives.insert(number, path);
            }
        }
        Ok(archives)
    }
}

fn open_file(path: &Path) -> io::Result<Opened> {
    let (file, id) = open_regular(path)?;
    let length = file.metadata()?.len();
    Ok((file, id, length))
}

fn read_at(file: &mut File, start: u64, mut bytes: &mut [u8], total: &mut usize) -> io::Result<()> {
    file.seek(SeekFrom::Start(start))?;
    while !bytes.is_empty() {
        match file.read(bytes) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                *total += n;
                bytes = &mut bytes[n..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn parse_record(bytes: &[u8]) -> Option<AuditRecord> {
    let line = std::str::from_utf8(bytes.strip_suffix(b"\n")?).ok()?;
    let p = parse_audit_projection(line).ok()?;
    if !is_one_value(&p.details_canonical_msgpack) {
        return None;
    }
    Some(record_of(p))
}

/// The record of a row of `length` bytes that begins with `head`.
fn parse_long_row(head: &[u8], length: u64) -> Option<AuditRecord> {
    let (first, details_at) = parse_audit_head(head)?;
    // Three bytes of the details are four characters of the row.
    let text = length.saturating_sub(details_at as u64 + CODES_BYTES + 1);
    Some(AuditRecord {
        left_out_details: text / 4 * 3 + text % 4 * 3 / 4,
        ..record_of(first)
    })
}

fn record_of(p: AuditProjection) -> AuditRecord {
    AuditRecord {
        seq: p.seq,
        time_ns: p.ts_ns,
        event: p.event,
        transport: p.transport,
        user: p.user,
        ip_subnet: p.ip_subnet,
        session_id_prefix: p.session_id_prefix,
        result: p.result,
        details_canonical_msgpack: p.details_canonical_msgpack,
        left_out_details: 0,
    }
}

/// Details are nothing or exactly one MessagePack value.
fn is_one_value(details: &[u8]) -> bool {
    let mut decoder = rmp_serde::Deserializer::new(io::Cursor::new(details));
    decoder.set_max_depth(MAX_DETAILS_DEPTH);
    details.is_empty()
        || (QueryValue::deserialize(&mut decoder).is_ok()
            && decoder.position() == details.len() as u64)
}

fn stale() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "audit continuation is stale or foreign",
    )
}
