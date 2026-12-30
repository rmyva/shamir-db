use crate::audit_appender::FjallAuditAppender;
use crate::ops::{
    AuditContinuation, AuditFilter, AuditPage, AuditReader, LogFilter, LogRing, LogRingLayer,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use shamir_connect::server::audit_chain::{AuditChain, AuditChainWriter};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing_subscriber::prelude::*;

const KEY: [u8; 32] = [0x39; 32];
const MIB: usize = 1024 * 1024;

fn audit_line(seq: u64, time_ns: u64, event: &str, user: &str, result: &str) -> String {
    line_with_details(seq, time_ns, event, user, result, b"\xa7details")
}

fn line_with_details(
    seq: u64,
    time_ns: u64,
    event: &str,
    user: &str,
    result: &str,
    details: &[u8],
) -> String {
    format!(
        "{seq}\t{time_ns}\t{event}\ttcp\t{user}\t127.0.0.0/24\t{}\t{result}\t{}\t{}\t{}\n",
        URL_SAFE_NO_PAD.encode([seq as u8; 8]),
        URL_SAFE_NO_PAD.encode(details),
        URL_SAFE_NO_PAD.encode([0x11; 32]),
        URL_SAFE_NO_PAD.encode([0x22; 32]),
    )
}

/// One MessagePack value of `bytes` bytes.
fn one_value(bytes: usize) -> Vec<u8> {
    let mut value = vec![0; bytes];
    value[0] = 0xc6;
    value[1..5].copy_from_slice(&(bytes as u32 - 5).to_be_bytes());
    value
}

fn row(seq: u64) -> String {
    audit_line(seq, seq, "login", "alice", "ok")
}

fn active(dir: &Path) -> PathBuf {
    dir.join("audit.log")
}

fn archive(dir: &Path, number: u64) -> PathBuf {
    dir.join(archive_name(number))
}

fn archive_name(number: u64) -> String {
    format!("audit.log.{number:020}")
}

/// The reader as the server makes it, over the files that are in `dir`.
fn reader(dir: &Path) -> AuditReader {
    AuditReader::new(&FjallAuditAppender::open_strict(dir).expect("appender"))
}

fn append(writer: &AuditChainWriter) {
    writer
        .append(
            "login",
            "tcp",
            "alice",
            "127.0.0.0/24",
            [7; 8],
            "ok",
            vec![0xc0],
            42,
        )
        .expect("append");
}

fn seqs(page: &AuditPage) -> Vec<u64> {
    page.records.iter().map(|record| record.seq).collect()
}

/// All pages from the newest end to the end of the history.
fn walk(reader: &AuditReader, budget: usize, limit: usize) -> Vec<AuditPage> {
    let mut pages: Vec<AuditPage> = Vec::new();
    let mut cursor = None;
    for _ in 0..64 {
        let page = reader
            .read_page(cursor, &AuditFilter::default(), budget, limit)
            .expect("page");
        assert!(page.continuation.is_none() || page.continuation != cursor);
        cursor = page.continuation;
        pages.push(page);
        if cursor.is_none() {
            return pages;
        }
    }
    panic!("the walk does not end");
}

#[test]
fn filters_apply_to_time_user_event_and_result() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        archive(dir.path(), 1),
        audit_line(1, 10, "login", "alice", "failed"),
    )
    .expect("rotated");
    fs::write(
        active(dir.path()),
        [
            audit_line(2, 20, "logout", "alice", "failed"),
            audit_line(3, 21, "login", "bob", "failed"),
            audit_line(4, 22, "login", "alice", "ok"),
            audit_line(5, 30, "login", "alice", "failed"),
            audit_line(6, 31, "login", "alice", "failed"),
        ]
        .concat(),
    )
    .expect("active");
    let filter = AuditFilter {
        from_time_ns: Some(20),
        through_time_ns: Some(30),
        user: Some("alice".to_owned()),
        event: Some("login".to_owned()),
        result: Some("failed".to_owned()),
    };
    let page = reader(dir.path())
        .read_page(None, &filter, 4096, 8)
        .expect("page");
    assert_eq!(seqs(&page), [5]);
    assert_eq!(page.continuation, None);
}

