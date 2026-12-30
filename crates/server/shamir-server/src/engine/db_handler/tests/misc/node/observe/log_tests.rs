//! `read_log` from the ring and from the file.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use shamir_query_builder::wire::admin::read_log;
use shamir_query_types::admin::observe::{
    LogFileChange, LogLevel, LogRecord, LogSource, ReadLogReply, ReadLogReq,
};
use shamir_query_types::wire::WireFaultCode;
use shamir_server_security::ops::{LogLevel as Level, LogRing};

use super::support::{ask_within, handler, log, log_file, log_of, messages, refusal};
use crate::db_handler::{ServerReads, ShamirDbHandler};

const FIRST: &str = "2026-01-01T00:00:00Z  INFO api: first\n";
const SECOND: &str = "2026-01-01T00:00:01Z  WARN api: second\n";
const THIRD: &str = "2026-01-01T00:00:02Z ERROR node: third\n";

/// A handler over a ring of `slots` lines.
async fn over_ring(slots: usize) -> (ShamirDbHandler, Arc<LogRing>) {
    let ring = Arc::new(LogRing::new(slots));
    let reads = ServerReads {
        ring: Arc::clone(&ring),
        ..ServerReads::default()
    };
    (handler(reads).await, ring)
}

async fn over_file(path: &Path) -> ShamirDbHandler {
    let reads = ServerReads {
        log_file: Some(log_file(path)),
        ..ServerReads::default()
    };
    handler(reads).await
}

fn write(ring: &LogRing, numbers: std::ops::RangeInclusive<u64>) {
    for number in numbers {
        ring.push(number, Level::Info, "node", &format!("line {number}"));
    }
}

fn after(reply: &ReadLogReply, limit: u32) -> ReadLogReq {
    ReadLogReq {
        limit: Some(limit),
        continuation: reply.continuation.clone(),
        ..ReadLogReq::default()
    }
}

fn of_file(limit: u32, continuation: Option<String>) -> ReadLogReq {
    ReadLogReq {
        source: Some(LogSource::File),
        limit: Some(limit),
        continuation,
        ..ReadLogReq::default()
    }
}

#[tokio::test]
async fn the_ring_goes_on_with_the_lines_written_since() {
    let (handler, ring) = over_ring(64).await;
    write(&ring, 1..=3);
    let first = log(
        &handler,
        ReadLogReq {
            limit: Some(2),
            ..ReadLogReq::default()
        },
    )
    .await;
    assert_eq!(messages(&first), ["line 3", "line 2"]);
    assert_eq!(first.records[0].seq, Some(3));
    assert_eq!(first.records[0].time_ns, Some(3));
    assert_eq!(first.records[0].offset, None);
    assert!(first.truncated, "line 1 is older, and nothing leads to it");

    write(&ring, 4..=6);
    let second = log(&handler, after(&first, 2)).await;
    assert_eq!(messages(&second), ["line 4", "line 5"]);
    write(&ring, 7..=7);
    let third = log(&handler, after(&second, 9)).await;
    assert_eq!(messages(&third), ["line 6", "line 7"]);
    let last = log(&handler, after(&third, 9)).await;
    assert!(last.records.is_empty());
    assert!(last.continuation.is_some(), "a later line may still come");
    for page in [&first, &second, &third, &last] {
        assert_eq!((page.lost, page.restarted), (0, false));
        assert_eq!(page.ring_id, first.ring_id);
        assert_eq!((page.file_change, page.bytes_read), (None, 0));
    }
    assert!(![second, third, last].iter().any(|page| page.truncated));
}

/// The first page says whether older lines that pass the filters are missing.
#[tokio::test]
async fn a_first_page_that_holds_all_matching_lines_is_not_cut() {
    let (handler, ring) = over_ring(64).await;
    write(&ring, 1..=9);
    ring.push(10, Level::Warn, "node", "a warning");
    ring.push(11, Level::Warn, "node", "a warning");
    for (min_level, limit, truncated) in [
        (None, 11, false),
        (None, 10, true),
        (Some(LogLevel::Warn), 2, false),
        (Some(LogLevel::Warn), 1, true),
        (Some(LogLevel::Error), 1, false),
    ] {
        let request = ReadLogReq {
            min_level,
            limit: Some(limit),
            ..ReadLogReq::default()
        };
        let page = log(&handler, request).await;
        assert_eq!(page.truncated, truncated, "{min_level:?} up to {limit}");
    }
}

