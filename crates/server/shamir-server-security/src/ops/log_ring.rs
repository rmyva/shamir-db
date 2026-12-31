//! Fixed-capacity lock-free log ring with monotonically increasing sequence ids.
use std::error::Error;
use std::fmt::{self, Write};
use std::iter::successors;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwapOption;
use shamir_connect::common::crypto::try_random_bytes;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::field::{RecordFields, VisitOutput};
use tracing_subscriber::fmt::format::{DefaultVisitor, Writer};
use tracing_subscriber::fmt::FormatFields;
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

// Payload ceiling: 1024 slots × 4096 bytes = 4 MiB (plus small slot metadata).
const MAX_LINES: usize = 1024;
const MAX_LINE_BYTES: usize = 4096;
/// Part of a line that its numbers and flags take.
const LINE_OVERHEAD: usize = 40;
const CUT_MARK: &str = "...[truncated]";
static GLOBAL_RING: OnceLock<Arc<LogRing>> = OnceLock::new();

/// Ordered tracing severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    fn from_tracing(level: &tracing::Level) -> Self {
        match *level {
            tracing::Level::ERROR => Self::Error,
            tracing::Level::WARN => Self::Warn,
            tracing::Level::INFO => Self::Info,
            tracing::Level::DEBUG => Self::Debug,
            tracing::Level::TRACE => Self::Trace,
        }
    }
}

/// Bounded tracing line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    pub seq: u64,
    pub time_ns: u64,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
    pub truncated: bool,
}

/// Query filters shared by ring and file readers.
#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    pub min_level: Option<LogLevel>,
    pub target_prefix: Option<String>,
    pub substring: Option<String>,
    /// Earliest event time accepted; unknown file timestamps are excluded.
    pub from_time_ns: Option<u64>,
    /// Latest event time accepted; unknown file timestamps are excluded.
    pub through_time_ns: Option<u64>,
}

impl LogFilter {
    fn matches(&self, record: &LogRecord) -> bool {
        self.min_level.is_none_or(|level| record.level >= level)
            && self
                .target_prefix
                .as_ref()
                .is_none_or(|prefix| record.target.starts_with(prefix))
            && self
                .substring
                .as_ref()
                .is_none_or(|text| record.message.contains(text))
            && self.from_time_ns.is_none_or(|time| record.time_ns >= time)
            && self
                .through_time_ns
                .is_none_or(|time| record.time_ns <= time)
    }
}

/// Bounded newest-first collection with monotonic event ids.
pub struct LogRing {
    id: u64,
    next_seq: AtomicU64,
    slots: Box<[ArcSwapOption<LogRecord>]>,
}

impl Default for LogRing {
    fn default() -> Self {
        Self::new(MAX_LINES)
    }
}

/// Process-wide ring shared by logging and operator reads.
pub fn global_log_ring() -> Arc<LogRing> {
    Arc::clone(GLOBAL_RING.get_or_init(|| Arc::new(LogRing::default())))
}

impl LogRing {
    /// At most 1024 slots, each for a line of at most 4096 bytes.
    pub fn new(lines: usize) -> Self {
        let slots: Box<[ArcSwapOption<LogRecord>]> = (0..lines.min(MAX_LINES))
            .map(|_| ArcSwapOption::empty())
            .collect();
        let mut id = [0; 8];
        let id = match try_random_bytes(&mut id) {
            Ok(()) => u64::from_le_bytes(id),
            // Logging starts without entropy, too; the time still differs.
            Err(_) => now_ns(),
        };
        Self {
            id,
            next_seq: AtomicU64::new(1),
            slots,
        }
    }

    /// Append a record to the bounded, lock-free tracing ring.
    pub fn push(&self, time_ns: u64, level: LogLevel, target: &str, message: &str) -> u64 {
        self.push_with(time_ns, level, target, |text| text.write_str(message))
    }

    /// `write` writes the message into a text that stops at the limit.
    fn push_with(
        &self,
        time_ns: u64,
        level: LogLevel,
        target: &str,
        write: impl FnOnce(&mut BoundedText) -> fmt::Result,
    ) -> u64 {
        let limit = MAX_LINE_BYTES - LINE_OVERHEAD;
        let (target, target_cut) = bounded(limit, |text| text.write_str(target));
        let (message, message_cut) = bounded(limit - target.len(), write);
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        self.publish(Arc::new(LogRecord {
            seq,
            time_ns,
            level,
            target,
            message,
            truncated: target_cut || message_cut,
        }));
        seq
    }