#[test]
fn hmac_columns_never_appear_in_a_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(active(dir.path()), [row(1), row(2)].concat()).expect("active");
    let page = reader(dir.path())
        .read_page(None, &AuditFilter::default(), row(2).len() + 95, 9)
        .expect("page");
    assert_eq!(page.records[0].event, "login");
    // The window also held most of an older row, columns included.
    assert!(page.continuation.is_some());
    let debug = format!("{page:?}");
    for mac in [0x11, 0x22] {
        let text = URL_SAFE_NO_PAD.encode([mac; 32]);
        assert!(!debug.contains(&text));
        assert!(!debug.contains(&format!("{:?}", text.as_bytes())[1..70]));
    }
}

#[test]
fn a_valid_line_before_an_unfinished_tail_is_returned() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(active(dir.path()), format!("{}partial", row(1))).expect("active");
    let page = reader(dir.path())
        .read_page(None, &AuditFilter::default(), 1024, 10)
        .expect("page");
    assert_eq!(seqs(&page), [1]);
    assert_eq!(page.damaged_lines, 1);
    assert_eq!(page.damaged_files, ["audit.log"]);
    assert!(page.unreadable_files.is_empty());
}

#[test]
fn a_zero_budget_or_limit_opens_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(active(dir.path()), row(1)).expect("active");
    let reader = reader(dir.path());
    fs::remove_file(active(dir.path())).expect("remove");
    let filter = AuditFilter::default();
    for (budget, limit) in [(0, 10), (1024, 0)] {
        let page = reader
            .read_page(None, &filter, budget, limit)
            .expect("empty page");
        assert_eq!(page.bytes_read, 0);
        assert!(page.unreadable_files.is_empty());
        assert_eq!(page.continuation, Some(AuditContinuation::default()));
    }
    fs::write(active(dir.path()), row(1)).expect("active");
    let page = reader
        .read_page(Some(AuditContinuation::default()), &filter, 1024, 10)
        .expect("page");
    assert_eq!(seqs(&page), [1]);
}

#[test]
fn a_partial_window_is_read_again_and_growth_does_not_disturb() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = active(dir.path());
    let original = [row(1), row(2), row(3)].concat();
    fs::write(&path, &original).expect("active");
    let reader = reader(dir.path());
    let budget = row(3).len() + 95;
    let filter = AuditFilter::default();
    let first = reader.read_page(None, &filter, budget, 9).expect("first");
    assert_eq!(first.bytes_read, budget);
    assert_eq!(seqs(&first), [3]);
    assert_eq!(first.damaged_lines, 0);
    fs::write(&path, format!("{original}{}", row(4))).expect("growth");
    let second = reader
        .read_page(first.continuation, &filter, budget, 1)
        .expect("second");
    assert_eq!(seqs(&second), [2]);
    let last = reader
        .read_page(second.continuation, &filter, budget, 1)
        .expect("last");
    assert_eq!(seqs(&last), [1]);
    assert_eq!(last.continuation, None);
    fs::write(&path, row(1)).expect("shrink");
    assert!(reader
        .read_page(first.continuation, &filter, budget, 1)
        .is_err());
}

#[test]
fn a_hostile_continuation_is_refused_or_names_no_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(archive(dir.path(), 1), row(1)).expect("archive");
    fs::write(active(dir.path()), [row(2), row(3)].concat()).expect("active");
    let reader = reader(dir.path());
    let filter = AuditFilter::default();
    let cursor = reader
        .read_page(None, &filter, 1024, 1)
        .expect("page")
        .continuation
        .expect("continuation");
    let id = cursor.file_id.expect("identity");
    for bad in [
        AuditContinuation {
            offset: u64::MAX,
            ..cursor
        },
        AuditContinuation {
            file_id: None,
            ..cursor
        },
        AuditContinuation {
            file_id: Some([id[0], id[1] ^ 1]),
            ..cursor
        },
        AuditContinuation {
            discard_end: 1,
            ..cursor
        },
        AuditContinuation {
            discard_end: u64::MAX,
            ..cursor
        },
        // The identity of the active file does not open an archive.
        AuditContinuation {
            archive: Some(1),
            ..cursor
        },
    ] {
        assert!(
            reader.read_page(Some(bad), &filter, 1024, 1).is_err(),
            "{bad:?}"
        );
    }
    // A number that the scan has not found is only named.
    let unknown = AuditContinuation {
        archive: Some(7),
        ..AuditContinuation::default()
    };
    let page = reader
        .read_page(Some(unknown), &filter, 1024, 9)
        .expect("page");
    assert_eq!(page.unreadable_files, [archive_name(7)]);
    assert_eq!(seqs(&page), [1]);
}