#[tokio::test]
async fn lines_that_the_ring_no_longer_has_are_counted() {
    let (handler, ring) = over_ring(4).await;
    write(&ring, 1..=1);
    let first = log(&handler, ReadLogReq::default()).await;
    write(&ring, 2..=11);
    let second = log(&handler, after(&first, 9)).await;
    assert_eq!(second.lost, 6);
    assert_eq!(
        messages(&second),
        ["line 8", "line 9", "line 10", "line 11"]
    );
    assert_eq!(log(&handler, after(&second, 9)).await.lost, 0);
}

#[tokio::test]
async fn a_continuation_of_an_earlier_start_begins_at_the_oldest_line() {
    let (before, ring) = over_ring(8).await;
    write(&ring, 1..=5);
    let old = log(&before, ReadLogReq::default()).await;
    let (now, ring) = over_ring(8).await;
    write(&ring, 1..=2);
    let page = log(&now, after(&old, 9)).await;
    assert!(page.restarted);
    assert_ne!(page.ring_id, old.ring_id);
    assert_eq!(messages(&page), ["line 1", "line 2"]);
}

#[tokio::test]
async fn every_filter_reaches_the_ring() {
    let (handler, ring) = over_ring(8).await;
    ring.push(10, Level::Warn, "node::disk", "slow write");
    ring.push(20, Level::Warn, "node::disk", "slow read");
    ring.push(30, Level::Info, "node::disk", "slow read");
    ring.push(40, Level::Error, "wire", "slow read");
    ring.push(50, Level::Error, "node::disk", "slow read");
    let page = log(
        &handler,
        ReadLogReq {
            source: Some(LogSource::Ring),
            min_level: Some(LogLevel::Warn),
            target_prefix: Some("node".into()),
            substring: Some("read".into()),
            from_time_ns: Some(20),
            through_time_ns: Some(49),
            ..ReadLogReq::default()
        },
    )
    .await;
    let expected = LogRecord {
        seq: Some(2),
        offset: None,
        time_ns: Some(20),
        level: LogLevel::Warn,
        target: "node::disk".into(),
        message: "slow read".into(),
        truncated: false,
    };
    assert_eq!(page.records, [expected]);
}

/// Every page obeys the size of the reply and the next one goes on behind its
/// last line, so that nothing is left out.
#[tokio::test]
async fn a_reply_without_room_has_fewer_lines_and_loses_none() {
    let (handler, ring) = over_ring(64).await;
    let mut page = log(&handler, ReadLogReq::default()).await;
    for number in 1..=30 {
        ring.push(number, Level::Info, "node", &"x".repeat(1000));
    }
    let mut numbers = Vec::new();
    while numbers.len() < 30 {
        let request = read_log(after(&page, 1024));
        page = log_of(ask_within(&handler, request, 5000).await);
        assert!((1..=4).contains(&page.records.len()), "{numbers:?}");
        numbers.extend(page.records.iter().filter_map(|line| line.seq));
        assert_eq!((page.lost, page.truncated), (0, false));
    }
    assert_eq!(numbers, (1..=30).collect::<Vec<_>>());

    // Without a continuation the newest lines stay.
    let newest = log_of(ask_within(&handler, read_log(ReadLogReq::default()), 5000).await);
    assert_eq!(newest.records[0].seq, Some(30));
    assert!(newest.truncated);
    assert!((1..=4).contains(&newest.records.len()));
}

#[tokio::test]
async fn the_file_is_read_backwards_while_it_grows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, format!("{FIRST}no log line\n{SECOND}")).expect("history");
    let handler = over_file(&path).await;
    let newest = log(&handler, of_file(1, None)).await;
    assert_eq!(messages(&newest), ["second"]);
    let line = &newest.records[0];
    assert_eq!(line.offset, Some((FIRST.len() + 12) as u64));
    assert_eq!((line.seq, line.level), (None, LogLevel::Warn));
    assert_eq!(line.time_ns, Some(1_767_225_601_000_000_000));
    assert_eq!(newest.ring_id, None);
    assert!(newest.bytes_read > 0);

    fs::write(&path, format!("{FIRST}no log line\n{SECOND}{THIRD}")).expect("growth");
    let older = log(&handler, of_file(9, newest.continuation)).await;
    assert_eq!(messages(&older), ["first"]);
    assert_eq!(older.damaged_lines, 1);
    assert_eq!(older.continuation, None, "the beginning was read");
    let fresh = log(&handler, of_file(9, None)).await;
    assert_eq!(messages(&fresh), ["third", "second", "first"]);
}

