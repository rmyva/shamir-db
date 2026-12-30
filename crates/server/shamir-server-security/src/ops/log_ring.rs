//! Fixed-capacity lock-free log ring with monotonically increasing sequence ids.
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwapOption;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{DefaultFields, Writer};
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
    pub after_seq: Option<u64>,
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
            && self.after_seq.is_none_or(|seq| record.seq > seq)
    }
}

/// Bounded newest-first collection with monotonic event ids.
pub struct LogRing {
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
        Self {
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

    fn publish(&self, record: Arc<LogRecord>) {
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

    /// Return a fixed-window snapshot, newest first unless a cursor is supplied.
    pub fn read(&self, filter: &LogFilter, limit: usize) -> LogRingPage {
        let head = self.next_seq.load(Ordering::Relaxed).saturating_sub(1);
        let oldest = head.saturating_sub(self.slots.len() as u64);
        let mut records = Vec::new();
        let mut next_seq = filter
            .after_seq
            .map_or(oldest, |after| after.min(head).max(oldest));
        let lost = filter
            .after_seq
            .map_or(0, |after| oldest.saturating_sub(after));
        if let Some(after) = filter.after_seq {
            if limit > 0 && !self.slots.is_empty() {
                let mut seq = after.min(head).max(oldest);
                while seq < head && records.len() < limit.min(10_000) {
                    let wanted = seq.saturating_add(1);
                    let index = (wanted % self.slots.len() as u64) as usize;
                    let Some(record) = self.slots[index].load_full() else {
                        break;
                    };
                    if record.seq != wanted {
                        break;
                    }
                    seq = wanted;
                    if filter.matches(&record) {
                        records.push((*record).clone());
                    }
                }
                next_seq = seq;
            }
        } else if !self.slots.is_empty() {
            // Scan the whole window even after filling the page. Descending,
            // the lowest publication gap sets the end of the contiguous prefix.
            next_seq = head;
            for seq in (oldest.saturating_add(1)..=head).rev() {
                let index = (seq % self.slots.len() as u64) as usize;
                match self.slots[index].load_full() {
                    Some(record) if record.seq == seq => {
                        if records.len() < limit.min(10_000) && filter.matches(&record) {
                            records.push((*record).clone());
                        }
                    }
                    _ => next_seq = seq - 1,
                }
            }
        }
        LogRingPage {
            records,
            lost,
            next_seq,
        }
    }
}

/// A filtered page from the in-memory ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRingPage {
    pub records: Vec<LogRecord>,
    pub lost: u64,
    pub next_seq: u64,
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
            |text| DefaultFields::new().format_fields(Writer::new(text), event),
        );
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