#[test]
fn exact_and_tiny_budgets_extend_only_the_newest_record() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(active(dir.path()), [row(1), row(2)].concat()).expect("active");
    let reader = reader(dir.path());
    for budget in [1, row(2).len()] {
        let pages = walk(&reader, budget, 10);
        assert_eq!(pages.len(), 2);
        assert_eq!(seqs(&pages[0]), [2]);
        assert_eq!(seqs(&pages[1]), [1]);
        assert!(pages[0].bytes_read > budget);
        if budget > 1 {
            assert_eq!(pages[0].bytes_read, budget + 1);
        }
        assert_eq!(pages[1].bytes_read, row(1).len());
        for page in pages {
            assert_eq!((page.damaged_lines, page.too_long_lines), (0, 0));
        }
    }
}

#[test]
fn a_long_row_gives_its_first_columns_on_one_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let details = one_value(3 * MIB);
    let long = line_with_details(2, 2, "get_record", "mallory", "invalid_request", &details);
    let file = [row(1), long.clone(), row(3)].concat();
    fs::write(active(dir.path()), &file).expect("active");
    let reader = reader(dir.path());
    let pages = walk(&reader, MIB, 10);
    let found: Vec<Vec<u64>> = pages.iter().map(seqs).collect();
    assert_eq!(found, [vec![3], vec![2], vec![1]]);
    let record = &pages[1].records[0];
    assert_eq!(
        (&*record.event, &*record.user, &*record.result),
        ("get_record", "mallory", "invalid_request")
    );
    assert_eq!(record.session_id_prefix, [2; 8]);
    assert!(record.details_canonical_msgpack.is_empty());
    assert_eq!(record.left_out_details, details.len() as u64);
    assert!(pages[1].bytes_read > long.len());
    for page in &pages {
        assert_eq!((page.damaged_lines, page.too_long_lines), (0, 0));
    }
    // A filter sees the long row like any other.
    let filter = AuditFilter {
        user: Some("alice".into()),
        ..AuditFilter::default()
    };
    let page = reader
        .read_page(pages[0].continuation, &filter, MIB, 10)
        .expect("page");
    assert_eq!((page.records, page.too_long_lines), (Vec::new(), 0));
    assert_eq!(page.continuation, pages[1].continuation);
}

#[test]
fn a_row_of_one_mib_is_whole_and_one_byte_more_is_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    let reader = reader(dir.path());
    // One length for each way in which base64 text can end.
    for length in [785_000, 785_001, 785_002] {
        let details = one_value(length);
        let bare = line_with_details(1, 1, "login", "", "ok", &details).len();
        for (row, left_out) in [(MIB, 0), (MIB + 1, length as u64)] {
            let user = "u".repeat(row - bare);
            let line = line_with_details(1, 1, "login", &user, "ok", &details);
            assert_eq!(line.len(), row);
            fs::write(active(dir.path()), line).expect("active");
            let pages = walk(&reader, 256, 3);
            assert_eq!(pages.len(), 1);
            let record = &pages[0].records[0];
            assert_eq!(record.user, user);
            assert_eq!(record.left_out_details, left_out);
            assert_eq!(record.details_canonical_msgpack.is_empty(), left_out > 0);
        }
    }
}

#[test]
fn a_long_row_that_is_no_event_is_counted_once_and_passed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let reader = reader(dir.path());
    let long = line_with_details(2, 2, "login", "alice", "ok", &one_value(MIB));
    for (what, rows) in [
        ("no columns", format!("{}\n", "x".repeat(MIB + 512))),
        (
            "columns past the head",
            format!("2\t2\t{}\n", "x".repeat(MIB)),
        ),
        ("no end", long.trim_end().to_owned()),
    ] {
        fs::write(active(dir.path()), format!("{}{rows}", row(1))).expect("active");
        let pages = walk(&reader, 256, 3);
        let found: Vec<Vec<u64>> = pages.iter().map(seqs).collect();
        assert_eq!(found, [vec![], vec![1]], "{what}");
        assert_eq!(pages[0].too_long_lines, 1, "{what}");
        assert_eq!(pages[0].damaged_files, ["audit.log"], "{what}");
        assert_eq!((pages[1].damaged_lines, pages[1].too_long_lines), (0, 0));
    }
}

