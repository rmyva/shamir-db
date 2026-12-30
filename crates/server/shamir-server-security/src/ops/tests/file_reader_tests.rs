use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::symlink;

use crate::ops::{FileChange, FileContinuation, LogFileReader, LogFilter};

const FIRST: &str = "2026-01-01T00:00:00Z  INFO api: first\n";
const SECOND: &str = "2026-01-01T00:00:01.123Z  WARN api: second\n";

#[test]
fn fixed_windows_reread_partial_lines_without_loss_or_duplicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let history = [FIRST, SECOND, FIRST, SECOND].concat();
    fs::write(&path, &history).expect("history");
    let reader = LogFileReader::open(&path).expect("open");
    for budget in [1, 16, SECOND.len(), 64, 100] {
        let mut cursor = None;
        let mut end = history.len() as u64;
        let mut offsets = Vec::new();
        while end != 0 {
            let page = reader
                .read_page(cursor, &LogFilter::default(), budget, 10)
                .expect("page");
            assert_eq!(page.change, None);
            assert_eq!(page.damaged_lines, 0);
            assert_eq!(page.too_long_lines, 0);
            assert!(page.continuation.offset < end);
            if budget > SECOND.len() {
                assert!(page.bytes_read <= budget);
            }
            offsets.extend(page.records.iter().map(|record| record.offset));
            end = page.continuation.offset;
            cursor = Some(page.continuation);
        }
        assert_eq!(
            offsets,
            [
                history.len() - SECOND.len(),
                FIRST.len() + SECOND.len(),
                FIRST.len(),
                0
            ]
            .map(|n| n as u64)
        );
        assert_eq!(
            reader
                .read_page(cursor, &LogFilter::default(), budget, 10)
                .expect("done")
                .bytes_read,
            0
        );
    }
}

#[test]
fn continuation_ignores_growth_but_fresh_query_sees_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, [FIRST, SECOND].concat()).expect("history");
    let reader = LogFileReader::open(&path).expect("open");
    let latest = reader
        .read_page(None, &LogFilter::default(), 128, 1)
        .expect("latest");
    assert_eq!(latest.records[0].message, "second");
    assert_eq!(latest.records[0].time_ns, Some(1_767_225_601_123_000_000));
    assert_eq!(latest.continuation.offset, FIRST.len() as u64);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("append")
        .write_all(FIRST.as_bytes())
        .expect("growth");
    let older = reader
        .read_page(Some(latest.continuation), &LogFilter::default(), 128, 10)
        .expect("older");
    assert_eq!(older.change, None);
    assert_eq!(older.records.len(), 1);
    assert_eq!(older.records[0].message, "first");
    assert_eq!(older.continuation.offset, 0);
    let fresh = reader
        .read_page(None, &LogFilter::default(), 256, 10)
        .expect("refresh");
    assert_eq!(fresh.records.len(), 3);
    assert_eq!(fresh.continuation.file_id, latest.continuation.file_id);
}

#[test]
fn skips_one_oversized_line_across_many_windows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let history = format!("{FIRST}{}{SECOND}{FIRST}", "x".repeat(150_000));
    fs::write(&path, &history).expect("history");
    let reader = LogFileReader::open(&path).expect("open");
    let mut cursor = None;
    let mut end = history.len() as u64;
    let mut too_long = 0;
    let mut offsets = Vec::new();
    while end > 0 {
        let page = reader
            .read_page(cursor, &LogFilter::default(), 4096, 10)
            .expect("page");
        assert!(page.continuation.offset < end);
        assert_eq!(page.damaged_lines, 0);
        too_long += page.too_long_lines;
        offsets.extend(page.records.iter().map(|record| record.offset));
        end = page.continuation.offset;
        cursor = Some(page.continuation);
    }
    assert_eq!(too_long, 1);
    assert_eq!(offsets, [(history.len() - FIRST.len()) as u64, 0]);
}

#[test]
fn counts_bad_utf8_bad_dates_and_unfinished_tail_and_filters_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let mut bytes = [FIRST, SECOND, "2026-02-29T00:00:00Z INFO api: invalid\n"]
        .concat()
        .into_bytes();
    bytes.extend_from_slice(b"\xffbad\nunfinished");
    fs::write(&path, bytes).expect("history");
    let reader = LogFileReader::open(&path).expect("open");
    let filter = LogFilter {
        substring: Some("first".into()),
        ..LogFilter::default()
    };
    let page = reader.read_page(None, &filter, 512, 10).expect("page");
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].message, "first");
    assert_eq!(page.damaged_lines, 3);
    assert_eq!(page.continuation.offset, 0);
}

#[test]
fn spans_before_the_target_are_no_part_of_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let time = "2026-01-01T00:00:00Z  INFO";
    fs::write(
        &path,
        [
            format!("{time} outer{{a=1}}:inner{{b=\"}}: \\\"\" c=X {{ y: 2 }}}}: api: one: two\n"),
            format!("{time} api::x: value {{ y: 2 }}: text\n"),
            format!("{time} odd{{a=}}}}: api: text\n"),
        ]
        .concat(),
    )
    .expect("history");
    let page = LogFileReader::open(&path)
        .expect("open")
        .read_page(None, &LogFilter::default(), 4096, 10)
        .expect("page");
    assert_eq!(page.damaged_lines, 0);
    assert_eq!(
        page.records
            .iter()
            .map(|record| (record.target.as_str(), record.message.as_str()))
            .collect::<Vec<_>>(),
        [
            // Braces that do not match are no span: the line stays readable.
            ("odd{a=}}", "api: text"),
            ("api::x", "value { y: 2 }: text"),
            ("api", "one: two"),
        ]
    );
}

#[test]
fn checks_identity_range_and_shrink_before_reading() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, [FIRST, SECOND].concat()).expect("history");
    let reader = LogFileReader::open(&path).expect("open");
    let cursor = reader
        .read_page(None, &LogFilter::default(), 128, 1)
        .expect("page")
        .continuation;
    fs::write(&path, b"short").expect("truncate");
    for bad in [
        cursor,
        FileContinuation {
            offset: u64::MAX,
            ..cursor
        },
        FileContinuation {
            offset: 1,
            file_id: [0; 2],
        },
    ] {
        let page = reader
            .read_page(Some(bad), &LogFilter::default(), 128, 10)
            .expect("change");
        assert_eq!(page.change, Some(FileChange::Rotated));
        assert_eq!(page.bytes_read, 0);
        assert!(page.records.is_empty());
    }
}

#[test]
fn reports_rotation_instead_of_following_replacement() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, [FIRST, SECOND].concat()).expect("history");
    let reader = LogFileReader::open(&path).expect("open");
    let cursor = reader
        .read_page(None, &LogFilter::default(), 128, 1)
        .expect("page")
        .continuation;
    fs::rename(&path, dir.path().join("server.log.1")).expect("rotate");
    fs::write(&path, [FIRST, SECOND].concat()).expect("replacement");
    let page = reader
        .read_page(Some(cursor), &LogFilter::default(), 128, 10)
        .expect("change");
    assert_eq!(page.change, Some(FileChange::Rotated));
    assert_eq!(page.bytes_read, 0);
}

#[cfg(unix)]
#[test]
fn refuses_symlink_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real.log");
    let link = dir.path().join("link.log");
    fs::write(&real, FIRST).expect("real file");
    symlink(&real, &link).expect("symlink");
    assert!(LogFileReader::open(&link).is_err());
}
