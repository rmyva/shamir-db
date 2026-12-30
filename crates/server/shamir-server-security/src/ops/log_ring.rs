//! Fixed-capacity lock-free log ring with monotonically increasing sequence ids.
use std::fmt::{self, Write as FmtWrite};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwapOption;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

const MAX_LINE_BYTES: usize = 4096;
const DEFAULT_LINES: usize = 1024;
// Payload ceiling: 1024 slots × 4096 bytes = 4 MiB (plus small slot metadata).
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
        Self::new(DEFAULT_LINES, MAX_LINE_BYTES * DEFAULT_LINES)
    }
}

/// Process-wide ring shared by logging and operator reads.
pub fn global_log_ring() -> Arc<LogRing> {
    Arc::clone(GLOBAL_RING.get_or_init(|| Arc::new(LogRing::default())))
}

impl LogRing {
    /// Capacity is bounded to 1024 slots, each with records capped at 4096 bytes.
    pub fn new(max_lines: usize, _max_bytes: usize) -> Self {
        let max_lines = max_lines.min(DEFAULT_LINES);
        let slots: Box<[ArcSwapOption<LogRecord>]> =
            (0..max_lines).map(|_| ArcSwapOption::empty()).collect();
        Self {
            next_seq: AtomicU64::new(1),
            slots,
        }
    }

    /// Append a record to the bounded, lock-free tracing ring.
    pub fn push(&self, time_ns: u64, level: LogLevel, target: &str, message: &str) -> u64 {
        self.push_bounded(time_ns, level, target, message, false)
    }

    fn push_bounded(
        &self,
        time_ns: u64,
        level: LogLevel,
        target: &str,
        message: &str,
        message_truncated: bool,
    ) -> u64 {
        let target_limit = MAX_LINE_BYTES.saturating_sub(40);
        let (target, target_truncated) = bounded_text(target, target_limit);
        let message_limit = MAX_LINE_BYTES.saturating_sub(target.len() + 40);
        let (mut message, truncated) = bounded_text(message, message_limit);
        if message_truncated && !truncated {
            let marker = "...[truncated]";
            let suffix = &marker[..marker.len().min(message_limit)];
            let mut end = message
                .len()
                .min(message_limit.saturating_sub(suffix.len()));
            while !message.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            message.truncate(end);
            message.push_str(suffix);
        }
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let record = Arc::new(LogRecord {
            seq,
            time_ns,
            level,
            target,
            message,
            truncated: target_truncated || truncated || message_truncated,
        });
        self.publish(record);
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

/// Tracing layer for the process-wide operator ring. Apply masking in the subscriber layer filter.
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
        let mut visitor = MessageVisitor::new();
        event.record(&mut visitor);
        let (message, truncated) = visitor.finish();
        self.ring.push_bounded(
            now_ns(),
            LogLevel::from_tracing(metadata.level()),
            metadata.target(),
            &message,
            truncated,
        );
    }
}

struct BoundedText {
    text: String,
    limit: usize,
    truncated: bool,
}

impl BoundedText {
    fn new(limit: usize) -> Self {
        Self {
            text: String::with_capacity(limit),
            limit,
            truncated: false,
        }
    }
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

struct MessageVisitor {
    message: BoundedText,
    fields: BoundedText,
}

impl MessageVisitor {
    fn new() -> Self {
        Self {
            message: BoundedText::new(MAX_LINE_BYTES),
            fields: BoundedText::new(MAX_LINE_BYTES),
        }
    }

    fn record_value(&mut self, key: &str, write_value: impl FnOnce(&mut BoundedText)) {
        let output = if key == "message" {
            &mut self.message
        } else {
            &mut self.fields
        };
        if output.truncated || (!output.text.is_empty() && output.write_str(" ").is_err()) {
            return;
        }
        if key != "message" && write!(output, "{key}=").is_err() {
            return;
        }
        write_value(output);
    }

    fn finish(self) -> (String, bool) {
        let mut combined = BoundedText::new(MAX_LINE_BYTES);
        if !self.message.text.is_empty() {
            let _ = combined.write_str(&self.message.text);
        }
        if !self.fields.text.is_empty() {
            if !combined.text.is_empty() {
                let _ = combined.write_str(" ");
            }
            let _ = combined.write_str(&self.fields.text);
        }
        let truncated = combined.truncated || self.message.truncated || self.fields.truncated;
        let marker = "...[truncated]";
        if truncated && !combined.text.ends_with(marker) {
            let suffix = &marker[..marker.len().min(combined.limit)];
            let mut end = combined.limit.saturating_sub(suffix.len());
            while !combined.text.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            combined.text.truncate(end);
            combined.text.push_str(suffix);
        }
        (combined.text, truncated)
    }
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.record_value(field.name(), |output| {
            let _ = write!(output, "{value:?}");
        });
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_value(field.name(), |output| {
            let _ = output.write_str(value);
        });
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record_value(field.name(), |output| {
            let _ = write!(output, "{value}");
        });
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record_value(field.name(), |output| {
            let _ = write!(output, "{value}");
        });
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.record_value(field.name(), |output| {
            let _ = write!(output, "{value}");
        });
    }
}

fn bounded_text(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let suffix = "...[truncated]";
    let suffix_len = suffix.len().min(max_bytes);
    let suffix = &suffix[..suffix_len];
    let mut bounded = String::with_capacity(max_bytes);
    let mut end = max_bytes.saturating_sub(suffix_len).min(text.len());
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    bounded.push_str(&text[..end]);
    bounded.push_str(suffix);
    (bounded, true)
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_nanos().min(u64::MAX as u128) as u64
        })
}
