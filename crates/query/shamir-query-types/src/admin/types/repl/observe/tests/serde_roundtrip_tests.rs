//! The numeric wire of the log, audit and metrics types: the number of every
//! member and variant, what is left out, what is refused and what is skipped.
//! The bytes are written out by hand from the declarations.

use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::admin::observe::{
    AuditRecord, LogFileChange, LogLevel, LogRecord, LogSource, MetricBucket, MetricKind,
    MetricLabel, MetricQuantile, MetricSample, MetricValue, ReadAuditReply, ReadAuditReq,
    ReadLogReply, ReadLogReq, ServerMetricsReply, ServerMetricsReq,
};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::DbResponse;

/// 0.5 and 1.5 as they stand on the wire.
const HALF: [u8; 9] = [0xcb, 0x3f, 0xe0, 0, 0, 0, 0, 0, 0];
const ONE_AND_A_HALF: [u8; 9] = [0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0];

/// `value` is written as `bytes`, and read from them.
#[track_caller]
fn assert_wire<T>(value: &T, bytes: &[u8])
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let written = wire_encode(value).expect("the value is written");
    assert_eq!(written, bytes, "{value:?} is written as {written:02x?}");
    let read: T = wire_decode(bytes).expect("the bytes are read");
    assert_eq!(read, *value);
}

#[track_caller]
fn assert_refused<T: DeserializeOwned + Debug>(bytes: &[u8]) {
    let error = wire_decode::<T>(bytes).expect_err("the bytes are refused");
    assert!(matches!(error, StrictIdsError::Decode(_)), "{error:?}");
}

/// Every word of a plain enum stands under its number.
#[track_caller]
fn assert_words<T>(words: &[(T, &str)])
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    for (number, (value, word)) in (0u8..).zip(words) {
        assert_wire(value, &[number]);
        assert_eq!(serde_json::to_value(value).unwrap(), *word);
    }
    let unknown = u8::try_from(words.len()).unwrap();
    assert_refused::<T>(&[unknown]);
}

fn line() -> LogRecord {
    LogRecord {
        seq: Some(1),
        offset: None,
        time_ns: Some(2),
        level: LogLevel::Info,
        target: "t".into(),
        message: "m".into(),
        truncated: true,
    }
}

#[test]
fn every_member_of_a_request_has_its_number() {
    let log = ReadLogReq {
        source: Some(LogSource::File),
        min_level: Some(LogLevel::Warn),
        target_prefix: Some("t".into()),
        substring: Some("s".into()),
        from_time_ns: Some(1),
        through_time_ns: Some(2),
        limit: Some(3),
        continuation: Some("c".into()),
    };
    assert_wire(
        &log,
        &[
            0x88, 0, 1, 1, 3, 2, 0xa1, b't', 3, 0xa1, b's', 4, 1, 5, 2, 6, 3, 7, 0xa1, b'c',
        ],
    );
    let audit = ReadAuditReq {
        from_time_ns: Some(1),
        through_time_ns: Some(2),
        user: Some("u".into()),
        event: Some("e".into()),
        result: Some("r".into()),
        limit: Some(3),
        continuation: Some("c".into()),
    };
    assert_wire(
        &audit,
        &[
            0x87, 0, 1, 1, 2, 2, 0xa1, b'u', 3, 0xa1, b'e', 4, 0xa1, b'r', 5, 3, 6, 0xa1, b'c',
        ],
    );
    let metrics = ServerMetricsReq {
        name_prefix: Some("p".into()),
        limit: Some(3),
    };
    assert_wire(&metrics, &[0x82, 0, 0xa1, b'p', 1, 3]);
}

#[test]
fn an_absent_option_is_left_out_and_the_later_numbers_stay() {
    assert_wire(&ReadLogReq::default(), &[0x80]);
    assert_wire(&ReadAuditReq::default(), &[0x80]);
    assert_wire(&ServerMetricsReq::default(), &[0x80]);
    let log = ReadLogReq {
        limit: Some(5),
        ..Default::default()
    };
    assert_wire(&log, &[0x81, 6, 5]);
    let audit = ReadAuditReq {
        result: Some("r".into()),
        ..Default::default()
    };
    assert_wire(&audit, &[0x81, 4, 0xa1, b'r']);
    let metrics = ServerMetricsReq {
        limit: Some(5),
        ..Default::default()
    };
    assert_wire(&metrics, &[0x81, 1, 5]);
}

