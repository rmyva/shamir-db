//! Bounded reverse reader for the configured diagnostic log file.

use std::fs::{self, File};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::regular_file::{entry_id, open_regular, FileId};
use super::{LogFilter, LogLevel};
use crate::config::LoggingConfig;

const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_READ_BYTES: usize = 1024 * 1024;
const MAX_PAGE_LINES: usize = 10_000;

/// Change that makes a continuation unsafe to apply to the current path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChange {
    Rotated,
    Unavailable,
}

/// Numeric continuation; clients return these values unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileContinuation {
    pub offset: u64,
    pub file_id: [u64; 2],
}

/// One parsed line from the configured file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLogRecord {
    pub offset: u64,
    pub time_ns: Option<u64>,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

/// Bounded result from a file read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLogPage {
    pub records: Vec<FileLogRecord>,
    pub continuation: FileContinuation,
    pub bytes_read: usize,
    pub damaged_lines: u64,
    pub too_long_lines: u64,
    pub change: Option<FileChange>,
}

/// The configured log file. The logger follows a link in the configured path,
/// so the links are resolved once, when the server starts; one that takes the
/// place of the file later is refused.
#[derive(Debug, Clone)]
pub struct LogFileSource {
    path: PathBuf,
}

impl LogFileSource {
    /// Call once at the start of the server, after the logger has opened the
    /// file. [`io::ErrorKind::NotFound`] means that there is no log file; a pipe
    /// or a device, from which no line comes back, is refused with
    /// [`io::ErrorKind::InvalidInput`].
    pub fn resolve(config: &LoggingConfig) -> io::Result<Self> {
        let path = config.file.as_deref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "configured log file is disabled")
        })?;
        let path = fs::canonicalize(path)?;
        entry_id(&path)?;
        Ok(Self { path })
    }

    /// Opens the file that has the name now; after a rotation that is another
    /// one, so open a reader for every request.
    pub fn open(&self) -> io::Result<LogFileReader> {
        LogFileReader::open(&self.path)
    }
}

/// Data reads stay anchored to the original handle, even after replacement.
pub struct LogFileReader {
    path: PathBuf,
    file: File,
    identity: FileId,
}

