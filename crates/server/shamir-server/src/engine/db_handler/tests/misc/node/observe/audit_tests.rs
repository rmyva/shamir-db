//! `read_audit`: pages of the audit log, and the event about every one of them.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_query_builder::wire::admin::read_audit;
use shamir_query_types::admin::observe::{AuditRecord, ReadAuditReply, ReadAuditReq};
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_server_security::ops::AuditReader;
use shamir_types::types::value::QueryValue;

use super::support::{ask, ask_within, handler, refusal};
use crate::audit_appender::FjallAuditAppender;
use crate::db_handler::{ServerReads, ShamirDbHandler};

const KEY: [u8; 32] = [0x39; 32];

/// An appender that writes nothing.
struct Refusing;

impl AuditAppender for Refusing {
    fn append_entry(&self, _: &AuditEntry) -> io::Result<()> {
        Err(io::Error::other("the disk is full"))
    }

    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> io::Result<()> {
        Ok(())
    }
}

/// A writer whose records are in the file as soon as they are written, and that
/// starts a new file when the present one passes `rotate_at` bytes.
fn open(dir: &Path, rotate_at: Option<u64>) -> (Arc<FjallAuditAppender>, Arc<AuditChainWriter>) {
    let appender =
        FjallAuditAppender::open_strict_with_rotation(dir, rotate_at, 0).expect("appender");
    let writer = writer_of(&appender);
    (appender, writer)
}

fn writer_of(appender: &Arc<FjallAuditAppender>) -> Arc<AuditChainWriter> {
    Arc::new(AuditChainWriter::new(
        AuditChain::new(KEY),
        Arc::clone(appender) as Arc<dyn AuditAppender>,
    ))
}

fn append(writer: &AuditChainWriter, user: &str, details: Vec<u8>) {
    append_event(writer, "login", user, details);
}

fn append_event(writer: &AuditChainWriter, event: &str, user: &str, details: Vec<u8>) {
    writer
        .append(
            event,
            "tcp",
            user,
            "127.0.0.0/24",
            [0; 8],
            "ok",
            details,
            42,
        )
        .expect("append");
}

/// A handler that reads what `appender` writes and records with `writer`.
async fn over(appender: &FjallAuditAppender, writer: Arc<AuditChainWriter>) -> ShamirDbHandler {
    let reads = ServerReads {
        audit: Some(Arc::new(AuditReader::new(appender))),
        ..ServerReads::default()
    };
    handler(reads).await.with_audit_writer(writer)
}

fn page_of(reply: DbResponse) -> ReadAuditReply {
    match reply {
        DbResponse::ReadAudit(reply) => reply,
        other => panic!("audit records were expected, not {other:?}"),
    }
}

fn asked(limit: u32, continuation: Option<String>) -> ReadAuditReq {
    ReadAuditReq {
        limit: Some(limit),
        continuation,
        ..ReadAuditReq::default()
    }
}

async fn page(handler: &ShamirDbHandler, request: ReadAuditReq) -> ReadAuditReply {
    page_of(ask(handler, read_audit(request)).await)
}

fn seqs(page: &ReadAuditReply) -> Vec<u64> {
    page.records.iter().map(|record| record.seq).collect()
}

fn details(record: &AuditRecord) -> QueryValue {
    rmp_serde::from_slice(&record.details).expect("one MessagePack value")
}

fn member<'a>(details: &'a QueryValue, name: &str) -> Option<&'a QueryValue> {
    match details {
        QueryValue::Map(members) => members.get(name),
        other => panic!("a map was expected, not {other:?}"),
    }
}

/// How many bytes the note in the place of the details names.
fn left_out(record: &AuditRecord) -> Option<i64> {
    let details: QueryValue = rmp_serde::from_slice(&record.details).ok()?;
    match details {
        QueryValue::Map(members) => match members.get("details_left_out_bytes") {
            Some(QueryValue::Int(bytes)) => Some(*bytes),
            _ => None,
        },
        _ => None,
    }
}

