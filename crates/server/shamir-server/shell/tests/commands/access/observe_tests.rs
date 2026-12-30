//! `log`, `audit` and `metrics`: what is refused before any dial, how pages are
//! collected and how the replies are shown.

use std::cell::RefCell;

use clap::Parser;
use serde_json::json;
use shamir_query_types::admin::observe::{
    AuditRecord, LogLevel, LogRecord, MetricBucket, MetricKind, MetricLabel, MetricQuantile,
    MetricSample, MetricValue, ServerMetricsReply,
};

use super::super::{audit, log, metrics, AuditCli, LogCli, MetricsCli};
use super::{collect, Page, MAX_PAGES};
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