#[test]
fn a_row_longer_than_any_event_is_passed_by_several_pages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rows = format!("{}{}\n", row(1), "x".repeat(24 * MIB));
    fs::write(active(dir.path()), &rows).expect("active");
    let pages = walk(&reader(dir.path()), MIB, 3);
    assert!(pages.len() > 2, "{} pages", pages.len());
    assert_eq!(pages[0].too_long_lines, 1);
    assert_eq!(pages[0].damaged_files, ["audit.log"]);
    assert!(pages[0].bytes_read < rows.len());
    for page in &pages[1..] {
        assert_eq!((page.damaged_lines, page.too_long_lines), (0, 0));
        assert!(page.bytes_read <= MIB);
    }
    assert_eq!(pages.iter().flat_map(seqs).collect::<Vec<_>>(), [1]);
}

#[test]
fn a_file_that_becomes_unreadable_between_two_pages_is_named_and_skipped() {
    // Pruned, or no file any more: neither opens.
    for replaced in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(archive(dir.path(), 1), row(1)).expect("oldest");
        fs::write(archive(dir.path(), 2), [row(2), row(3)].concat()).expect("archive");
        fs::write(active(dir.path()), row(4)).expect("active");
        let reader = reader(dir.path());
        let filter = AuditFilter::default();
        let first = reader.read_page(None, &filter, 1024, 2).expect("first");
        assert_eq!(seqs(&first), [4, 3]);
        assert!(first.unreadable_files.is_empty());
        fs::remove_file(archive(dir.path(), 2)).expect("remove");
        if replaced {
            fs::create_dir(archive(dir.path(), 2)).expect("directory");
        }
        let second = reader
            .read_page(first.continuation, &filter, 1024, 2)
            .expect("second");
        assert_eq!(second.unreadable_files, [archive_name(2)]);
        assert_eq!(seqs(&second), [1]);
        assert_eq!(second.damaged_lines, 0);
        assert_eq!(second.continuation, None);
    }
}

#[test]
fn an_active_file_that_does_not_open_leaves_the_archives_readable() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(archive(dir.path(), 1), row(1)).expect("archive");
    let reader = reader(dir.path());
    fs::remove_file(active(dir.path())).expect("remove");
    fs::create_dir(active(dir.path())).expect("directory");
    let page = reader
        .read_page(None, &AuditFilter::default(), 1024, 9)
        .expect("page");
    assert_eq!(page.unreadable_files, ["audit.log"]);
    assert_eq!(seqs(&page), [1]);
    assert_eq!(page.continuation, None);
}

#[test]
fn only_another_file_under_the_same_name_makes_a_continuation_stale() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(archive(dir.path(), 1), [row(1), row(2)].concat()).expect("archive");
    fs::write(active(dir.path()), [row(3), row(4)].concat()).expect("active");
    let reader = reader(dir.path());
    let filter = AuditFilter::default();
    let in_active = reader.read_page(None, &filter, 1024, 1).expect("page");
    let in_archive = reader.read_page(None, &filter, 1024, 3).expect("page");
    assert_eq!(seqs(&in_archive), [4, 3, 2]);

    // The rotation gives the name of the active file to another one.
    fs::rename(active(dir.path()), archive(dir.path(), 2)).expect("rotate");
    fs::write(active(dir.path()), row(5)).expect("active");
    assert!(reader
        .read_page(in_active.continuation, &filter, 1024, 9)
        .is_err());
    let rest = reader
        .read_page(in_archive.continuation, &filter, 1024, 9)
        .expect("the archive is untouched");
    assert_eq!(seqs(&rest), [1]);
    assert_eq!(rest.continuation, None);

    // Renamed and not removed, so that its number is not given out again.
    fs::rename(archive(dir.path(), 1), dir.path().join("old")).expect("move");
    fs::write(archive(dir.path(), 1), [row(1), row(2)].concat()).expect("other file");
    assert!(reader
        .read_page(in_archive.continuation, &filter, 1024, 9)
        .is_err());
}

/// The state between the two steps of a rotation: the old name is gone and the
/// new file is not there yet.
#[test]
fn a_continuation_in_an_active_file_that_lost_its_name_is_stale() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(active(dir.path()), [row(1), row(2)].concat()).expect("active");
    let reader = reader(dir.path());
    let filter = AuditFilter::default();
    let first = reader.read_page(None, &filter, 1024, 1).expect("page");
    assert_eq!(seqs(&first), [2]);
    fs::rename(active(dir.path()), archive(dir.path(), 1)).expect("rename");
    assert!(reader
        .read_page(first.continuation, &filter, 1024, 9)
        .is_err());
    // A new walk finds the rows where they are now.
    let fresh = reader.read_page(None, &filter, 1024, 9).expect("page");
    assert_eq!(seqs(&fresh), [2, 1]);
}