    pub(super) fn publish(&self, record: Arc<LogRecord>) {
        let Some(slot_count) = u64::try_from(self.slots.len())
            .ok()
            .filter(|count| *count > 0)
        else {
            return;
        };
        let index = (record.seq % slot_count) as usize;
        let slot = &self.slots[index];
        loop {
            let current = slot.load_full();
            if current.as_ref().is_some_and(|old| old.seq >= record.seq) {
                return;
            }
            let previous = slot.compare_and_swap(&current, Some(Arc::clone(&record)));
            let unchanged = match (previous.as_ref(), current.as_ref()) {
                (None, None) => true,
                (Some(previous), Some(current)) => Arc::ptr_eq(previous, current),
                (None, Some(_)) | (Some(_), None) => false,
            };
            if unchanged {
                return;
            }
        }
    }

    /// Return a fixed-window snapshot: newest first without a cursor, oldest
    /// first after one.
    pub fn read(&self, filter: &LogFilter, after: Option<LogCursor>, limit: usize) -> LogRingPage {
        let head = self.next_seq.load(Ordering::Relaxed).saturating_sub(1);
        self.read_at(head, filter, after, limit)
    }

    /// [`Self::read`] with the newest number as it was read; writers may have
    /// moved on since.
    pub(super) fn read_at(
        &self,
        head: u64,
        filter: &LogFilter,
        after: Option<LogCursor>,
        limit: usize,
    ) -> LogRingPage {
        let count = self.slots.len() as u64;
        let oldest = head.saturating_sub(count);
        let restarted = after.is_some_and(|cursor| cursor.ring_id != self.id);
        let after = after.map(|cursor| if restarted { 0 } else { cursor.seq });
        let mut records = Vec::new();
        let mut next_seq = after.map_or(oldest, |after| after.clamp(oldest, head));
        let lost = after.map_or(0, |after| oldest.saturating_sub(after));
        if after.is_some() {
            while count > 0 && next_seq < head && records.len() < limit {
                let wanted = next_seq + 1;
                // A line that is still being written, or evicted since `head`
                // was read; the next read counts the latter as lost.
                let Some(record) = self.slots[(wanted % count) as usize]
                    .load_full()
                    .filter(|record| record.seq == wanted)
                else {
                    break;
                };
                next_seq = wanted;
                if filter.matches(&record) {
                    records.push((*record).clone());
                }
            }
        } else if count > 0 {
            // Scan the whole window even after filling the page. Descending,
            // the lowest publication gap sets the end of the contiguous prefix.
            next_seq = head;
            for seq in (oldest + 1..=head).rev() {
                match self.slots[(seq % count) as usize].load_full() {
                    Some(record) if record.seq == seq => {
                        if records.len() < limit && filter.matches(&record) {
                            records.push((*record).clone());
                        }
                    }
                    // Evicted since `head` was read: it was there, no gap.
                    Some(record) if record.seq > seq => {}
                    _ => next_seq = seq - 1,
                }
            }
        }
        LogRingPage {
            records,
            lost,
            cursor: LogCursor {
                ring_id: self.id,
                seq: next_seq,
            },
            restarted,
        }
    }
}

/// Position in one ring. The numbers start again with every process, so a
/// number without its ring means nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogCursor {
    pub ring_id: u64,
    pub seq: u64,
}

/// A filtered page from the in-memory ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRingPage {
    pub records: Vec<LogRecord>,
    /// Lines after the given cursor that this ring no longer holds.
    pub lost: u64,
    /// Where the next read goes on.
    pub cursor: LogCursor,
    /// The given cursor is of another ring: the server was restarted. The page
    /// starts at the oldest line; what the ring before held is not counted.
    pub restarted: bool,
}

/// Tracing layer that fills the ring. Install it with the filter of the log
/// output, so that both hold the same lines.
pub struct LogRingLayer {
    ring: Arc<LogRing>,
}

