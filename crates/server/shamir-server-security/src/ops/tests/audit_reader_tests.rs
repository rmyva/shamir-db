use crate::ops::{AuditFilter, AuditReader};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::fs;

fn audit_line(seq: u64, time_ns: u64, event: &str, user: &str, result: &str) -> String {
    format!(
        "{seq}\t{time_ns}\t{event}\ttcp\t{user}\t127.0.0.0/24\t{}\t{result}\t{}\t{}\t{}\n",
        URL_SAFE_NO_PAD.encode([seq as u8; 8]),
        URL_SAFE_NO_PAD.encode(b"details"),
        URL_SAFE_NO_PAD.encode([0x11; 32]),
        URL_SAFE_NO_PAD.encode([0x22; 32]),
    )
}

#[test]
fn reads_newest_rotated_then_active_with_filters_and_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        dir.path().join("audit.log.00000000000000000001"),
        audit_line(1, 10, "login", "alice", "ok"),
    )
    .expect("rotated");
    fs::write(
        dir.path().join("audit.log"),
        format!(
            "{}{}",
            audit_line(2, 20, "logout", "bob", "ok"),
            audit_line(3, 30, "login", "alice", "failed")
        ),
    )
    .expect("active");
    let reader = AuditReader::open(dir.path()).expect("reader");
    let filter = AuditFilter {
        from_time_ns: Some(20),
        through_time_ns: Some(30),
        user: Some("alice".to_owned()),
        event: Some("login".to_owned()),
        result: Some("failed".to_owned()),
    };
    let page = reader.read_page(None, &filter, 4096, 8).expect("page");
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq, 3);
    assert!(page.bytes_read <= 4096);
}

#[test]
fn hmac_columns_never_appear_in_the_public_record() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        dir.path().join("audit.log"),
        audit_line(1, 5, "key_rotation", "alice", "ok"),
    )
    .expect("active");
    let reader = AuditReader::open(dir.path()).expect("reader");
    let page = reader
        .read_page(None, &AuditFilter::default(), 1024, 1)
        .expect("page");
    let record = &page.records[0];
    assert_eq!(record.event, "key_rotation");
    assert!(!format!("{record:?}").contains(&URL_SAFE_NO_PAD.encode([0x22; 32])));
}

#[test]
fn damaged_and_unfinished_records_are_named_and_not_returned() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        dir.path().join("audit.log"),
        format!("{}partial", audit_line(1, 5, "login", "alice", "ok")),
    )
    .expect("active");
    let reader = AuditReader::open(dir.path()).expect("reader");
    let page = reader
        .read_page(None, &AuditFilter::default(), 1024, 10)
        .expect("page");
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq, 1);
    assert_eq!(page.damaged_lines, 1);
    assert!(page.damaged_files.iter().any(|name| name == "audit.log"));
}

#[test]
fn continuation_refuses_file_set_changes_and_zero_budget_does_no_reads() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        dir.path().join("audit.log"),
        audit_line(1, 5, "login", "alice", "ok"),
    )
    .expect("active");
    let reader = AuditReader::open(dir.path()).expect("reader");
    let first = reader
        .read_page(None, &AuditFilter::default(), 0, 10)
        .expect("empty page");
    assert_eq!(first.bytes_read, 0);
    fs::write(dir.path().join("audit.log.00000000000000000001"), b"").expect("rotate file appears");
    assert!(reader
        .read_page(Some(first.continuation), &AuditFilter::default(), 1024, 10)
        .is_err());
}

fn row(seq: u64) -> String {
    audit_line(seq, seq, "login", "alice", "ok")
}

#[test]
fn partial_window_growth_shrink_and_debug() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit.log");
    let original = format!("{}{}{}", row(1), row(2), row(3));
    fs::write(&path, &original).unwrap();
    let reader = AuditReader::open(dir.path()).unwrap();
    let budget = row(3).len() + 95;
    let filter = AuditFilter::default();
    let first = reader.read_page(None, &filter, budget, 9).unwrap();
    assert_eq!(first.bytes_read, budget);
    assert_eq!(first.records.len(), 1);
    assert_eq!(first.records[0].seq, 3);
    assert_eq!(first.damaged_lines, 0);
    let debug = format!("{first:?}");
    for mac in [0x11, 0x22] {
        let text = URL_SAFE_NO_PAD.encode([mac; 32]);
        assert!(!debug.contains(&text));
        assert!(!debug.contains(&format!("{:?}", text.as_bytes())[1..70]));
    }
    fs::write(&path, format!("{original}{}", row(4))).unwrap();
    let second = reader
        .read_page(Some(first.continuation), &filter, budget, 1)
        .unwrap();
    assert_eq!(second.records[0].seq, 2);
    let last = reader
        .read_page(Some(second.continuation.clone()), &filter, budget, 1)
        .unwrap();
    assert_eq!(last.records[0].seq, 1);
    assert!(last.continuation.is_done());
    fs::write(&path, row(1)).unwrap();
    assert!(reader
        .read_page(Some(second.continuation), &filter, budget, 1)
        .is_err());
}