#[test]
fn a_request_refuses_what_it_does_not_know() {
    // The number after the last member, and a text where a number belongs.
    assert_refused::<ReadLogReq>(&[0x81, 8, 0xc0]);
    assert_refused::<ReadAuditReq>(&[0x81, 7, 0xc0]);
    assert_refused::<ServerMetricsReq>(&[0x81, 2, 0xc0]);
    assert_refused::<ReadLogReq>(&[0x81, 6, 0xa1, b'5']);
    assert_refused::<ReadAuditReq>(&[0x81, 5, 0xa1, b'5']);
    assert_refused::<ServerMetricsReq>(&[0x81, 1, 0xa1, b'5']);
    // A member named by text: `{"limit": 5}`.
    let named = [0x81, 0xa5, b'l', b'i', b'm', b'i', b't', 5];
    for refused in [
        wire_decode::<ReadLogReq>(&named).map(drop),
        wire_decode::<ReadAuditReq>(&named).map(drop),
        wire_decode::<ServerMetricsReq>(&named).map(drop),
    ] {
        assert!(matches!(refused, Err(StrictIdsError::InvalidIdentifier)));
    }
}

#[test]
fn the_words_of_the_enums_have_their_numbers() {
    assert_words(&[
        (LogLevel::Trace, "trace"),
        (LogLevel::Debug, "debug"),
        (LogLevel::Info, "info"),
        (LogLevel::Warn, "warn"),
        (LogLevel::Error, "error"),
    ]);
    assert!(LogLevel::Trace < LogLevel::Debug && LogLevel::Warn < LogLevel::Error);
    assert_words(&[(LogSource::Ring, "ring"), (LogSource::File, "file")]);
    assert_words(&[
        (LogFileChange::Rotated, "rotated"),
        (LogFileChange::Unavailable, "unavailable"),
    ]);
    assert_words(&[
        (MetricKind::Counter, "counter"),
        (MetricKind::Gauge, "gauge"),
        (MetricKind::Histogram, "histogram"),
        (MetricKind::Summary, "summary"),
    ]);
}

#[test]
fn a_line_says_where_it_stands_in_its_source() {
    assert_wire(
        &line(),
        &[
            0x86, 0, 1, 2, 2, 3, 2, 4, 0xa1, b't', 5, 0xa1, b'm', 6, 0xc3,
        ],
    );
    let of_file = LogRecord {
        seq: None,
        offset: Some(9),
        time_ns: None,
        level: LogLevel::Error,
        truncated: false,
        ..line()
    };
    assert_wire(
        &of_file,
        &[0x85, 1, 9, 3, 4, 4, 0xa1, b't', 5, 0xa1, b'm', 6, 0xc2],
    );
}

#[test]
fn a_log_reply_carries_what_the_ring_and_the_file_report() {
    assert_wire(
        &ReadLogReply::default(),
        &[0x87, 0, 0x90, 3, 0, 4, 0xc2, 6, 0, 7, 0, 8, 0, 9, 0xc2],
    );
    let full = ReadLogReply {
        records: Vec::new(),
        continuation: Some("c".into()),
        ring_id: Some(7),
        lost: 1,
        restarted: true,
        file_change: Some(LogFileChange::Unavailable),
        damaged_lines: 2,
        too_long_lines: 3,
        bytes_read: 4,
        truncated: true,
    };
    assert_wire(
        &full,
        &[
            0x8a, 0, 0x90, 1, 0xa1, b'c', 2, 7, 3, 1, 4, 0xc3, 5, 1, 6, 2, 7, 3, 8, 4, 9, 0xc3,
        ],
    );
}

