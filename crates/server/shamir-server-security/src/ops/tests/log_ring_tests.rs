use crate::config::LoggingConfig;
use crate::logging::LogMask;
use crate::ops::{
    LogCursor, LogFileReader, LogFileSource, LogFilter, LogLevel, LogLineFields, LogRecord,
    LogRing, LogRingLayer, LogRingPage,
};
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use tracing_subscriber::filter::{filter_fn, LevelFilter};
use tracing_subscriber::prelude::*;

fn seqs(page: &LogRingPage) -> Vec<u64> {
    page.records.iter().map(|record| record.seq).collect()
}

/// The cursor after line `seq` of this ring.
fn after(ring: &LogRing, seq: u64) -> Option<LogCursor> {
    let page = ring.read(&LogFilter::default(), None, 0);
    Some(LogCursor { seq, ..page.cursor })
}

#[test]
fn eviction_and_after_cursor_report_lost_lines() {
    let ring = LogRing::new(2);
    ring.push(1, LogLevel::Info, "test", "one");
    ring.push(2, LogLevel::Warn, "test", "two");
    let third = ring.push(3, LogLevel::Error, "test", "three");
    let page = ring.read(&LogFilter::default(), None, 10);
    assert_eq!(
        page.records
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        vec![third, third - 1]
    );
    assert_eq!(page.lost, 0);
    let overflow = LogRing::new(2);
    for message in ["one", "two", "three", "four"] {
        overflow.push(1, LogLevel::Info, "test", message);
    }
    let newest = overflow.read(&LogFilter::default(), None, 10);
    assert_eq!(
        newest
            .records
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        vec![4, 3]
    );
    assert_eq!(newest.lost, 0);
    let cursor_page = overflow.read(&LogFilter::default(), after(&overflow, 0), 10);
    assert_eq!(
        cursor_page
            .records
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(cursor_page.lost, 2);
    assert_eq!(cursor_page.cursor.seq, 4);
    assert!(!cursor_page.restarted);
    let next = overflow.read(&LogFilter::default(), Some(cursor_page.cursor), 10);
    assert!(next.records.is_empty());
    assert_eq!(next.cursor, cursor_page.cursor);
}

/// Line 5 takes the slot of line 1 after the reader has read the head.
#[test]
fn a_line_evicted_during_a_newest_read_is_no_gap() {
    let ring = LogRing::new(4);
    for message in ["one", "two", "three", "four", "five"] {
        ring.push(1, LogLevel::Info, "test", message);
    }
    let page = ring.read_at(4, &LogFilter::default(), None, 10);
    assert_eq!(seqs(&page), [4, 3, 2]);
    assert_eq!(page.cursor.seq, 4);
    let follow = ring.read(&LogFilter::default(), Some(page.cursor), 10);
    assert_eq!(seqs(&follow), [5]);
    assert_eq!(follow.lost, 0);
    // Forwards the page stops there, and the next one counts the line.
    let first = ring.read_at(4, &LogFilter::default(), after(&ring, 0), 10);
    assert_eq!((seqs(&first), first.lost), (vec![], 0));
    let second = ring.read(&LogFilter::default(), Some(first.cursor), 10);
    assert_eq!((seqs(&second), second.lost), (vec![2, 3, 4, 5], 1));
}

/// A number is taken before its line is stored; the head already counts it.
#[test]
fn a_line_that_is_still_being_written_ends_the_page() {
    // The slot of the missing line is empty, or holds the line before it.
    for (slots, written) in [(4, 3), (3, 4)] {
        let ring = LogRing::new(slots);
        for _ in 0..written {
            ring.push(1, LogLevel::Info, "test", "line");
        }
        let newest = ring.read_at(written + 1, &LogFilter::default(), None, 10);
        assert_eq!(newest.cursor.seq, written);
        let follow = ring.read_at(
            written + 1,
            &LogFilter::default(),
            after(&ring, written - 1),
            10,
        );
        assert_eq!(seqs(&follow), [written]);
        assert_eq!((follow.cursor.seq, follow.lost), (written, 0));
    }
}

#[test]
fn an_overtaken_writer_does_not_put_an_old_line_over_a_newer_one() {
    let ring = LogRing::new(2);
    for message in ["one", "two", "three"] {
        ring.push(1, LogLevel::Info, "test", message);
    }
    ring.publish(Arc::new(LogRecord {
        seq: 1,
        time_ns: 1,
        level: LogLevel::Info,
        target: "test".to_owned(),
        message: "late".to_owned(),
        truncated: false,
    }));
    let page = ring.read(&LogFilter::default(), None, 10);
    assert_eq!(seqs(&page), [3, 2]);
    assert_eq!(page.records[0].message, "three");
}

#[test]
fn a_cursor_of_another_ring_starts_at_the_oldest_line_and_says_so() {
    let before = LogRing::new(4);
    let now = LogRing::new(2);
    for _ in 0..3 {
        now.push(1, LogLevel::Info, "test", "new boot");
    }
    // Below, inside and above the numbers of the new ring.
    for seq in [0, 2, 5000] {
        let page = now.read(&LogFilter::default(), after(&before, seq), 10);
        assert!(page.restarted, "{seq}");
        assert_eq!((seqs(&page), page.lost), (vec![2, 3], 1), "{seq}");
        let next = now.read(&LogFilter::default(), Some(page.cursor), 10);
        assert!(!next.restarted);
        assert!(next.records.is_empty());
    }
}

/// The ring wraps hundreds of times while it is read: every number is either
/// seen once and in order or counted as lost.
#[test]
fn a_follower_of_a_wrapping_ring_sees_or_counts_every_line() {
    const WRITERS: u64 = 8;
    const TOTAL: u64 = WRITERS * 500;
    let ring = Arc::new(LogRing::new(16));
    let mut cursor = ring.read(&LogFilter::default(), None, 0).cursor;
    let start = Arc::new(Barrier::new(WRITERS as usize + 1));
    let writers: Vec<_> = (0..WRITERS)
        .map(|_| {
            let ring = Arc::clone(&ring);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                for _ in 0..TOTAL / WRITERS {
                    ring.push(1, LogLevel::Info, "worker", "captured");
                }
            })
        })
        .collect();
    start.wait();
    let mut seen = Vec::new();
    let mut lost = 0;
    while cursor.seq < TOTAL {
        let page = ring.read(&LogFilter::default(), Some(cursor), 64);
        assert!(!page.restarted);
        seen.extend(seqs(&page));
        lost += page.lost;
        cursor = page.cursor;
        std::thread::yield_now();
    }
    for writer in writers {
        writer.join().expect("writer completes");
    }
    assert!(seen.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(seen.len() as u64 + lost, TOTAL);
    let newest = ring.read(&LogFilter::default(), None, 16);
    assert_eq!(
        seqs(&newest),
        (TOTAL - 15..=TOTAL).rev().collect::<Vec<_>>()
    );
    assert_eq!(newest.cursor.seq, TOTAL);
}