#[test]
fn hostile_cursor_and_same_length_replacement_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit.log");
    fs::write(&path, row(1)).unwrap();
    let reader = AuditReader::open(dir.path()).unwrap();
    let filter = AuditFilter::default();
    let cursor = reader.read_page(None, &filter, 0, 1).unwrap().continuation;
    let rejected = |c| assert!(reader.read_page(Some(c), &filter, 512, 1).is_err());
    let mut bad = cursor.clone();
    bad.files[0].name = "../audit.log".into();
    rejected(bad);
    let mut bad = cursor.clone();
    bad.offset = u64::MAX;
    rejected(bad);
    let mut bad = cursor.clone();
    bad.file_index = usize::MAX;
    rejected(bad);
    fs::rename(&path, dir.path().join("old")).unwrap();
    fs::write(&path, row(2)).unwrap();
    rejected(cursor);
}

#[test]
fn exact_and_tiny_budgets_extend_only_the_newest_record() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("audit.log"),
        format!("{}{}", row(1), row(2)),
    )
    .unwrap();
    let reader = AuditReader::open(dir.path()).unwrap();
    for budget in [1, row(2).len()] {
        let page = reader
            .read_page(None, &AuditFilter::default(), budget, 10)
            .unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].seq, 2);
        assert_eq!((page.damaged_lines, page.too_long_lines), (0, 0));
        assert!(page.bytes_read > budget);
        if budget > 1 {
            assert_eq!(page.bytes_read, budget + 1);
        }
        let older = reader
            .read_page(Some(page.continuation), &AuditFilter::default(), budget, 10)
            .unwrap();
        assert_eq!(older.records[0].seq, 1);
        assert_eq!(older.bytes_read, row(1).len());
    }
}

#[test]
fn oversized_record_advances_once_then_recovers_older_row() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("audit.log"),
        format!("{}{}\n", row(1), "x".repeat(1024 * 1024 + 512)),
    )
    .unwrap();
    let reader = AuditReader::open(dir.path()).unwrap();
    let mut cursor = None;
    let mut damage = 0;
    let mut seen = Vec::new();
    for _ in 0..10 {
        let page = reader
            .read_page(cursor.clone(), &AuditFilter::default(), 256, 3)
            .unwrap();
        assert!(page.bytes_read <= 1024 * 1024 + 1);
        assert_eq!(page.damaged_lines, 0);
        assert_ne!(cursor.as_ref(), Some(&page.continuation));
        if page.too_long_lines > 0 {
            assert_eq!(page.bytes_read, 1024 * 1024 + 1);
            assert_eq!(page.damaged_files, ["audit.log"]);
        }
        damage += page.too_long_lines;
        seen.extend(page.records.into_iter().map(|r| r.seq));
        let done = page.continuation.is_done();
        cursor = Some(page.continuation);
        if done {
            break;
        }
    }
    assert_eq!(damage, 1);
    assert_eq!(seen, [1]);
}

#[test]
fn inverted_legacy_suffixes_and_bad_middle_do_not_hide_history() {
    let dir = tempfile::tempdir().unwrap();
    let archive = |n: u64| dir.path().join(format!("audit.log.{n:020}"));
    fs::write(archive(99), row(1)).unwrap();
    fs::create_dir(archive(50)).unwrap();
    fs::write(archive(5), format!("{}bad\n{}", row(2), row(3))).unwrap();
    fs::write(dir.path().join("audit.log"), row(4)).unwrap();
    let reader = AuditReader::open(dir.path()).unwrap();
    let page = reader
        .read_page(None, &AuditFilter::default(), 4096, 10)
        .unwrap();
    assert_eq!(
        page.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );
    assert_eq!(page.damaged_lines, 1);
    assert_eq!(
        page.damaged_files,
        [
            "audit.log.00000000000000000005",
            "audit.log.00000000000000000050"
        ]
    );
}
