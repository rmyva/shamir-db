//! `log`, `audit` and `metrics`: what is refused before any dial, how pages are
//! collected and how the replies are shown.

use std::cell::RefCell;
use std::future::{pending, Future};
use std::ops::RangeInclusive;
use std::time::Duration;

use clap::Parser;
use serde_json::{json, Value};
use shamir_client::{ClientError, CloseCause, LostOutcome};
use shamir_query_types::admin::observe::{
    AuditRecord, LogLevel, LogRecord, MetricBucket, MetricKind, MetricLabel, MetricQuantile,
    MetricSample, MetricValue, ReadLogReply, ReadLogReq, ServerMetricsReply,
};
use tokio::time::{sleep, Instant};

use super::super::{audit, log, metrics, AuditCli, LogCli, MetricsCli};
use super::{collect, Page, MAX_PAGES};
use crate::shell::connect::{request_error, REQUEST_TIMEOUT};
use crate::shell::output::ShellError;

#[derive(Parser)]
enum Line {
    Log(LogCli),
    Audit(AuditCli),
    Metrics(MetricsCli),
}

/// The words are accepted by the grammar and by the plan.
fn accepted(words: &str) -> bool {
    let words = std::iter::once("shell").chain(words.split_whitespace());
    match Line::try_parse_from(words) {
        Ok(Line::Log(line)) => line.plan().is_ok(),
        Ok(Line::Audit(line)) => line.plan().is_ok(),
        Ok(Line::Metrics(line)) => line.plan().is_ok(),
        Err(_) => false,
    }
}

#[test]
fn what_cannot_be_answered_is_refused_before_the_connection() {
    for words in [
        "log",
        "log --file --level warn --target node --contains slow --limit 5",
        "log --from-ns 1 --through-ns 2 --after abc",
        "log --follow",
        "log --follow --seconds 50 --after abc",
        "audit --user alice --event login --result ok --limit 1 --after abc",
        "metrics",
        "metrics shamir_active_ --limit 3",
    ] {
        assert!(accepted(words), "{words}");
    }
    for words in [
        "log --limit 0",
        "log --level loud",
        "log --follow --file",
        "log --follow --seconds 0",
        "log --follow --seconds 51",
        "log --seconds 5",
        "log --from-ns yesterday",
        "log more",
        "audit --limit 0",
        "audit alice",
        "metrics --limit 0",
        "metrics one two",
    ] {
        assert!(!accepted(words), "{words}");
    }
}

/// Collect from a source of `pages`; the asked limits and continuations.
async fn collected(
    wanted: u32,
    pages: &[(&[u8], Option<&str>)],
) -> (Page<u8>, Vec<(u32, Option<String>)>) {
    let asked = RefCell::new(Vec::new());
    let page = collect(wanted, None, |missing, after| {
        let place = asked.borrow().len();
        asked.borrow_mut().push((missing, after));
        let (records, continuation) = pages[place.min(pages.len() - 1)];
        let page = Page {
            records: records.to_vec(),
            continuation: continuation.map(str::to_owned),
        };
        async move { Ok::<_, ShellError>(page) }
    })
    .await
    .expect("pages");
    (page, asked.into_inner())
}

#[tokio::test]
async fn an_empty_page_does_not_end_the_walk_and_a_missing_continuation_does() {
    let pages: &[(&[u8], Option<&str>)] = &[(&[1], Some("a")), (&[], Some("b")), (&[2], None)];
    let (page, asked) = collected(5, pages).await;
    assert_eq!((page.records, page.continuation), (vec![1, 2], None));
    let continuation = |text: &str| Some(text.to_owned());
    assert_eq!(
        asked,
        [(5, None), (4, continuation("a")), (4, continuation("b"))]
    );
}