impl LogFileReader {
    pub(super) fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let (file, identity) = open_regular(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            identity,
        })
    }

    /// One page of the file, newest first; `None` starts at its present end, and
    /// an offset of zero in the continuation means that all of it was read.
    ///
    /// Reads at most `byte_budget` bytes (capped at one MiB), with one
    /// exception: a page always gets on, so the window of its FIRST line grows
    /// until the line fits, up to 64 KiB plus one byte. `bytes_read` counts all
    /// of it. A longer line is skipped and counted once in `too_long_lines`. A
    /// zero budget or limit reads nothing.
    pub fn read_page(
        &self,
        continuation: Option<FileContinuation>,
        filter: &LogFilter,
        byte_budget: usize,
        limit: usize,
    ) -> io::Result<FileLogPage> {
        let len = self.file.metadata()?.len();
        let cursor = continuation.unwrap_or(FileContinuation {
            offset: len,
            file_id: self.identity,
        });
        let mut page = FileLogPage {
            records: Vec::new(),
            continuation: cursor,
            bytes_read: 0,
            damaged_lines: 0,
            too_long_lines: 0,
            change: None,
        };
        if cursor.file_id != self.identity || cursor.offset > len {
            page.change = Some(FileChange::Rotated);
            return Ok(page);
        }
        page.change = match entry_id(&self.path) {
            Ok(id) if id == self.identity => None,
            Ok(_) => Some(FileChange::Rotated),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => Some(FileChange::Rotated),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(FileChange::Unavailable),
            Err(error) => return Err(error),
        };
        let end = cursor.offset;
        let budget = byte_budget.min(MAX_READ_BYTES);
        if page.change.is_some() || end == 0 || budget == 0 || limit == 0 {
            return Ok(page);
        }
        let mut start = end.saturating_sub(budget as u64);
        let mut bytes = vec![0; (end - start) as usize];
        page.bytes_read = read_exact_at(&self.file, &mut bytes, start)?;
        if page.bytes_read != bytes.len() {
            page.change = Some(FileChange::Rotated);
            return Ok(page);
        }
        // The last LF belongs to the newest line, not to its predecessor.
        let skipping = end < len && !bytes.ends_with(b"\n");
        while start > 0 {
            let content = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
            if skipping || bytes.len() > MAX_LINE_BYTES || content.contains(&b'\n') {
                break;
            }
            // Grow geometrically only for the first record. Inspect one extra
            // byte first so a line exactly as wide as the window is cheap.
            let target = if bytes.len() == budget {
                budget + 1
            } else {
                bytes.len() * 2
            };
            let lower = end.saturating_sub(target.min(MAX_LINE_BYTES + 1) as u64);
            let extra = (start - lower) as usize;
            bytes.resize(bytes.len() + extra, 0);
            bytes.copy_within(..page.bytes_read, extra);
            page.bytes_read += read_exact_at(&self.file, &mut bytes[..extra], lower)?;
            start = lower;
            if page.bytes_read != bytes.len() {
                page.change = Some(FileChange::Rotated);
                return Ok(page);
            }
        }
        let mut right = bytes.len();
        while right > 0 && end - page.continuation.offset < budget as u64 {
            let complete = bytes[right - 1] == b'\n';
            let search_end = right - usize::from(complete);
            let previous = bytes[..search_end].iter().rposition(|&byte| byte == b'\n');
            if previous.is_none() && start > 0 {
                if right == bytes.len() {
                    // No LF in a full maximum-size probe. Skip its prefix on
                    // later pages (a non-LF end below EOF), counting only here.
                    if !skipping {
                        page.too_long_lines += 1;
                    }
                    page.continuation.offset = start;
                }
                // Otherwise leave this fragment for the next full window.
                break;
            }
            let left = previous.map_or(0, |index| index + 1);
            let offset = start
                .checked_add(left as u64)
                .ok_or_else(|| io::Error::other("offset overflow"))?;
            page.continuation.offset = offset;
            let line = &bytes[left..right];
            right = left;
            if !complete && skipping {
                continue;
            }
            if line.len() > MAX_LINE_BYTES {
                page.too_long_lines += 1;
                continue;
            }
            let record = std::str::from_utf8(line)
                .ok()
                .filter(|_| complete)
                .and_then(|text| parse_line(offset, text.trim_end_matches(['\r', '\n'])));
            match record {
                Some(record) if file_filter_matches(filter, &record) => {
                    page.records.push(record);
                    if page.records.len() >= limit.min(MAX_PAGE_LINES) {
                        break;
                    }
                }
                Some(_) => (),
                None => page.damaged_lines += 1,
            }
        }
        Ok(page)
    }

    /// Run file I/O on Tokio's blocking pool.
    pub async fn read_page_blocking(
        self: &Arc<Self>,
        continuation: Option<FileContinuation>,
        filter: LogFilter,
        byte_budget: usize,
        limit: usize,
    ) -> io::Result<FileLogPage> {
        let reader = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            reader.read_page(continuation, &filter, byte_budget, limit)
        })
        .await
        .map_err(io::Error::other)?
    }
}

fn file_filter_matches(filter: &LogFilter, record: &FileLogRecord) -> bool {
    filter
        .min_level
        .is_none_or(|minimum| record.level >= minimum)
        && filter
            .target_prefix
            .as_ref()
            .is_none_or(|prefix| record.target.starts_with(prefix))
        && filter
            .substring
            .as_ref()
            .is_none_or(|substring| record.message.contains(substring))
        && filter
            .from_time_ns
            .is_none_or(|time| record.time_ns.is_some_and(|actual| actual >= time))
        && filter
            .through_time_ns
            .is_none_or(|time| record.time_ns.is_some_and(|actual| actual <= time))
}

fn parse_line(offset: u64, line: &str) -> Option<FileLogRecord> {
    let (timestamp, rest) = line.split_once(char::is_whitespace)?;
    let time_ns = Some(parse_timestamp_ns(timestamp)?);
    let level_line = rest.trim_start();
    let (level_name, rest) = level_line.split_once(char::is_whitespace)?;
    let rest = skip_spans(rest.trim_start());
    let level = match level_name {
        "ERROR" => LogLevel::Error,
        "WARN" => LogLevel::Warn,
        "INFO" => LogLevel::Info,
        "DEBUG" => LogLevel::Debug,
        "TRACE" => LogLevel::Trace,
        _ => return None,
    };
    let (target, message) = rest.split_once(": ")?;
    if target.is_empty() {
        return None;
    }
    Some(FileLogRecord {
        offset,
        time_ns,
        level,
        target: target.to_owned(),
        message: message.to_owned(),
    })
}