#[test]
fn an_audit_reply_carries_the_record_and_names_the_bad_files() {
    let record = AuditRecord {
        seq: 1,
        time_ns: 2,
        event: "e".into(),
        transport: "t".into(),
        user: "u".into(),
        ip_subnet: "n".into(),
        session_id_prefix: vec![1, 2, 3, 4, 5, 6, 7, 8],
        result: "r".into(),
        details: vec![0xc0],
    };
    assert_wire(
        &record,
        &[
            0x89, 0, 1, 1, 2, 2, 0xa1, b'e', 3, 0xa1, b't', 4, 0xa1, b'u', 5, 0xa1, b'n', 6, 0xc4,
            8, 1, 2, 3, 4, 5, 6, 7, 8, 7, 0xa1, b'r', 8, 0xc4, 1, 0xc0,
        ],
    );
    assert_wire(
        &ReadAuditReply::default(),
        &[0x86, 0, 0x90, 2, 0, 3, 0, 4, 0x90, 5, 0x90, 6, 0],
    );
    let full = ReadAuditReply {
        records: Vec::new(),
        continuation: Some("c".into()),
        damaged_lines: 1,
        too_long_lines: 2,
        damaged_files: vec!["a".into()],
        unreadable_files: vec!["b".into()],
        bytes_read: 3,
    };
    assert_wire(
        &full,
        &[
            0x87, 0, 0x90, 1, 0xa1, b'c', 2, 1, 3, 2, 4, 0x91, 0xa1, b'a', 5, 0x91, 0xa1, b'b', 6,
            3,
        ],
    );
}

/// `Debug` ends up in logs and error texts; the names there are the public
/// ones, none of them an authentication code.
#[test]
fn an_audit_record_has_no_authentication_code() {
    let reply = ReadAuditReply {
        records: vec![AuditRecord {
            seq: 1,
            time_ns: 2,
            event: String::new(),
            transport: String::new(),
            user: String::new(),
            ip_subnet: String::new(),
            session_id_prefix: Vec::new(),
            result: String::new(),
            details: vec![0xc0],
        }],
        ..Default::default()
    };
    let named = serde_json::to_string(&reply).unwrap();
    assert!(!named.contains("hmac"), "{named}");
    assert!(!format!("{reply:?}").contains("hmac"));
}

#[test]
fn a_metric_has_the_members_of_its_kind() {
    let counter = MetricSample {
        name: "m".into(),
        labels: vec![MetricLabel {
            name: "n".into(),
            value: "v".into(),
        }],
        kind: MetricKind::Counter,
        value: Some(MetricValue::Counter(5)),
        buckets: Vec::new(),
        sum: None,
        count: None,
        quantiles: Vec::new(),
    };
    assert_wire(
        &counter,
        &[
            0x84, 0, 0xa1, b'm', 1, 0x91, 0x82, 0, 0xa1, b'n', 1, 0xa1, b'v', 2, 0, 3, 0x81, 0, 5,
        ],
    );
    let half = MetricBucket {
        upper_bound: Some(0.5),
        count: 1,
    };
    // The bucket without a bound is the one for every value.
    let every = MetricBucket {
        upper_bound: None,
        count: 2,
    };
    assert_wire(&half, &[&[0x82, 0][..], &HALF, &[1, 1]].concat());
    assert_wire(&every, &[0x81, 1, 2]);
    let histogram = MetricSample {
        labels: Vec::new(),
        kind: MetricKind::Histogram,
        value: None,
        buckets: vec![every],
        sum: Some(1.5),
        count: Some(2),
        ..counter.clone()
    };
    let head = [0x86, 0, 0xa1, b'm', 1, 0x90, 2, 2, 4, 0x91, 0x81, 1, 2, 5];
    assert_wire(&histogram, &[&head[..], &ONE_AND_A_HALF, &[6, 2]].concat());
    let summary = MetricSample {
        kind: MetricKind::Summary,
        buckets: Vec::new(),
        quantiles: vec![MetricQuantile {
            quantile: 0.5,
            value: 1.5,
        }],
        ..histogram
    };
    let head = [0x86, 0, 0xa1, b'm', 1, 0x90, 2, 3, 5];
    let bytes = [
        &head[..],
        &ONE_AND_A_HALF,
        &[6, 2, 7, 0x91, 0x82, 0],
        &HALF,
        &[1],
        &ONE_AND_A_HALF,
    ];
    assert_wire(&summary, &bytes.concat());
}

