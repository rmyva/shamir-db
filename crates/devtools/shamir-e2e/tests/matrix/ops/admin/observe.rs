//! The server log, the audit log and the metrics through the Rust client,
//! against a live server without its HTTP endpoint.

use std::fmt::Debug;
use std::path::Path;

use shamir_client::builder::ddl::res;
use shamir_client::{Client, ClientError};
use shamir_query_types::admin::observe::{
    LogLevel, LogSource, MetricValue, ReadAuditReq, ReadLogReply, ReadLogReq, ServerMetricsReq,
};
use shamir_server_security::config::LoggingConfig;
use shamir_server_security::logging::{boot_logging, SinkMode};
use shamir_server_security::ops::{global_log_ring, LogLevel as Level};
use shamir_types::access::principal64;
use zeroize::Zeroizing;

use crate::common::{boot_with, create_db_and_items, options, Matrix, USERNAME};

const DB: &str = "observed";
const TARGET: &str = "e2e-observe";
const PASSWORD: &str = "a long ordinary pass phrase";
const FILE: &str = "2026-01-01T00:00:00Z  INFO node: first\n\
                    2026-01-01T00:00:01Z ERROR node: second\n";

async fn start(data: &Path, log: &Path) -> (Matrix, Client) {
    let matrix = boot_with(|config| {
        config.data_dir = data.to_path_buf();
        config.logging.file = Some(log.display().to_string());
        assert!(config.observability.addr.is_empty(), "no HTTP endpoint");
    })
    .await;
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    (matrix, admin)
}

/// The metrics were collected, and their collection has stopped in order.
async fn stop(matrix: Matrix, admin: Client) {
    admin.close().await;
    let Matrix { handle, .. } = matrix;
    let report = handle.shutdown().await;
    assert!(report.is_clean(), "{report:?}");
}

fn messages(reply: &ReadLogReply) -> Vec<&str> {
    let lines = reply.records.iter();
    lines.map(|line| line.message.as_str()).collect()
}

fn assert_denied<T: Debug>(result: Result<T, ClientError>) {
    assert!(
        matches!(&result, Err(ClientError::Db { code, .. }) if code == "permission_denied"),
        "{result:?}"
    );
}

/// The account that owns the database still asks about its data only.
async fn the_owner_of_a_database_is_denied(matrix: &Matrix, admin: &Client) {
    create_db_and_items(admin, DB).await;
    let id = admin
        .create_scram_user("owner", Zeroizing::new(PASSWORD.to_string()), Vec::new())
        .await
        .expect("create user");
    let principal = principal64(id.try_into().expect("16-byte user id"));
    admin
        .chown(DB, res::database(DB), principal)
        .await
        .expect("hand over the database");
    let mut login = options(matrix.tcp);
    login.username = "owner".into();
    login.password = Zeroizing::new(PASSWORD.as_bytes().to_vec());
    let owner = Client::connect(login).await.expect("owner login");
    for source in [None, Some(LogSource::File)] {
        let request = ReadLogReq {
            source,
            ..Default::default()
        };
        assert_denied(owner.read_log(DB, request).await);
    }
    assert_denied(owner.read_audit(DB, ReadAuditReq::default()).await);
    let metrics = owner.server_metrics(DB, ServerMetricsReq::default());
    assert_denied(metrics.await);
    owner.close().await;
}

async fn the_log_is_read(admin: &Client) {
    // The logger of this process is silent, so the test writes the lines.
    let ring = global_log_ring();
    let of_the_test = |continuation| ReadLogReq {
        target_prefix: Some(TARGET.into()),
        continuation,
        ..Default::default()
    };
    ring.push(1, Level::Info, TARGET, "one");
    ring.push(2, Level::Warn, TARGET, "two");
    let first = admin
        .read_log("default", of_the_test(None))
        .await
        .expect("the newest lines");
    assert_eq!(messages(&first), ["two", "one"]);
    assert!(!first.truncated);
    ring.push(3, Level::Info, TARGET, "three");
    let second = admin
        .read_log("default", of_the_test(first.continuation))
        .await
        .expect("the lines since");
    assert_eq!(messages(&second), ["three"]);
    assert_eq!((second.lost, second.restarted), (0, false));

    let of_the_file = |continuation| ReadLogReq {
        source: Some(LogSource::File),
        limit: Some(1),
        continuation,
        ..Default::default()
    };
    let newest = admin
        .read_log("default", of_the_file(None))
        .await
        .expect("the end of the file");
    assert_eq!(messages(&newest), ["second"]);
    assert_eq!(newest.records[0].level, LogLevel::Error);
    let oldest = admin
        .read_log("default", of_the_file(newest.continuation))
        .await
        .expect("the rest of the file");
    assert_eq!(messages(&oldest), ["first"]);
    assert_eq!(oldest.continuation, None);
}