#[test]
fn concurrent_writers_keep_sequence_order_without_duplicate_reads() {
    let ring = Arc::new(LogRing::new(128));
    let mut writers = Vec::new();
    for _ in 0..8 {
        let ring = Arc::clone(&ring);
        writers.push(std::thread::spawn(move || {
            for _ in 0..8 {
                ring.push(1, LogLevel::Info, "worker", "captured");
            }
        }));
    }
    for writer in writers {
        writer.join().expect("writer completes");
    }
    let page = ring.read(&LogFilter::default(), None, 128);
    assert_eq!(page.records.len(), 64);
    let mut sequences = page
        .records
        .iter()
        .map(|record| record.seq)
        .collect::<Vec<_>>();
    sequences.sort_unstable();
    sequences.dedup();
    assert_eq!(sequences, (1..=64).collect::<Vec<_>>());
}

#[test]
fn fields_follow_the_message_in_order_and_are_not_redacted() {
    let ring = Arc::new(LogRing::new(8));
    let subscriber = tracing_subscriber::registry().with(LogRingLayer::new(Arc::clone(&ring)));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "ops.test", password = "do-not-show", key_id = "kid-1", action = "login", "event");
        tracing::info!(target: "ops.test", "{}", "x".repeat(9000));
    });
    let page = ring.read(&LogFilter::default(), None, 2);
    assert_eq!(page.records.len(), 2);
    assert!(page.records[0].truncated);
    assert!(page.records[0].message.ends_with("...[truncated]"));
    assert!(page.records[0].message.len() + page.records[0].target.len() <= 4096);
    assert!(!page.records[1].truncated);
    assert_eq!(
        page.records[1].message,
        r#"event password="do-not-show" key_id="kid-1" action="login""#
    );
}

#[derive(Debug)]
struct Outer(io::Error);

impl fmt::Display for Outer {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("outer")
    }
}

