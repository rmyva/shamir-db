use crate::config::LoggingConfig;
use crate::logging::LogMask;
use crate::ops::{LogFilter, LogLevel, LogRing, LogRingLayer};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tracing_subscriber::filter::{filter_fn, LevelFilter};
use tracing_subscriber::prelude::*;

#[test]
fn eviction_and_after_cursor_report_lost_lines() {
    let ring = LogRing::new(2, 4096);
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
    let overflow = LogRing::new(2, 4096);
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
    let ring = Arc::new(LogRing::new(128, 128 * 4096));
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
fn bounded_visitor_preserves_fields_without_redaction() {
    let ring = Arc::new(LogRing::new(8, 4096));
    let subscriber = tracing_subscriber::registry().with(LogRingLayer::new(Arc::clone(&ring)));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "ops.test", password = "do-not-show", key_id = "kid-1", action = "login", "event");
        tracing::info!(target: "ops.test", "{}", "x".repeat(9000));
    });
    let page = ring.read(&LogFilter::default(), 2);
    assert_eq!(page.records.len(), 2);
    assert!(page.records[0].truncated);
    assert!(page.records[0].message.ends_with("...[truncated]"));
    assert!(page.records[1].message.starts_with("event"));
    assert!(page.records[1].message.contains("password=do-not-show"));
    assert!(page.records[1].message.contains("key_id=kid-1"));
    assert!(page.records[1].message.contains("action=login"));
    let password_position = page.records[1]
        .message
        .find("password=do-not-show")
        .expect("password field");
    let key_position = page.records[1]
        .message
        .find("key_id=kid-1")
        .expect("key id field");
    let action_position = page.records[1]
        .message
        .find("action=login")
        .expect("action field");
    assert!(password_position < key_position && key_position < action_position);
}
#[test]
fn concurrent_reader_observes_each_published_sequence_once_in_order() {
    let ring = Arc::new(LogRing::new(128, 128 * 4096));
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
    let ring = LogRing::new(2, 6000);
    ring.push(1, LogLevel::Info, "target", &"x".repeat(9000));
    let page = ring.read(&LogFilter::default(), 1);
    assert!(page.records[0].truncated);
    assert!(page.records[0].message.ends_with("...[truncated]"));
}

#[test]
fn filter_applies_level_target_text_and_time() {
    let ring = LogRing::new(8, 4096);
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
    let ring = Arc::new(LogRing::new(4, 16384));
    let observer = Arc::new(LogRing::new(4, 16384));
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
    let ring = Arc::new(LogRing::new(2, 8192));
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
    let ring = LogRing::new(3, 12288);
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