#[test]
fn one_page_opens_a_bounded_number_of_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(archive(dir.path(), 1), row(1)).expect("oldest");
    for number in 2..=71 {
        fs::create_dir(archive(dir.path(), number)).expect("does not open");
    }
    fs::write(active(dir.path()), row(2)).expect("active");
    let pages = walk(&reader(dir.path()), 4096, 10);
    assert_eq!(pages.len(), 2);
    assert_eq!(seqs(&pages[0]), [2]);
    // The active file is the 64th.
    assert_eq!(pages[0].unreadable_files.len(), 63);
    assert_eq!(pages[1].unreadable_files.len(), 7);
    assert_eq!(seqs(&pages[1]), [1]);
}

#[test]
fn stray_names_are_reported_at_boot_and_not_at_every_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let stray = format!("{}.gz", archive_name(1));
    fs::write(dir.path().join(stray), b"packed").expect("stray file");
    let ring = Arc::new(LogRing::new(64));
    let warnings = || {
        let filter = LogFilter {
            substring: Some("ignoring a non-rotation file".to_owned()),
            ..LogFilter::default()
        };
        ring.read(&filter, None, 64).records.len()
    };
    let subscriber = tracing_subscriber::registry().with(LogRingLayer::new(Arc::clone(&ring)));
    tracing::subscriber::with_default(subscriber, || {
        let (appender, _) =
            FjallAuditAppender::open_recovered_strict(dir.path(), &KEY, None).expect("recovery");
        let at_boot = warnings();
        assert!(at_boot > 0, "the capture must work");
        let reader = AuditReader::new(&appender);
        for _ in 0..3 {
            reader
                .read_page(None, &AuditFilter::default(), 1, 1)
                .expect("page");
        }
        assert_eq!(warnings(), at_boot);
    });
}

#[test]
fn archives_are_opened_only_when_a_page_reaches_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(archive(dir.path(), 1), row(1)).expect("oldest");
    fs::create_dir(archive(dir.path(), 2)).expect("does not open");
    fs::write(archive(dir.path(), 3), [row(2), row(3)].concat()).expect("archive");
    fs::write(active(dir.path()), row(4)).expect("active");
    let reader = reader(dir.path());
    let pages = walk(&reader, 1024, 1);
    assert_eq!(
        pages.iter().flat_map(seqs).collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );
    assert_eq!(
        pages
            .iter()
            .map(|page| page.unreadable_files.len())
            .collect::<Vec<_>>(),
        [0, 0, 0, 1]
    );
    // One page over everything reads each byte once: the order costs nothing.
    let all = walk(&reader, 4096, 9);
    assert_eq!(all.len(), 1);
    assert_eq!(
        all[0].bytes_read,
        (1..=4).map(|seq| row(seq).len()).sum::<usize>()
    );
}

#[test]
fn a_damaged_line_in_the_middle_hides_no_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(archive(dir.path(), 1), row(1)).expect("oldest");
    fs::write(archive(dir.path(), 2), format!("{}bad\n{}", row(2), row(3))).expect("archive");
    fs::write(active(dir.path()), row(4)).expect("active");
    let pages = walk(&reader(dir.path()), 4096, 10);
    assert_eq!(pages.len(), 1);
    assert_eq!(seqs(&pages[0]), [4, 3, 2, 1]);
    assert_eq!(pages[0].damaged_lines, 1);
    assert_eq!(pages[0].damaged_files, [archive_name(2)]);
    assert!(pages[0].unreadable_files.is_empty());
}

#[test]
fn details_that_are_not_one_value_make_the_line_damaged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let with =
        |seq: u64, details: &[u8]| line_with_details(seq, seq, "login", "alice", "ok", details);
    let history = [
        with(1, b""),
        with(2, b"\xc0"),
        // Two values, half a text, a reserved marker.
        with(3, b"\x01\x02"),
        with(4, b"\xa7det"),
        with(5, b"\xc1"),
        // Arrays in arrays, 1000 deep, with nil inside.
        with(6, &[&[0x91; 1000][..], &[0xc0]].concat()),
        with(7, b"\x81\xa4user\xa3bob"),
    ];
    fs::write(active(dir.path()), history.concat()).expect("active");
    let page = reader(dir.path())
        .read_page(None, &AuditFilter::default(), 16 * 1024, 10)
        .expect("page");
    assert_eq!(seqs(&page), [7, 2, 1]);
    assert_eq!(page.damaged_lines, 4);
    assert_eq!(page.damaged_files, ["audit.log"]);
}