impl Error for Outer {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

/// The same events through the `fmt` layer as the server installs it. The reader of the
/// log file takes the printed lines apart, so ring and file give one text.
#[test]
fn ring_lines_equal_the_lines_that_the_log_prints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let file = File::create(&path).expect("log file");
    let ring = Arc::new(LogRing::new(16));
    let subscriber = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .fmt_fields(LogLineFields)
                .with_ansi(false)
                .with_writer(Arc::new(file)),
        )
        .with(LogRingLayer::new(Arc::clone(&ring)));
    let outer = Outer(io::Error::other("inner"));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "ops.test", key_id = "kid-1", "plain");
        tracing::warn!(target: "ops.test", quoted = "say \"hi\"\\ \t\n end", "red \x1b[31m: text");
        tracing::debug!(target: "ops.test", debug = ?"a\"b", display = %"a\"b", "both forms");
        tracing::trace!(target: "ops.test", n = 7u64, delta = -3i64, ratio = 1.5f64, on = true, "numbers");
        tracing::error!(target: "ops.test", error = &outer as &(dyn Error + 'static), "failed");
        tracing::info!(target: "ops.test", answer = 42);
        let forged = "x\n2026-01-01T00:00:00.000000Z  INFO server: bound\r\x1b[2J\u{9b}";
        tracing::warn!(target: "ops.test", cause = %forged, "refused: {forged}");
        let span = tracing::info_span!("sub_bridge", sub_id = 7u64, note = "}: \" {");
        span.in_scope(|| tracing::info!(target: "ops.test", key = "v: w", "in a span"));
    });

    let from_ring = ring.read(&LogFilter::default(), None, 16).records;
    let printed = LogFileReader::open(&path)
        .expect("reader")
        .read_page(None, &LogFilter::default(), 64 * 1024, 16)
        .expect("page");
    assert_eq!(printed.damaged_lines, 0);
    assert_eq!(from_ring.len(), 8);
    assert_eq!(
        from_ring
            .iter()
            .map(|r| (r.level, r.target.as_str(), r.message.as_str()))
            .collect::<Vec<_>>(),
        printed
            .records
            .iter()
            .map(|r| (r.level, r.target.as_str(), r.message.as_str()))
            .collect::<Vec<_>>()
    );
    // The comparison would also hold for two empty texts.
    assert_eq!(from_ring[0].message, r#"in a span key="v: w""#);
    assert_eq!(from_ring[7].message, r#"plain key_id="kid-1""#);
    assert_eq!(from_ring[3].message, "failed error=outer: inner");
    // A text of a request stays in the line that repeats it.
    let shown = r"x\n2026-01-01T00:00:00.000000Z  INFO server: bound\r\u{1b}[2J\u{9b}";
    let refused = format!("refused: {shown} cause={shown}");
    assert_eq!(from_ring[1].message, refused);
}

#[test]
fn a_record_of_the_log_crate_keeps_its_own_target() {
    let ring = Arc::new(LogRing::new(2));
    let subscriber = tracing_subscriber::registry().with(LogRingLayer::new(Arc::clone(&ring)));
    tracing::subscriber::with_default(subscriber, || {
        // The shape in which `tracing-log` hands such a record over.
        tracing::info!(target: "log", { log.target = "fjall::journal", log.line = 7u64 }, "rotated");
    });
    let page = ring.read(&LogFilter::default(), None, 1);
    assert_eq!(page.records[0].target, "fjall::journal");
    assert_eq!(page.records[0].message, "rotated");
}

#[test]
fn concurrent_reader_observes_each_published_sequence_once_in_order() {
    let ring = Arc::new(LogRing::new(128));
    let mut writers = Vec::new();
    let start = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for _ in 0..8 {
        let worker_ring = Arc::clone(&ring);
        let start_gate = Arc::clone(&start);
        writers.push(std::thread::spawn(move || {
            while !start_gate.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::yield_now();
            }
            for _ in 0..8 {
                worker_ring.push(1, LogLevel::Info, "worker", "captured");
            }
        }));
    }
    start.store(true, std::sync::atomic::Ordering::Release);
    let mut cursor = after(&ring, 0);
    let mut seen = Vec::new();
    while cursor.is_some_and(|cursor| cursor.seq < 64) {
        let page = ring.read(&LogFilter::default(), cursor, 128);
        seen.extend(seqs(&page));
        cursor = Some(page.cursor);
        if page.cursor.seq < 64 {
            std::thread::yield_now();
        }
    }
    for writer in writers {
        writer.join().expect("writer completes");
    }
    assert_eq!(seen, (1..=64).collect::<Vec<_>>());
}