#[test]
fn a_gauge_keeps_every_float() {
    let gauge = |value: f64| {
        let bytes = wire_encode(&MetricValue::Gauge(value)).unwrap();
        assert_eq!(bytes[..3], [0x81, 1, 0xcb]);
        match wire_decode(&bytes).unwrap() {
            MetricValue::Gauge(read) => read,
            other => panic!("read as {other:?}"),
        }
    };
    assert_eq!(gauge(-0.5), -0.5);
    assert_eq!(gauge(f64::NEG_INFINITY), f64::NEG_INFINITY);
    assert!(gauge(f64::NAN).is_nan());
}

#[test]
fn a_metrics_reply_says_whether_it_was_cut() {
    let cut = ServerMetricsReply {
        samples: Vec::new(),
        total: 9,
        truncated: true,
    };
    assert_wire(&cut, &[0x83, 0, 0x90, 1, 9, 2, 0xc3]);
}

/// A newer server may add members to the three replies and to their rows. They
/// are skipped with all that is in them, and not written back.
#[test]
fn an_unknown_member_of_a_reply_is_skipped() {
    let read = |bytes: &[u8]| -> DbResponse { wire_decode(bytes).expect("the reply is read") };
    // {35: {0: [{.., 7: {0: [nil]}}], .., 10: [nil]}}
    let row = [
        0x87, 0, 1, 2, 2, 3, 2, 4, 0xa1, b't', 5, 0xa1, b'm', 6, 0xc3, 7, 0x81, 0, 0x91, 0xc0,
    ];
    let head = [0x81, 35, 0x88, 0, 0x91];
    let tail = [3, 0, 4, 0xc2, 6, 0, 7, 0, 8, 0, 9, 0xc2, 10, 0x91, 0xc0];
    let DbResponse::ReadLog(reply) = read(&[&head[..], &row, &tail].concat()) else {
        panic!("not the reply of read_log");
    };
    let known = ReadLogReply {
        records: vec![line()],
        ..Default::default()
    };
    assert_eq!(reply, known);
    let written = wire_encode(&DbResponse::ReadLog(reply)).unwrap();
    assert_eq!(written, wire_encode(&DbResponse::ReadLog(known)).unwrap());

    let audit = [
        0x81, 36, 0x87, 0, 0x90, 2, 0, 3, 0, 4, 0x90, 5, 0x90, 6, 0, 7, 0xc0,
    ];
    let DbResponse::ReadAudit(reply) = read(&audit) else {
        panic!("not the reply of read_audit");
    };
    assert_eq!(reply, ReadAuditReply::default());

    let metrics = [0x81, 37, 0x84, 0, 0x90, 1, 0, 2, 0xc2, 3, 0xc0];
    let DbResponse::ServerMetrics(reply) = read(&metrics) else {
        panic!("not the reply of server_metrics");
    };
    assert_eq!(reply, ServerMetricsReply::default());
}

#[test]
fn a_corrupt_reply_is_refused() {
    // Without `lost`; with `lost` twice; with a text for it; without
    // `truncated`.
    assert_refused::<DbResponse>(&[0x81, 35, 0x86, 0, 0x90, 4, 0xc2, 6, 0, 7, 0, 8, 0, 9, 0xc2]);
    assert_refused::<DbResponse>(&[
        0x81, 35, 0x88, 0, 0x90, 3, 0, 3, 0, 4, 0xc2, 6, 0, 7, 0, 8, 0, 9, 0xc2,
    ]);
    assert_refused::<DbResponse>(&[
        0x81, 35, 0x87, 0, 0x90, 3, 0xa1, b'0', 4, 0xc2, 6, 0, 7, 0, 8, 0, 9, 0xc2,
    ]);
    assert_refused::<DbResponse>(&[0x81, 35, 0x86, 0, 0x90, 3, 0, 4, 0xc2, 6, 0, 7, 0, 8, 0]);
}