#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_an_archive_is_not_followed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let elsewhere = dir.path().join("elsewhere");
    fs::write(&elsewhere, row(1)).expect("target");
    symlink(&elsewhere, archive(dir.path(), 1)).expect("link");
    fs::write(active(dir.path()), row(2)).expect("active");
    let pages = walk(&reader(dir.path()), 1024, 9);
    assert_eq!(pages.len(), 1);
    assert_eq!(seqs(&pages[0]), [2]);
    assert_eq!(pages[0].unreadable_files, [archive_name(1)]);
}

/// Names that a clock set back has left: 99, 5 and 50 along the chain.
#[test]
fn archives_come_in_the_order_that_the_appender_verified() {
    let dir = tempfile::tempdir().expect("tempdir");
    let appender = FjallAuditAppender::open_strict(dir.path()).expect("appender");
    let writer = AuditChainWriter::new(AuditChain::new(KEY), appender);
    for _ in 0..5 {
        append(&writer);
    }
    drop(writer);
    let history = fs::read_to_string(active(dir.path())).expect("history");
    let lines: Vec<&str> = history.split_inclusive('\n').collect();
    for (number, line) in [(99, lines[0]), (5, lines[1]), (50, lines[2])] {
        fs::write(archive(dir.path(), number), line).expect("archive");
    }
    fs::write(active(dir.path()), lines[3]).expect("active");
    // Without rotation or retention, which do not need this order themselves.
    let (appender, _) =
        FjallAuditAppender::open_recovered_strict(dir.path(), &KEY, None).expect("recovery");
    let reader = AuditReader::new(&appender);
    drop(appender);

    // An archive made after the boot follows by its name.
    fs::rename(active(dir.path()), archive(dir.path(), 100)).expect("rotate");
    fs::write(active(dir.path()), lines[4]).expect("active");
    for budget in [1, 4096] {
        let pages = walk(&reader, budget, 10);
        assert_eq!(
            pages.iter().flat_map(seqs).collect::<Vec<_>>(),
            [5, 4, 3, 2, 1]
        );
    }

    // The place of a pruned archive is known without its file.
    let filter = AuditFilter::default();
    let in_fifty = AuditContinuation {
        archive: Some(50),
        ..AuditContinuation::default()
    };
    fs::remove_file(archive(dir.path(), 50)).expect("prune");
    let page = reader
        .read_page(Some(in_fifty), &filter, 4096, 10)
        .expect("page");
    assert_eq!(page.unreadable_files, [archive_name(50)]);
    assert_eq!(seqs(&page), [2, 1]);
}

/// A cap of one byte rotates after every record of the real appender.
#[test]
fn rotations_during_a_walk_neither_repeat_nor_hide_a_record() {
    let dir = tempfile::tempdir().expect("tempdir");
    let appender =
        FjallAuditAppender::open_strict_with_rotation(dir.path(), Some(1), 0).expect("appender");
    let reader = AuditReader::new(&appender);
    let writer = AuditChainWriter::new(AuditChain::new(KEY), appender);
    for _ in 0..4 {
        append(&writer);
    }
    let mut cursor = None;
    let mut seen = Vec::new();
    for _ in 0..8 {
        let page = reader
            .read_page(cursor, &AuditFilter::default(), 4096, 1)
            .expect("page");
        assert!(page.unreadable_files.is_empty());
        seen.extend(seqs(&page));
        cursor = page.continuation;
        if cursor.is_none() {
            break;
        }
        append(&writer);
    }
    assert_eq!(seen, [4, 3, 2, 1]);
}

#[tokio::test]
async fn the_blocking_form_gives_the_same_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(active(dir.path()), row(1)).expect("active");
    let reader = Arc::new(reader(dir.path()));
    let filter = AuditFilter::default();
    let direct = reader.read_page(None, &filter, 1024, 9).expect("page");
    let blocking = reader
        .read_page_blocking(None, filter, 1024, 9)
        .await
        .expect("page");
    assert_eq!(blocking, direct);
}