#[tokio::test]
async fn a_rotation_between_two_pages_ends_the_walk_and_the_next_one_reads_the_new_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, [FIRST, SECOND].concat()).expect("history");
    let handler = over_file(&path).await;
    let first = log(&handler, of_file(1, None)).await;

    // Between the two steps of a rotation no file has the name.
    fs::rename(&path, dir.path().join("server.log.1")).expect("rename");
    let gone = log(&handler, of_file(1, first.continuation.clone())).await;
    assert_eq!(gone.file_change, Some(LogFileChange::Unavailable));
    assert!(gone.records.is_empty());
    assert_eq!(gone.continuation, first.continuation);

    fs::write(&path, THIRD).expect("the new file");
    let stale = read_log(of_file(1, first.continuation));
    assert_eq!(refusal(&handler, stale).await, WireFaultCode::CursorExpired);
    let fresh = log(&handler, of_file(9, None)).await;
    assert_eq!(messages(&fresh), ["third"]);
}

#[tokio::test]
async fn what_is_no_regular_file_is_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, FIRST).expect("history");
    let handler = over_file(&path).await;
    fs::remove_file(&path).expect("remove");
    fs::create_dir(&path).expect("a directory of the same name");
    let code = refusal(&handler, read_log(of_file(1, None))).await;
    assert_eq!(code, WireFaultCode::NotFound);
}

/// A continuation is of one source, and a changed one is no continuation.
#[tokio::test]
async fn a_continuation_of_another_source_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, [FIRST, SECOND].concat()).expect("history");
    let handler = over_file(&path).await;
    let of_the_ring = log(&handler, ReadLogReq::default()).await.continuation;
    let of_the_file = log(&handler, of_file(1, None)).await.continuation;
    let mut changed = of_the_file.clone().expect("a continuation").into_bytes();
    changed[4] = if changed[4] == b'A' { b'B' } else { b'A' };
    let changed = String::from_utf8(changed).expect("text");
    for request in [
        of_file(1, of_the_ring),
        of_file(1, Some(changed)),
        ReadLogReq {
            continuation: of_the_file,
            ..ReadLogReq::default()
        },
    ] {
        let code = refusal(&handler, read_log(request)).await;
        assert_eq!(code, WireFaultCode::InvalidRequest);
    }
}

/// The place of the next page does not lead back to a line of the ring, so a
/// long one comes cut.
#[tokio::test]
async fn a_line_of_the_ring_without_room_even_alone_comes_cut() {
    let (handler, ring) = over_ring(8).await;
    let empty = log(&handler, ReadLogReq::default()).await;
    ring.push(1, Level::Info, "node", &"\u{5d0}".repeat(1500));
    write(&ring, 2..=2);
    let request = read_log(after(&empty, 9));
    let first = log_of(ask_within(&handler, request, 1000).await);
    let [line] = first.records.as_slice() else {
        panic!("one line has room: {first:?}");
    };
    assert_eq!((line.seq, line.truncated), (Some(1), true));
    assert_eq!(line.target, "node");
    assert!((700..1000).contains(&line.message.len()));
    assert!(line.message.chars().all(|letter| letter == '\u{5d0}'));
    assert_eq!(first.too_long_lines, 0, "only lines of the file count");
    let second = log_of(ask_within(&handler, read_log(after(&first, 9)), 1000).await);
    assert_eq!(messages(&second), ["line 2"]);
    assert!(!second.records[0].truncated);
}

/// A line of the file that no reply has room for is counted and does not stop
/// the walk.
#[tokio::test]
async fn a_line_without_room_even_alone_is_passed_over() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let huge = format!("2026-01-01T00:00:01Z  INFO api: {}\n", "x".repeat(3000));
    fs::write(&path, [FIRST, &huge, THIRD].concat()).expect("history");
    let handler = over_file(&path).await;
    let mut seen = Vec::new();
    let mut too_long = 0;
    let mut continuation = None;
    for _ in 0..3 {
        let request = read_log(of_file(9, continuation.take()));
        let page = log_of(ask_within(&handler, request, 2000).await);
        seen.extend(messages(&page).into_iter().map(str::to_owned));
        too_long += page.too_long_lines;
        continuation = page.continuation;
    }
    assert_eq!(seen, ["third", "first"]);
    assert_eq!((too_long, continuation), (1, None));
    let whole = log(&handler, of_file(1, None)).await;
    assert!(!whole.truncated, "the continuation leads to the rest");
}