/// They are live: the request that asks and its connection are in them.
async fn the_metrics_are_read(admin: &Client) {
    for (name, expected) in [
        ("shamir_active_requests", 1.0),
        ("shamir_connections_active", 1.0),
    ] {
        let request = ServerMetricsReq {
            name_prefix: Some(name.into()),
            limit: None,
        };
        let reply = admin
            .server_metrics("default", request)
            .await
            .expect("metrics");
        assert_eq!((reply.total, reply.truncated), (1, false), "{name}");
        assert_eq!(reply.samples[0].name, name);
        assert_eq!(reply.samples[0].value, Some(MetricValue::Gauge(expected)));
    }
}

/// A stopped server has its whole audit log in the files, so the second start
/// reads what the first one did.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_superuser_reads_the_log_the_audit_log_and_the_metrics() {
    let data = tempfile::tempdir().expect("data directory");
    let logs = tempfile::tempdir().expect("log directory");
    let log = logs.path().join("server.log");
    std::fs::write(&log, FILE).expect("a log file");
    // The server reads the file that its logger has opened, as the start of the
    // binary does it. This one adds nothing to it.
    let logging = LoggingConfig {
        level: "off".into(),
        file: Some(log.display().to_string()),
        ..Default::default()
    };
    let _logger = boot_logging(&logging, data.path(), SinkMode::Config).expect("the logger");

    let (matrix, admin) = start(data.path(), &log).await;
    the_metrics_are_read(&admin).await;
    the_log_is_read(&admin).await;
    the_owner_of_a_database_is_denied(&matrix, &admin).await;
    let of_the_admin = ReadAuditReq {
        user: Some(USERNAME.into()),
        ..Default::default()
    };
    let given_out = admin
        .read_audit("default", of_the_admin)
        .await
        .expect("audit records")
        .records
        .len();
    stop(matrix, admin).await;

    let (matrix, admin) = start(data.path(), &log).await;
    let reads = ReadAuditReq {
        event: Some("read_audit".into()),
        ..Default::default()
    };
    let reads = admin
        .read_audit("default", reads)
        .await
        .expect("the event of the first start");
    let [read] = reads.records.as_slice() else {
        panic!("one read was allowed: {reads:?}");
    };
    assert_eq!((read.user.as_str(), read.result.as_str()), (USERNAME, "ok"));
    // {"user": "admin", "continued": false, "records": N}
    let count = u8::try_from(given_out).expect("at most 100 records");
    let details = b"\x83\xa4user\xa5admin\xa9continued\xc2\xa7records";
    assert_eq!(read.details, [&details[..], &[count]].concat());

    // Record by record to the beginning; the reads themselves do not get in.
    let mut numbers: Vec<u64> = Vec::new();
    let mut continuation = None;
    loop {
        let request = ReadAuditReq {
            limit: Some(1),
            continuation,
            ..Default::default()
        };
        let page = admin.read_audit("default", request).await.expect("a page");
        assert_eq!((page.damaged_lines, page.unreadable_files.len()), (0, 0));
        numbers.extend(page.records.iter().map(|record| record.seq));
        continuation = page.continuation;
        if continuation.is_none() {
            break;
        }
    }
    let expected: Vec<u64> = (1..=numbers[0]).rev().collect();
    assert_eq!(numbers, expected);
    assert!(numbers[0] >= read.seq);
    stop(matrix, admin).await;
}