#[tokio::test]
async fn the_walk_stops_with_a_place_to_go_on() {
    let pages: &[(&[u8], Option<&str>)] = &[(&[1, 2], Some("a")), (&[3], Some("b"))];
    let (page, asked) = collected(3, pages).await;
    assert_eq!(page.records, [1, 2, 3]);
    assert_eq!(page.continuation.as_deref(), Some("b"));
    assert_eq!(asked.len(), 2);

    let endless: &[(&[u8], Option<&str>)] = &[(&[], Some("on"))];
    let (page, asked) = collected(3, endless).await;
    assert!(page.records.is_empty());
    assert_eq!(page.continuation.as_deref(), Some("on"));
    assert_eq!(asked.len(), MAX_PAGES);
}

/// The answer of a scripted server; `None` is one that never comes. An error is
/// one of the SDK, which the shell maps as it does for a real request.
type Scripted = Option<Result<ReadLogReply, ClientError>>;

/// The SDK's words for a connection that ends before the reply to a read.
fn connection_closed() -> ClientError {
    ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::NothingApplied)
}

fn refused(code: &str) -> ClientError {
    ClientError::Db {
        code: code.to_owned(),
        message: String::new(),
        fault: None,
        outcome: LostOutcome::NothingApplied,
    }
}

/// Lines with these numbers, and the place after them.
fn lines(numbers: impl IntoIterator<Item = u64>, after: &str) -> ReadLogReply {
    let line = |seq: u64| LogRecord {
        seq: Some(seq),
        offset: None,
        time_ns: Some(seq),
        level: LogLevel::Info,
        target: "node".into(),
        message: format!("line {seq}"),
        truncated: false,
    };
    ReadLogReply {
        records: numbers.into_iter().map(line).collect(),
        continuation: Some(after.to_owned()),
        ..ReadLogReply::default()
    }
}

/// Follow for ten seconds, always in time for the deadline of a command.
/// `answer` gets the number of the request and the continuation in it. The
/// clock is paused: it jumps when nothing else runs.
async fn followed(
    interrupted: impl Future<Output = ()>,
    answer: impl Fn(usize, Option<String>) -> Scripted,
) -> Result<Value, ShellError> {
    let requests = RefCell::new(0);
    let ask = |request: ReadLogReq| {
        let reply = answer(*requests.borrow(), request.continuation);
        *requests.borrow_mut() += 1;
        async move {
            match reply {
                Some(reply) => reply.map_err(request_error),
                None => pending().await,
            }
        }
    };
    let began = Instant::now();
    let shown = log::follow_until(interrupted, ask, ReadLogReq::default(), 10).await;
    assert!(began.elapsed() < REQUEST_TIMEOUT);
    shown
}