#[tokio::test]
async fn a_read_is_recorded_with_its_filters_and_the_number_of_its_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (appender, writer) = open(dir.path(), None);
    append(&writer, "alice", Vec::new());
    append(&writer, "bob", vec![0x81, 0xa1, b'n', 0x07]);
    append(&writer, "alice", vec![0x01]);
    let handler = over(&appender, writer).await;

    let alice = page(
        &handler,
        ReadAuditReq {
            user: Some("alice".into()),
            event: Some("login".into()),
            result: Some("ok".into()),
            from_time_ns: Some(1),
            through_time_ns: Some(42),
            ..ReadAuditReq::default()
        },
    )
    .await;
    assert_eq!(seqs(&alice), [3, 1]);
    assert_eq!(alice.continuation, None);
    let oldest = &alice.records[1];
    assert_eq!(oldest.details, [0xc0], "no details are one nil");
    assert!(oldest.session_id_prefix.is_empty());
    assert_eq!((oldest.time_ns, oldest.transport.as_str()), (42, "tcp"));
    assert_eq!(oldest.ip_subnet, "127.0.0.0/24");

    // The read above is the newest record now; this one is not among its own.
    let all = page(&handler, ReadAuditReq::default()).await;
    assert_eq!(seqs(&all), [4, 3, 2, 1]);
    assert_eq!(
        member(&details(&all.records[2]), "n"),
        Some(&QueryValue::Int(7))
    );
    let read = &all.records[0];
    assert_eq!(
        (read.event.as_str(), read.result.as_str()),
        ("read_audit", "ok")
    );
    assert_eq!(
        (read.user.as_str(), read.transport.as_str()),
        ("operator", "tcp")
    );
    assert_eq!(read.session_id_prefix, [0xB7; 8]);
    let said = details(read);
    let text = |value: &str| QueryValue::Str(value.to_owned());
    assert_eq!(member(&said, "user"), Some(&text("alice")));
    assert_eq!(member(&said, "event"), Some(&text("login")));
    assert_eq!(member(&said, "result"), Some(&text("ok")));
    assert_eq!(member(&said, "from_time_ns"), Some(&QueryValue::Int(1)));
    assert_eq!(member(&said, "through_time_ns"), Some(&QueryValue::Int(42)));
    assert_eq!(member(&said, "continued"), Some(&QueryValue::Bool(false)));
    assert_eq!(member(&said, "records"), Some(&QueryValue::Int(2)));
}

/// Every page writes a record, and every record starts a new file: the walk
/// still gives what was there when it began, once.
#[tokio::test]
async fn a_walk_does_not_meet_the_records_of_its_own_reads() {
    for rotate_at in [None, Some(1)] {
        let dir = tempfile::tempdir().expect("tempdir");
        let (appender, writer) = open(dir.path(), rotate_at);
        for _ in 0..4 {
            append(&writer, "alice", Vec::new());
        }
        let handler = over(&appender, writer).await;
        let mut seen = Vec::new();
        let mut continuation = None;
        for _ in 0..8 {
            let page = page(&handler, asked(1, continuation.take())).await;
            assert!(page.unreadable_files.is_empty(), "{page:?}");
            seen.extend(seqs(&page));
            continuation = page.continuation;
            if continuation.is_none() {
                break;
            }
        }
        assert_eq!(seen, [4, 3, 2, 1], "rotation at {rotate_at:?}");
        assert_eq!(continuation, None);
    }
}

/// The rest of the active file has gone into an archive between two pages.
#[tokio::test]
async fn a_rotation_of_the_file_that_is_being_read_ends_the_walk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (appender, writer) = open(dir.path(), None);
    append(&writer, "alice", Vec::new());
    append(&writer, "alice", Vec::new());
    drop((appender, writer));
    let size = fs::metadata(dir.path().join("audit.log"))
        .expect("audit.log")
        .len();
    // The event of the first page is what fills the file.
    let (appender, writer) = open(dir.path(), Some(size + 1));
    let handler = over(&appender, writer).await;
    let first = page(&handler, asked(1, None)).await;
    assert_eq!(seqs(&first), [2]);
    let next = read_audit(asked(1, first.continuation));
    assert_eq!(refusal(&handler, next).await, WireFaultCode::CursorExpired);
    let again = page(&handler, ReadAuditReq::default()).await;
    assert_eq!(again.records.last().map(|record| record.seq), Some(1));
}

#[tokio::test]
async fn a_read_that_cannot_be_recorded_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (appender, writer) = open(dir.path(), None);
    append(&writer, "alice", Vec::new());
    let refusing = Arc::new(AuditChainWriter::new(
        AuditChain::new(KEY),
        Arc::new(Refusing),
    ));
    let handler = over(&appender, refusing).await;
    let code = refusal(&handler, read_audit(ReadAuditReq::default())).await;
    assert_eq!(code, WireFaultCode::Internal);
}