impl LogRingLayer {
    pub fn new(ring: Arc<LogRing>) -> Self {
        Self { ring }
    }
}

impl<S: Subscriber> Layer<S> for LogRingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let origin = log_crate_target(event);
        self.ring.push_with(
            now_ns(),
            LogLevel::from_tracing(metadata.level()),
            origin.as_deref().unwrap_or(metadata.target()),
            // The formatter of the log itself, so that both print the same.
            |text| LogLineFields.format_fields(Writer::new(text), event),
        );
    }
}

/// How the log and the ring print the fields of a line: as `tracing` does, but
/// with the control characters of every value escaped. A text of a request, which
/// a value may repeat, can then neither begin a line of its own nor steer the
/// terminal.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogLineFields;

impl<'writer> FormatFields<'writer> for LogLineFields {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'writer>, fields: R) -> fmt::Result {
        let mut line = LineVisitor(DefaultVisitor::new(writer, true));
        fields.record(&mut line);
        line.0.finish()
    }
}

struct LineVisitor<'writer>(DefaultVisitor<'writer>);

impl Visit for LineVisitor<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.record_debug(field, &format_args!("{value}"));
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_error(&mut self, field: &Field, value: &(dyn Error + 'static)) {
        let chain: Vec<String> = successors(Some(value), |&error| error.source())
            .map(ToString::to_string)
            .collect();
        self.record_debug(field, &format_args!("{}", chain.join(": ")));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.record_debug(field, &OneLine(value));
    }
}

/// Prints a value with its control characters escaped, as it comes: nothing is
/// built of a value that the line has no room for.
struct OneLine<'a>(&'a dyn fmt::Debug);

impl fmt::Debug for OneLine<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(ControlEscaper(out), "{:?}", self.0)
    }
}

struct ControlEscaper<'a, 'b>(&'a mut fmt::Formatter<'b>);

impl fmt::Write for ControlEscaper<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut rest = text;
        while let Some(at) = rest.find(char::is_control) {
            self.0.write_str(&rest[..at])?;
            let mut from = rest[at..].chars();
            if let Some(control) = from.next() {
                write!(self.0, "{}", control.escape_debug())?;
            }
            rest = from.as_str();
        }
        self.0.write_str(rest)
    }
}

/// Target of an event that came through the `log` crate, where the log prints
/// the origin of the record and not the name of the bridge.
fn log_crate_target(event: &Event<'_>) -> Option<String> {
    if event.metadata().target() != "log" {
        return None;
    }
    let mut origin = LogCrateTarget(None);
    event.record(&mut origin);
    origin.0
}

struct LogCrateTarget(Option<String>);

impl Visit for LogCrateTarget {
    fn record_debug(&mut self, _field: &Field, _value: &dyn fmt::Debug) {}

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "log.target" {
            self.0 = Some(value.to_owned());
        }
    }
}

/// Text that refuses what goes beyond its limit, so that nothing longer is
/// ever built.
struct BoundedText {
    text: String,
    limit: usize,
    truncated: bool,
}

impl fmt::Write for BoundedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.truncated {
            return Err(fmt::Error);
        }
        let remaining = self.limit.saturating_sub(self.text.len());
        let mut end = remaining.min(text.len());
        while !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        self.text.push_str(&text[..end]);
        if end < text.len() {
            self.truncated = true;
            return Err(fmt::Error);
        }
        Ok(())
    }
}

/// The written text, cut at a character and marked when it met the limit.
fn bounded(limit: usize, write: impl FnOnce(&mut BoundedText) -> fmt::Result) -> (String, bool) {
    let mut out = BoundedText {
        text: String::new(),
        limit,
        truncated: false,
    };
    // An error is the limit or a value that cannot be printed; what was
    // written before it stays.
    let _ = write(&mut out);
    let BoundedText {
        mut text,
        truncated,
        ..
    } = out;
    if truncated {
        let mark = &CUT_MARK[..CUT_MARK.len().min(limit)];
        let mut end = text.len().min(limit - mark.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(mark);
    }
    text.shrink_to_fit();
    (text, truncated)
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_nanos().min(u64::MAX as u128) as u64
        })
}