fn numbers(shown: &Value) -> Vec<&str> {
    let records = shown["records"].as_array().expect("a list of lines");
    records
        .iter()
        .map(|line| line["seq"].as_str().expect("a number"))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn follow_gives_every_line_once_in_order_and_counts_the_lost_ones() {
    let began = Instant::now();
    let answer = |request: usize, after: Option<String>| {
        let after = after.as_deref();
        Some(Ok(match request {
            0 => {
                assert_eq!(after, None);
                lines([3, 2], "a")
            }
            // Line 3 comes again, because an earlier one was being written.
            1 => {
                assert_eq!(after, Some("a"));
                lines([3, 4], "b")
            }
            2 => ReadLogReply {
                lost: 5,
                ..lines([10], "c")
            },
            // Another start of the server counts from the beginning.
            3 => ReadLogReply {
                restarted: true,
                ..lines([1, 2], "d")
            },
            _ => {
                assert_eq!(after, Some("d"));
                lines([], "d")
            }
        }))
    };
    let shown = followed(pending(), answer).await.expect("lines");
    assert_eq!(numbers(&shown), ["2", "3", "4", "10", "1", "2"]);
    assert_eq!(shown["lines_lost"], "5");
    assert_eq!(shown["restarted"], true);
    assert_eq!(shown["continuation"], "d");
    assert_eq!(shown["ended"], "seconds");
    assert_eq!(began.elapsed().as_secs(), 10);
}

/// A lost connection, a server that hangs or Ctrl+C: what was collected is
/// shown, with the place to go on.
#[tokio::test(start_paused = true)]
async fn follow_that_ends_early_shows_what_it_has() {
    let lost = |request: usize, _| match request {
        0 => Some(Ok(lines([2, 1], "a"))),
        1 => Some(Ok(lines([3], "b"))),
        _ => Some(Err(connection_closed())),
    };
    let hangs = |request: usize, _| (request == 0).then(|| Ok(lines([3, 2, 1], "b")));
    let quiet = |request: usize, _| {
        Some(Ok(match request {
            0 => lines([3, 2, 1], "b"),
            _ => lines([], "b"),
        }))
    };
    let key = |seconds| sleep(Duration::from_secs(seconds));
    for (shown, ended) in [
        (followed(pending(), lost).await, "connection_failed"),
        (followed(pending(), hangs).await, "timeout_outcome_unknown"),
        (followed(key(5), hangs).await, "interrupted"),
        (followed(key(5), quiet).await, "interrupted"),
    ] {
        let shown = shown.expect("the lines of the first replies");
        assert_eq!(numbers(&shown), ["1", "2", "3"], "{ended}");
        assert_eq!(shown["continuation"], "b", "{ended}");
        assert_eq!(shown["ended"], ended);
    }
}

/// Without any reply there is nothing to show but the error.
#[tokio::test(start_paused = true)]
async fn follow_without_a_first_reply_is_an_error() {
    let denied = followed(pending(), |_, _| Some(Err(refused("access_denied")))).await;
    assert_eq!(denied, Err(ShellError::Denied));
    let busy = followed(pending(), |_, _| Some(Err(refused("server_busy")))).await;
    assert_eq!(busy.map_err(ShellError::code), Err("server_busy"));
    let hangs = followed(pending(), |_, _| None).await;
    assert_eq!(hangs, Err(ShellError::Timeout));
    let interrupted = followed(sleep(Duration::from_secs(1)), |_, _| None).await;
    assert_eq!(interrupted, Err(ShellError::Interrupted));
}

/// The reply budget of the server is full for a moment: the operator who
/// watches just that must not lose sight of the log.
#[tokio::test(start_paused = true)]
async fn follow_asks_a_busy_server_again() {
    let began = Instant::now();
    let busy_twice = |request: usize, after: Option<String>| {
        Some(match request {
            0 => Ok(lines([1], "a")),
            1 | 2 => Err(refused("server_busy")),
            3 => {
                assert_eq!(after.as_deref(), Some("a"));
                Ok(lines([2], "b"))
            }
            _ => Ok(lines([], "b")),
        })
    };
    let shown = followed(pending(), busy_twice).await.expect("lines");
    assert_eq!(numbers(&shown), ["1", "2"]);
    assert_eq!(shown["busy_replies"], "2");
    assert_eq!(shown["ended"], "seconds");
    assert_eq!(began.elapsed().as_secs(), 10);

    let stays_busy = |request: usize, _| {
        Some(match request {
            0 => Ok(lines([1], "a")),
            _ => Err(refused("server_busy")),
        })
    };
    let shown = followed(pending(), stays_busy).await.expect("lines");
    assert_eq!(numbers(&shown), ["1"]);
    assert_eq!(shown["busy_replies"], "10");
    assert_eq!(shown["ended"], "seconds");
}

#[tokio::test(start_paused = true)]
async fn follow_ends_with_its_ten_thousandth_line_and_says_so() {
    let page = |request: usize| -> RangeInclusive<u64> {
        let first = request as u64 * 1000 + 1;
        first..=first + 999
    };
    let busy = |request: usize, _| {
        Some(Ok(match request {
            0 => lines(page(0).rev(), "on"),
            _ => lines(page(request), "on"),
        }))
    };
    let shown = followed(pending(), busy).await.expect("lines");
    assert_eq!(shown["records_returned"], "10000");
    assert_eq!(shown["records"][9999]["seq"], "10000");
    assert_eq!(
        (&shown["ended"], &shown["continuation"]),
        (&json!("lines"), &json!("on"))
    );
}

#[test]
fn a_line_of_the_log_cannot_write_to_the_terminal() {
    let line = LogRecord {
        seq: Some(7),
        offset: None,
        time_ns: Some(u64::MAX),
        level: LogLevel::Warn,
        target: "node".into(),
        message: "bad\u{1b}[2J".into(),
        truncated: false,
    };
    let shown = log::project(&[line], Some("next".into()), &log::Notes::default());
    let expected = json!({
        "records": [
            {
                "seq": "7",
                "time_ns": "18446744073709551615",
                "level": "warn",
                "target": "node",
                "message": "bad\\u001B[2J",
                "truncated": false
            }
        ],
        "records_returned": "1",
        "lines_lost": "0",
        "restarted": false,
        "truncated": false,
        "damaged_lines": "0",
        "too_long_lines": "0",
        "continuation": "next"
    });
    assert_eq!(shown, Ok(expected));
}

fn audit_record(details: &[u8]) -> Page<AuditRecord> {
    Page {
        records: vec![AuditRecord {
            seq: 3,
            time_ns: 4,
            event: "read_audit".into(),
            transport: "tcp".into(),
            user: "alice".into(),
            ip_subnet: String::new(),
            session_id_prefix: vec![0xab, 0x01],
            result: "ok".into(),
            details: details.to_vec(),
        }],
        continuation: None,
    }
}

#[test]
fn an_audit_record_shows_its_details_as_a_document() {
    // {"records": 2}
    let page = audit_record(b"\x81\xa7records\x02");
    let shown = audit::project(&page, &audit::Notes::default()).expect("a document");
    let expected = json!({
        "seq": "3",
        "time_ns": "4",
        "event": "read_audit",
        "transport": "tcp",
        "user": "alice",
        "ip_subnet": "",
        "session_id_prefix": "ab01",
        "result": "ok",
        "details": {
            "records": "2"
        }
    });
    assert_eq!(shown["records"], json!([expected]));
    assert_eq!(shown["continuation"], json!(null));
    let damaged = audit::project(&audit_record(b"\xc1"), &audit::Notes::default());
    assert_eq!(damaged, Err(ShellError::Server));
}

#[test]
fn a_sample_shows_the_members_of_its_kind_and_infinity_as_a_tag() {
    let sample = |name: &str, kind| MetricSample {
        name: name.into(),
        labels: Vec::new(),
        kind,
        value: None,
        buckets: Vec::new(),
        sum: None,
        count: None,
        quantiles: Vec::new(),
    };
    let reply = ServerMetricsReply {
        samples: vec![
            MetricSample {
                value: Some(MetricValue::Counter(u64::MAX)),
                labels: vec![MetricLabel {
                    name: "repo".into(),
                    value: "main".into(),
                }],
                ..sample("a", MetricKind::Counter)
            },
            MetricSample {
                value: Some(MetricValue::Gauge(f64::NEG_INFINITY)),
                ..sample("b", MetricKind::Gauge)
            },
            MetricSample {
                buckets: vec![MetricBucket {
                    upper_bound: None,
                    count: 2,
                }],
                sum: Some(1.5),
                count: Some(2),
                ..sample("c", MetricKind::Histogram)
            },
            MetricSample {
                quantiles: vec![MetricQuantile {
                    quantile: 0.5,
                    value: 0.25,
                }],
                ..sample("d", MetricKind::Summary)
            },
        ],
        total: 9,
        truncated: true,
    };
    let expected = json!({
        "samples": [
            {
                "name": "a",
                "kind": "counter",
                "labels": {
                    "repo": "main"
                },
                "value": "18446744073709551615"
            },
            {
                "name": "b",
                "kind": "gauge",
                "value": {
                    "$nonfinite": "-inf"
                }
            },
            {
                "name": "c",
                "kind": "histogram",
                "sum": 1.5,
                "count": "2",
                "buckets": [
                    {
                        "upper_bound": {
                            "$nonfinite": "inf"
                        },
                        "count": "2"
                    }
                ]
            },
            {
                "name": "d",
                "kind": "summary",
                "quantiles": [
                    {
                        "quantile": 0.5,
                        "value": 0.25
                    }
                ]
            }
        ],
        "samples_returned": "4",
        "total": "9",
        "truncated": true
    });
    assert_eq!(metrics::project(&reply), Ok(expected));
}