/// The appender of a launched server writes in batches: the event of a read does
/// not wait for the next one, and without it on the disk no record leaves.
#[tokio::test]
async fn the_event_is_on_the_disk_before_the_reply() {
    let dir = tempfile::tempdir().expect("tempdir");
    // No batch is written by the clock.
    let appender =
        FjallAuditAppender::open_batched(dir.path(), Duration::from_secs(3600)).expect("appender");
    let writer = writer_of(&appender);
    append(&writer, "alice", Vec::new());
    let handler = over(&appender, Arc::clone(&writer)).await;
    let file = || fs::read_to_string(dir.path().join("audit.log")).expect("audit.log");
    assert_eq!(file(), "", "the event of alice waits for its batch");

    page(&handler, asked(1, None)).await;
    let written = file();
    let events: Vec<_> = written
        .lines()
        .map(|line| line.split('\t').nth(2))
        .collect();
    assert_eq!(events, [Some("login"), Some("read_audit")]);

    appender.arm_fail_next_flush();
    let request = || read_audit(asked(1, None));
    assert_eq!(refusal(&handler, request()).await, WireFaultCode::Internal);
    assert_eq!(file(), written);
    assert_eq!(writer.lost_events(), 1);
    // The disk works again, but the chain has a gap: the log stays closed.
    assert_eq!(refusal(&handler, request()).await, WireFaultCode::Internal);
}

/// Without a writer nobody could see the read later, so there is none.
#[tokio::test]
async fn a_handler_without_an_audit_log_reads_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (appender, writer) = open(dir.path(), None);
    append(&writer, "alice", Vec::new());
    let reads = ServerReads {
        audit: Some(Arc::new(AuditReader::new(&appender))),
        ..ServerReads::default()
    };
    let handler = handler(reads).await;
    let code = refusal(&handler, read_audit(ReadAuditReq::default())).await;
    assert_eq!(code, WireFaultCode::UnsupportedOperation);
}

/// A row over one MiB, as an old server may have written, says who did what.
#[tokio::test]
async fn a_record_over_one_mib_comes_without_its_details() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (appender, writer) = open(dir.path(), None);
    append(&writer, "alice", Vec::new());
    let bytes = 1024 * 1024;
    let mut details = vec![0; bytes];
    details[0] = 0xc6;
    details[1..5].copy_from_slice(&(bytes as u32 - 5).to_be_bytes());
    append(&writer, "mallory", details);
    let handler = over(&appender, writer).await;
    let first = page(&handler, asked(9, None)).await;
    let [record] = first.records.as_slice() else {
        panic!("one record was expected: {first:?}");
    };
    assert_eq!((record.seq, record.user.as_str()), (2, "mallory"));
    assert_eq!(left_out(record), Some(bytes as i64));
    assert_eq!((first.too_long_lines, first.damaged_files.len()), (0, 0));
    let second = page(&handler, asked(9, first.continuation)).await;
    assert_eq!(seqs(&second), [1]);
    assert_eq!(left_out(&second.records[0]), None);
}

/// A record too large for the reply comes without its details, and one without
/// room even then is counted; all the others come, in replies that obey their
/// size, and the event names what was given out.
#[tokio::test]
async fn a_reply_without_room_has_fewer_records_and_loses_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (appender, writer) = open(dir.path(), None);
    // Texts of 1000 bytes, one of 6000 and an event as long in the middle: the
    // log takes no more than 255 bytes of any other member.
    let text = |bytes: u16| {
        let mut details = vec![0xda];
        details.extend(bytes.to_be_bytes());
        details.extend(vec![b'x'; usize::from(bytes)]);
        details
    };
    let long = "e".repeat(6000);
    for number in 1..=12 {
        let event = if number == 3 { long.as_str() } else { "login" };
        let details = text(if number == 6 { 6000 } else { 1000 });
        append_event(&writer, event, "alice", details);
    }
    let handler = over(&appender, writer).await;
    let mut seen = Vec::new();
    let mut given_out = Vec::new();
    let mut too_long = 0;
    let mut continuation = None;
    for _ in 0..12 {
        let request = read_audit(asked(1000, continuation.take()));
        let page = page_of(ask_within(&handler, request, 5000).await);
        assert!(page.records.len() <= 4, "{} records", page.records.len());
        given_out.push(page.records.len() as i64);
        seen.extend(seqs(&page));
        for record in &page.records {
            let expected = (record.seq == 6).then_some(6003);
            assert_eq!(left_out(record), expected, "record {}", record.seq);
        }
        let named = usize::from(page.too_long_lines > 0);
        assert_eq!(page.damaged_files, vec!["audit.log"; named]);
        too_long += page.too_long_lines;
        continuation = page.continuation;
        if continuation.is_none() {
            break;
        }
    }
    assert_eq!(continuation, None);
    assert_eq!(seen, [12, 11, 10, 9, 8, 7, 6, 5, 4, 2, 1]);
    assert_eq!(too_long, 1);

    let events = page(
        &handler,
        ReadAuditReq {
            event: Some("read_audit".into()),
            ..ReadAuditReq::default()
        },
    )
    .await;
    let recorded: Vec<_> = events
        .records
        .iter()
        .rev()
        .map(|event| member(&details(event), "records").cloned())
        .collect();
    let expected: Vec<_> = given_out
        .into_iter()
        .map(|count| Some(QueryValue::Int(count)))
        .collect();
    assert_eq!(recorded, expected);
}
