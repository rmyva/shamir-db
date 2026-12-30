//! Bounded reverse reader for the durable audit appender's line format.
use crate::security::observability::logging::audit_appender::{
    archive_name, parse_audit_projection, probe_archive_handle,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const ACTIVE_NAME: &str = "audit.log";
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_PAGE_BYTES: usize = 1024 * 1024;
const MAX_PAGE_RECORDS: usize = 4096;

/// Snapshot metadata only. No path, raw lines, or authentication columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditContinuation {
    pub files: Vec<FileStamp>,
    pub file_index: usize,
    /// Exclusive end of the next backwards window.
    pub offset: u64,
    /// End of an already reported oversized row while seeking its start.
    pub discard_end: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStamp {
    pub name: String,
    pub length: u64,
    pub identity: Option<[u64; 2]>,
}

impl AuditContinuation {
    pub fn is_done(&self) -> bool {
        self.file_index == self.files.len()
    }
    fn advance(&mut self) {
        self.file_index += 1;
        self.offset = self.files.get(self.file_index).map_or(0, |f| f.length);
        self.discard_end = 0;
    }
    fn validate(&self, current: &[FileStamp]) -> io::Result<()> {
        let matches =
            self.files.len() == current.len()
                && self.files.iter().zip(current).all(|(a, b)| {
                    a.name == b.name && a.identity == b.identity && a.length <= b.length
                });
        let valid = match self.files.get(self.file_index) {
            Some(f) => {
                self.offset <= f.length
                    && (self.discard_end == 0
                        || (self.offset > 0
                            && self.offset < self.discard_end
                            && self.discard_end <= f.length))
            }
            None => self.is_done() && self.offset == 0 && self.discard_end == 0,
        };
        if !matches || !valid {
            return Err(invalid_data("audit continuation is stale or foreign"));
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditPage {
    pub records: Vec<AuditRecord>,
    pub continuation: AuditContinuation,
    pub bytes_read: usize,
    pub too_long_lines: u64,
    pub damaged_lines: u64,
    pub damaged_files: Vec<String>,
}

impl AuditPage {
    fn name_damage(&mut self, name: &str) {
        if self.damaged_files.last().is_none_or(|last| last != name) {
            self.damaged_files.push(name.to_owned());
        }
    }

    // A row is complete only at BOF or after a visible LF. Leave a partial
    // left edge for the next full window unless even a fresh page cannot fit it.
    fn consume(
        &mut self,
        bytes: &[u8],
        name: &str,
        filter: &AuditFilter,
        budget: usize,
        limit: usize,
    ) {
        let start = self.continuation.offset - bytes.len() as u64;
        let mut end = bytes.len();
        if self.continuation.discard_end != 0 {
            let Some(i) = bytes.iter().rposition(|b| *b == b'\n') else {
                self.continuation.offset = start;
                return;
            };
            end = i + 1;
            self.continuation.offset = start + end as u64;
            self.continuation.discard_end = 0;
        }
        while end > 0 && bytes.len() - end < budget && self.records.len() < limit {
            let before = if bytes[end - 1] == b'\n' {
                end - 1
            } else {
                end
            };
            let left = bytes[..before]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1);
            if left == 0 && start > 0 {
                if end > MAX_LINE_BYTES {
                    self.too_long_lines += 1;
                    self.name_damage(name);
                    self.continuation.discard_end = self.continuation.offset;
                    self.continuation.offset = start;
                }
                break;
            }
            if end - left > MAX_LINE_BYTES {
                self.too_long_lines += 1;
                self.name_damage(name);
            } else {
                match parse_record(&bytes[left..end]) {
                    Some(record) if filter.matches(&record) => self.records.push(record),
                    Some(_) => {}
                    None => {
                        self.damaged_lines += 1;
                        self.name_damage(name);
                    }
                }
            }
            end = left;
            self.continuation.offset = start + end as u64;
        }
    }
}

pub struct AuditReader {
    directory: PathBuf,
}
impl AuditReader {
    pub fn open(directory: impl AsRef<Path>) -> io::Result<Self> {
        let directory = directory.as_ref();
        check_directory(directory)?;
        Ok(Self {
            directory: directory.to_owned(),
        })
    }
    /// Only the first row may extend the window, up to one MiB plus a
    /// delimiter. `bytes_read` includes the extension. Archive ordering
    /// uses the appender's separate bounded sequence probe during discovery.
    pub fn read_page(
        &self,
        continuation: Option<AuditContinuation>,
        filter: &AuditFilter,
        byte_budget: usize,
        limit: usize,
    ) -> io::Result<AuditPage> {
        let current = discover_files(&self.directory)?;
        let cursor = if let Some(cursor) = continuation {
            cursor.validate(&current)?;
            cursor
        } else {
            AuditContinuation {
                offset: current.first().map_or(0, |f| f.length),
                files: current.clone(),
                file_index: 0,
                discard_end: 0,
            }
        };
        let mut page = AuditPage {
            records: Vec::new(),
            continuation: cursor,
            bytes_read: 0,
            too_long_lines: 0,
            damaged_lines: 0,
            damaged_files: Vec::new(),
        };
        let budget = byte_budget.min(MAX_PAGE_BYTES);
        let limit = limit.min(MAX_PAGE_RECORDS);
        let mut bytes = Vec::new();
        while page.records.len() < limit && page.bytes_read < budget && !page.continuation.is_done()
        {
            let index = page.continuation.file_index;
            // Paths always originate in this scan, never in caller-controlled state.
            let stamp = &current[index];
            let end = page.continuation.offset;
            if stamp.identity.is_none() {
                page.damaged_files.push(stamp.name.clone());
                page.continuation.advance();
                continue;
            }
            if end == 0 {
                page.continuation.advance();
                continue;
            }
            let count = end.min((budget - page.bytes_read) as u64) as usize;
            bytes.resize(count, 0);
            let extend = page.bytes_read == 0 && page.continuation.discard_end == 0;
            if read_window(
                &self.directory.join(&stamp.name),
                stamp,
                end,
                extend,
                &mut bytes,
                &mut page.bytes_read,
            )
            .is_err()
            {
                page.damaged_files.push(stamp.name.clone());
                page.continuation.advance();
                continue;
            }
            page.consume(&bytes, &stamp.name, filter, budget, limit);
            if page.continuation.offset == 0 {
                page.continuation.advance();
            }
        }
        page.damaged_files.sort_unstable();
        page.damaged_files.dedup();
        Ok(page)
    }
    pub async fn read_page_blocking(
        self: &std::sync::Arc<Self>,
        continuation: Option<AuditContinuation>,
        filter: AuditFilter,
        byte_budget: usize,
        limit: usize,
    ) -> io::Result<AuditPage> {
        let reader = std::sync::Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            reader.read_page(continuation, &filter, byte_budget, limit)
        })
        .await
        .map_err(io::Error::other)?
    }
}

fn read_window(
    path: &Path,
    stamp: &FileStamp,
    end: u64,
    extend: bool,
    bytes: &mut Vec<u8>,
    total: &mut usize,
) -> io::Result<()> {
    let (mut file, id, len) = open_regular(path)?;
    if Some(id) != stamp.identity || len < stamp.length {
        return Err(invalid_data("audit file changed"));
    }
    let initial = bytes.len();
    read_at(&mut file, end - initial as u64, bytes, total)?;
    // Look one byte farther for an exact fit, then double. Do not read
    // the suffix again or extend a later partial row on this page.
    while extend
        && (bytes.len() as u64) < end
        && bytes.len() <= MAX_LINE_BYTES
        && !bytes.strip_suffix(b"\n").unwrap_or(bytes).contains(&b'\n')
    {
        let old = bytes.len();
        let target = if old == initial { old + 1 } else { old * 2 };
        let size = end.min(target.min(MAX_LINE_BYTES + 1) as u64) as usize;
        let extra = size - old;
        bytes.resize(size, 0);
        bytes.copy_within(..old, extra);
        read_at(&mut file, end - size as u64, &mut bytes[..extra], total)?;
    }
    Ok(())
}

fn read_at(file: &mut File, start: u64, mut bytes: &mut [u8], total: &mut usize) -> io::Result<()> {
    file.seek(SeekFrom::Start(start))?;
    while !bytes.is_empty() {
        let n = file.read(bytes)?;
        if n == 0 {
            return Err(invalid_data("short audit read"));
        }
        *total += n;
        bytes = &mut bytes[n..];
    }
    Ok(())
}

fn check_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(invalid_data("not a real audit directory"));
    }
    Ok(())
}
fn discover_files(directory: &Path) -> io::Result<Vec<FileStamp>> {
    check_directory(directory)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let active = name == ACTIVE_NAME;
        let path = entry.path();
        let suffix = if active {
            0
        } else {
            let Ok(Some(n)) = archive_name(&path) else {
                continue;
            };
            n
        };
        let mut stamp = FileStamp {
            name,
            length: 0,
            identity: None,
        };
        let mut seq = None;
        if let Ok((mut file, id, len)) = open_regular(&path) {
            stamp.identity = Some(id);
            stamp.length = len;
            if !active {
                match probe_archive_handle(&mut file, &path) {
                    Ok(first) => seq = first,
                    Err(_) => {
                        stamp.identity = None;
                        stamp.length = 0;
                    }
                }
            }
        }
        // Unreadable entries have no trustworthy sequence. Report them
        // before the readable archives, never behind a page of history.
        files.push(((active, stamp.identity.is_none(), seq, suffix), stamp));
    }
    files.sort_unstable_by_key(|(key, _)| std::cmp::Reverse(*key));
    Ok(files.into_iter().map(|(_, stamp)| stamp).collect())
}

