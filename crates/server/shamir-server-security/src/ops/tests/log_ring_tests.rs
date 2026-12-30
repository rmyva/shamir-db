use crate::config::LoggingConfig;
use crate::logging::LogMask;
use crate::ops::{LogFileReader, LogFilter, LogLevel, LogRing, LogRingLayer};
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tracing_subscriber::filter::{filter_fn, LevelFilter};
use tracing_subscriber::prelude::*;

#[test]
fn eviction_and_after_cursor_report_lost_lines() {
    let ring = LogRing::new(2);
    ring.push(1, LogLevel::Info, "test", "one");
    ring.push(2, LogLevel::Warn, "test", "two");
    let third = ring.push(3, LogLevel::Error, "test", "three");
    let page = ring.read(&LogFilter::default(), 10);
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
    let newest = overflow.read(&LogFilter::default(), 10);
    assert_eq!(
        newest
            .records
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        vec![4, 3]
    );
    assert_eq!(newest.lost, 0);
    let cursor_page = overflow.read(
        &LogFilter {
            after_seq: Some(0),
            ..Default::default()
        },
        10,
    );
    assert_eq!(
        cursor_page
            .records
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(cursor_page.lost, 2);
    assert_eq!(cursor_page.next_seq, 4);
    let next = overflow.read(
        &LogFilter {
            after_seq: Some(cursor_page.next_seq),
            ..Default::default()
        },
        10,
    );
    assert!(next.records.is_empty());
    assert_eq!(next.next_seq, 4);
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
    let page = ring.read(&LogFilter::default(), 128);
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
    let page = ring.read(&LogFilter::default(), 2);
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

/// The same events through the real `fmt` layer without ANSI. The reader of the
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
        let span = tracing::info_span!("sub_bridge", sub_id = 7u64, note = "}: \" {");
        span.in_scope(|| tracing::info!(target: "ops.test", key = "v: w", "in a span"));
    });

    let from_ring = ring.read(&LogFilter::default(), 16).records;
    let printed = LogFileReader::open(&path)
        .expect("reader")
        .read_page(None, &LogFilter::default(), 64 * 1024, 16)
        .expect("page");
    assert_eq!(printed.damaged_lines, 0);
    assert_eq!(from_ring.len(), 7);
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
    assert_eq!(from_ring[6].message, r#"plain key_id="kid-1""#);
}

#[test]
fn a_record_of_the_log_crate_keeps_its_own_target() {
    let ring = Arc::new(LogRing::new(2));
    let subscriber = tracing_subscriber::registry().with(LogRingLayer::new(Arc::clone(&ring)));
    tracing::subscriber::with_default(subscriber, || {
        // The shape in which `tracing-log` hands such a record over.
        tracing::info!(target: "log", { log.target = "fjall::journal", log.line = 7u64 }, "rotated");
    });
    let page = ring.read(&LogFilter::default(), 1);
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
    let mut after = 0;
    let mut seen = Vec::new();
    while after < 64 {
        let page = ring.read(
            &LogFilter {
                after_seq: Some(after),
                ..Default::default()
            },
            128,
        );
        seen.extend(page.records.iter().map(|record| record.seq));
        after = page.next_seq;
        if after < 64 {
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
    let page = ring.read(&LogFilter::default(), 1);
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
        after_seq: None,
    };
    let page = ring.read(&filter, 5);
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq, seq);
}

#[test]
fn disabled_configured_file_reader_is_refused() {
    assert!(crate::ops::LogFileReader::from_config(&LoggingConfig::default()).is_err());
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
    let masked = ring.read(&LogFilter::default(), 4);
    assert_eq!(masked.records.len(), 1);
    assert_eq!(masked.records[0].message, "both layers");
    let all = observer.read(&LogFilter::default(), 4);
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
    let page = ring.read(&LogFilter::default(), 1);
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
    let newest = ring.read(&filter, 1);
    assert_eq!(newest.records.len(), 1);
    assert_eq!(newest.records[0].seq, shown);
    assert_eq!(newest.next_seq, head);
    assert_eq!(ring.read(&filter, 0).next_seq, head);
    let follow = LogFilter {
        after_seq: Some(newest.next_seq),
        ..Default::default()
    };
    assert!(ring.read(&follow, 10).records.is_empty());
    let fresh = ring.push(5, LogLevel::Info, "test", "fresh");
    let page = ring.read(&follow, 10);
    assert_eq!(page.lost, 0);
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq, fresh);
    assert_eq!(page.next_seq, fresh);
}