/// Drops the spans that the log prints before the target,
/// `name{field=value}:name{field=value}: `. A span without fields looks like a
/// target and stays, and so does one whose braces do not match.
fn skip_spans(line: &str) -> &str {
    let mut rest = line;
    while let Some(open) = rest
        .find(|c: char| c == '{' || c.is_whitespace())
        .filter(|&at| rest[at..].starts_with('{'))
    {
        let mut depth = 0usize;
        let mut quoted = false;
        let mut escaped = false;
        let close = rest[open..].find(|c: char| {
            match c {
                _ if escaped => escaped = false,
                '\\' if quoted => escaped = true,
                '"' => quoted = !quoted,
                '{' if !quoted => depth += 1,
                '}' if !quoted => depth -= 1,
                _ => {}
            }
            depth == 0
        });
        match close.and_then(|close| rest[open + close..].strip_prefix("}:")) {
            Some(after) => rest = after,
            None => return line,
        }
    }
    rest.trim_start()
}

fn parse_timestamp_ns(timestamp: &str) -> Option<u64> {
    let timestamp = timestamp.strip_suffix('Z').unwrap_or(timestamp);
    if timestamp.len() < 19 || timestamp.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let (date, time) = timestamp.split_once('T')?;
    let mut date_parts = date.split('-');
    let year = date_parts.next()?.parse::<i64>().ok()?;
    let month = date_parts.next()?.parse::<i64>().ok()?;
    let day = date_parts.next()?.parse::<i64>().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days_in_month = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day > days_in_month {
        return None;
    }
    let mut time_parts = time.split(':');
    let hour = time_parts.next()?.parse::<i64>().ok()?;
    let minute = time_parts.next()?.parse::<i64>().ok()?;
    let seconds = time_parts.next()?;
    if time_parts.next().is_some() || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return None;
    }
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    if fraction.len() > 9
        || fraction.is_empty() && seconds.contains('.')
        || fraction.bytes().any(|byte| !byte.is_ascii_digit())
    {
        return None;
    }
    let second = whole.parse::<i64>().ok()?;
    if !(0..=60).contains(&second) {
        return None;
    }
    let nanos = if fraction.is_empty() {
        0
    } else {
        fraction
            .parse::<u64>()
            .ok()?
            .checked_mul(10u64.checked_pow(u32::try_from(9 - fraction.len()).ok()?)?)?
    };
    let parsed_year = i128::from(year);
    let month = i128::from(month);
    let day = i128::from(day);
    let hour = i128::from(hour);
    let minute = i128::from(minute);
    let second = i128::from(second);
    let adjusted_year = parsed_year.checked_sub(i128::from(month <= 2))?;
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year.checked_sub(era.checked_mul(400)?)?;
    let shifted_month = month.checked_add(if month > 2 { -3 } else { 9 })?;
    let day_of_year = (153i128.checked_mul(shifted_month)?.checked_add(2)? / 5)
        .checked_add(day)?
        .checked_sub(1)?;
    let day_of_era = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era / 4)?
        .checked_sub(year_of_era / 100)?
        .checked_add(day_of_year)?;
    let days = era
        .checked_mul(146097)?
        .checked_add(day_of_era)?
        .checked_sub(719468)?;
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(hour.checked_mul(3600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?;
    let nanoseconds = u64::try_from(seconds).ok()?.checked_mul(1_000_000_000)?;
    nanoseconds.checked_add(nanos)
}

fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut read = 0usize;
    while read < buffer.len() {
        let position = offset
            .checked_add(read as u64)
            .ok_or_else(|| io::Error::other("offset overflow"))?;
        match read_at(file, &mut buffer[read..], position) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(read)
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    file.read_at(buffer, offset)
}

#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    file.seek_read(buffer, offset)
}