#[test]
fn long_lines_are_truncated_and_marked() {
    let ring = LogRing::new(2);
    ring.push(1, LogLevel::Info, "target", &"x".repeat(9000));
    let page = ring.read(&LogFilter::default(), None, 1);
    assert!(page.records[0].truncated);
    assert!(page.records[0].message.ends_with("...[truncated]"));
}

#[test]
fn filter_applies_level_target_text_and_time() {
    let ring = LogRing::new(8);
    let seq = ring.push(20, LogLevel::Error, "storage.disk", "disk fault");
    ring.push(10, LogLevel::Info, "api", "ready");
    let filter = LogFilter {
        min_level: Some(LogLevel::Warn),
        target_prefix: Some("storage".to_owned()),
        substring: Some("fault".to_owned()),
        from_time_ns: Some(20),
        through_time_ns: Some(20),
    };
    let page = ring.read(&filter, None, 5);
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq, seq);
}

#[test]
fn disabled_configured_file_reader_is_refused() {
    let refused = LogFileSource::resolve(&LoggingConfig::default()).expect_err("disabled");
    assert_eq!(refused.kind(), io::ErrorKind::NotFound);
}

#[test]
fn level_mask_rejects_only_for_the_filtered_layer() {
    let ring = Arc::new(LogRing::new(4));
    let observer = Arc::new(LogRing::new(4));
    let mask = LogMask::new(LevelFilter::WARN);
    let filtered = LogRingLayer::new(Arc::clone(&ring)).with_filter(filter_fn(move |meta| {
        mask.allows(meta.target(), meta.level())
    }));
    let subscriber = tracing_subscriber::registry()
        .with(filtered)
        .with(LogRingLayer::new(Arc::clone(&observer)));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "ops.mask", "observer only");
        tracing::warn!(target: "ops.mask", "both layers");
    });
    let masked = ring.read(&LogFilter::default(), None, 4);
    assert_eq!(masked.records.len(), 1);
    assert_eq!(masked.records[0].message, "both layers");
    let all = observer.read(&LogFilter::default(), None, 4);
    assert_eq!(all.records.len(), 2);
    assert_eq!(all.records[0].message, "both layers");
    assert_eq!(all.records[1].message, "observer only");
}

#[test]
fn overflowing_debug_value_stops_formatting_at_the_first_rejected_chunk() {
    struct Chunks(AtomicUsize);
    impl fmt::Debug for Chunks {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            for _ in 0..16 {
                self.0.fetch_add(1, Ordering::Relaxed);
                out.write_str(&"x".repeat(1024))?;
            }
            Ok(())
        }
    }
    let value = Chunks(AtomicUsize::new(0));
    let ring = Arc::new(LogRing::new(2));
    let subscriber = tracing_subscriber::registry().with(LogRingLayer::new(Arc::clone(&ring)));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(payload = ?value, "bounded");
    });
    // The payload= prefix leaves room for three full chunks and part of a fourth.
    assert_eq!(value.0.load(Ordering::Relaxed), 4);
    let page = ring.read(&LogFilter::default(), None, 1);
    assert!(page.records[0].truncated);
    assert!(page.records[0].message.ends_with("...[truncated]"));
}

#[test]
fn newest_cursor_follows_without_replaying_filtered_or_limited_history() {
    let ring = LogRing::new(3);
    ring.push(1, LogLevel::Info, "test", "evicted");
    ring.push(2, LogLevel::Warn, "test", "older");
    let shown = ring.push(3, LogLevel::Warn, "test", "shown");
    let head = ring.push(4, LogLevel::Info, "test", "filtered");
    let filter = LogFilter {
        min_level: Some(LogLevel::Warn),
        ..Default::default()
    };
    let newest = ring.read(&filter, None, 1);
    assert_eq!(newest.records.len(), 1);
    assert_eq!(newest.records[0].seq, shown);
    assert_eq!(newest.cursor.seq, head);
    assert_eq!(ring.read(&filter, None, 0).cursor, newest.cursor);
    let all = LogFilter::default();
    let nothing = ring.read(&all, Some(newest.cursor), 10);
    assert!(nothing.records.is_empty());
    let fresh = ring.push(5, LogLevel::Info, "test", "fresh");
    let page = ring.read(&all, Some(newest.cursor), 10);
    assert_eq!(page.lost, 0);
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq, fresh);
    assert_eq!(page.cursor.seq, fresh);
}
