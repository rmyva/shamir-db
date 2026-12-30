//! Numeric wire round-trip and rejection oracles for the observation DTOs.

use serde::de::DeserializeOwned;

use crate::admin::observe::{
    AuditRecord, LogLevel, LogRecord, MetricBucket, MetricKind, MetricLabel, MetricSample,
    ReadAuditReply, ReadAuditReq, ReadLogReply, ReadLogReq, ReadLogSource, ServerMetricsReply,
    ServerMetricsReq,
};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn assert_numeric<T>(value: &T, golden: &[u8])
where
    T: serde::Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(wire_encode(value).unwrap(), golden);
    assert_eq!(wire_decode::<T>(golden).unwrap(), *value);
    assert_eq!(
        wire_decode::<T>(&wire_encode(value).unwrap()).unwrap(),
        *value
    );
}

fn assert_named_refused<T: DeserializeOwned>(named: &[u8]) {
    assert!(matches!(
        wire_decode::<T>(named),
        Err(StrictIdsError::InvalidIdentifier)
    ));
}

#[test]
fn log_dtos_and_unit_enum_ids_are_numeric() {
    assert_numeric(&LogLevel::Trace, &[0x00]);
    assert_numeric(&LogLevel::Error, &[0x04]);
    assert_numeric(&ReadLogSource::Ring, &[0x00]);
    assert_numeric(&ReadLogSource::File, &[0x01]);

    let record = LogRecord {
        seq: 1,
        timestamp_ns: 2,
        level: LogLevel::Info,
        target: "t".into(),
        message: "m".into(),
    };
    assert_numeric(
        &record,
        &[
            0x85, 0x00, 0x01, 0x01, 0x02, 0x02, 0x02, 0x03, 0xa1, b't', 0x04, 0xa1, b'm',
        ],
    );

    let request = ReadLogReq {
        source: Some(ReadLogSource::File),
        min_level: Some(LogLevel::Warn),
        target_prefix: Some("t".into()),
        substring: Some("m".into()),
        from_ns: Some(1),
        to_ns: Some(2),
        limit: Some(10),
        continuation: Some("x".into()),
    };
    assert_numeric(
        &request,
        &[
            0x88, 0x00, 0x01, 0x01, 0x03, 0x02, 0xa1, b't', 0x03, 0xa1, b'm', 0x04, 0x01, 0x05,
            0x02, 0x06, 0x0a, 0x07, 0xa1, b'x',
        ],
    );
    let sparse = ReadLogReq {
        source: None,
        min_level: None,
        target_prefix: None,
        substring: None,
        from_ns: None,
        to_ns: None,
        limit: None,
        continuation: None,
    };
    assert_numeric(&sparse, &[0x80]);

    let reply = ReadLogReply {
        entries: vec![record],
        continuation: None,
        dropped: true,
    };
    assert_numeric(
        &reply,
        &[
            0x82, 0x00, 0x91, 0x85, 0x00, 0x01, 0x01, 0x02, 0x02, 0x02, 0x03, 0xa1, b't', 0x04,
            0xa1, b'm', 0x02, 0xc3,
        ],
    );
    assert_named_refused::<ReadLogReq>(&[0x81, 0xa5, b'l', b'i', b'm', b'i', b't', 0x0a]);
    assert!(matches!(
        wire_decode::<ReadLogReq>(&[0x81, 0x08, 0x01]),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn audit_dtos_are_numeric_and_keep_optional_fields_at_declaration_slots() {
    let request = ReadAuditReq {
        from_ns: Some(1),
        to_ns: Some(2),
        user: Some("alice".into()),
        event: Some("login".into()),
        result: Some("allowed".into()),
        limit: Some(10),
        continuation: Some("x".into()),
    };
    assert_numeric(
        &request,
        &[
            0x87, 0x00, 0x01, 0x01, 0x02, 0x02, 0xa5, b'a', b'l', b'i', b'c', b'e', 0x03, 0xa5,
            b'l', b'o', b'g', b'i', b'n', 0x04, 0xa7, b'a', b'l', b'l', b'o', b'w', b'e', b'd',
            0x05, 0x0a, 0x06, 0xa1, b'x',
        ],
    );
    let sparse = ReadAuditReq {
        from_ns: None,
        to_ns: None,
        user: None,
        event: None,
        result: Some("r".into()),
        limit: None,
        continuation: Some("x".into()),
    };
    assert_numeric(&sparse, &[0x82, 0x04, 0xa1, b'r', 0x06, 0xa1, b'x']);

    let record = AuditRecord {
        timestamp_ns: 1,
        user: Some("alice".into()),
        event: "login".into(),
        result: "allowed".into(),
    };
    assert_numeric(
        &record,
        &[
            0x84, 0x00, 0x01, 0x01, 0xa5, b'a', b'l', b'i', b'c', b'e', 0x02, 0xa5, b'l', b'o',
            b'g', b'i', b'n', 0x03, 0xa7, b'a', b'l', b'l', b'o', b'w', b'e', b'd',
        ],
    );
    let reply = ReadAuditReply {
        records: vec![record],
        continuation: Some("x".into()),
        unreadable_files: vec!["f".into()],
    };
    assert_numeric(
        &reply,
        &[
            0x83, 0x00, 0x91, 0x84, 0x00, 0x01, 0x01, 0xa5, b'a', b'l', b'i', b'c', b'e', 0x02,
            0xa5, b'l', b'o', b'g', b'i', b'n', 0x03, 0xa7, b'a', b'l', b'l', b'o', b'w', b'e',
            b'd', 0x01, 0xa1, b'x', 0x02, 0x91, 0xa1, b'f',
        ],
    );
    assert_named_refused::<ReadAuditReq>(&[
        0x81, 0xa6, b'f', b'r', b'o', b'm', b'_', b'n', b's', 0x01,
    ]);
}

#[test]
fn metric_dtos_and_enum_ids_are_numeric() {
    assert_numeric(&MetricKind::Counter, &[0x00]);
    assert_numeric(&MetricKind::Untyped, &[0x04]);

    let label = MetricLabel {
        name: "n".into(),
        value: "v".into(),
    };
    assert_numeric(&label, &[0x82, 0x00, 0xa1, b'n', 0x01, 0xa1, b'v']);

    let bucket = MetricBucket {
        upper_bound: Some(1.0),
        cumulative_count: 2,
    };
    assert_numeric(
        &bucket,
        &[
            0x82, 0x00, 0xcb, 0x3f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02,
        ],
    );
    let infinite_bucket = MetricBucket {
        upper_bound: None,
        cumulative_count: 2,
    };
    assert_numeric(&infinite_bucket, &[0x81, 0x01, 0x02]);

    let sample = MetricSample {
        name: "m".into(),
        labels: vec![label],
        value: 1.5,
        kind: MetricKind::Gauge,
        histogram_buckets: Vec::new(),
    };
    assert_numeric(
        &sample,
        &[
            0x84, 0x00, 0xa1, b'm', 0x01, 0x91, 0x82, 0x00, 0xa1, b'n', 0x01, 0xa1, b'v', 0x02,
            0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x01,
        ],
    );

    let request = ServerMetricsReq {
        name_prefix: Some("m".into()),
        limit: Some(10),
    };
    assert_numeric(&request, &[0x82, 0x00, 0xa1, b'm', 0x01, 0x0a]);
    let reply = ServerMetricsReply {
        samples: vec![sample],
        truncated: false,
    };
    assert_numeric(
        &reply,
        &[
            0x82, 0x00, 0x91, 0x85, 0x00, 0xa1, b'm', 0x01, 0x91, 0x82, 0x00, 0xa1, b'n', 0x01,
            0xa1, b'v', 0x02, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x01,
            0x01, 0xc2,
        ],
    );
}