fn parse_record(bytes: &[u8]) -> Option<AuditRecord> {
    let line = std::str::from_utf8(bytes.strip_suffix(b"\n")?).ok()?;
    let p = parse_audit_projection(line).ok()?;
    Some(AuditRecord {
        seq: p.seq,
        time_ns: p.ts_ns,
        event: p.event,
        transport: p.transport,
        user: p.user,
        ip_subnet: p.ip_subnet,
        session_id_prefix: p.session_id_prefix,
        result: p.result,
        details_canonical_msgpack: p.details_canonical_msgpack,
    })
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}
fn open_regular(path: &Path) -> io::Result<(File, [u64; 2], u64)> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || is_link(&meta) {
        return Err(invalid_data("not a regular audit file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    options.custom_flags(0x20000 | 0x800); // O_NOFOLLOW | O_NONBLOCK
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    options.custom_flags(0x100 | 0x4); // Darwin/BSD O_NOFOLLOW | O_NONBLOCK
    #[cfg(windows)]
    options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || is_link(&opened) {
        return Err(invalid_data("invalid opened audit file"));
    }
    #[cfg(unix)]
    let id = [opened.dev(), opened.ino()];
    #[cfg(windows)]
    let id = super::file_reader::handle_id(&file)?;
    #[cfg(not(any(unix, windows)))]
    let id = Err(io::Error::from(io::ErrorKind::Unsupported))?;
    Ok((file, id, opened.len()))
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
