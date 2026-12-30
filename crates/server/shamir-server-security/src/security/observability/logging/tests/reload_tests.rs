use crate::config::LoggingConfig;
use crate::logging::{
    batched_file_writer, current_mask, init_for, log_file, lost_log_lines, reload, reopen,
    set_mask, set_namespace_level, BatchedSender, LogGuard, LogMask, SinkMode,
};
use crate::ops::{global_log_ring, LogFilter};
use serial_test::serial;
use std::io::Write;
use std::path::Path;
use tracing::level_filters::LevelFilter;
use tracing::Level;

/// Proves the lock-free live reload: `reload(&LoggingConfig)` applies a new
/// global log level via the `ArcSwap<LogMask>` without recreating the
/// subscriber or writer. The SIGHUP signal wiring itself is not
/// unit-testable (requires a running process + signal delivery).
#[test]
#[serial]
fn reload_applies_new_level() {
    // Start at INFO — DEBUG should be denied.
    set_mask(LogMask::new(LevelFilter::INFO));
    assert!(
        !current_mask().allows("x", &Level::DEBUG),
        "DEBUG must be denied at INFO level"
    );

    // Reload with "debug" — DEBUG should now be allowed.
    reload(&LoggingConfig {
        level: "debug".into(),
        ..Default::default()
    });
    assert!(
        current_mask().allows("x", &Level::DEBUG),
        "DEBUG must be allowed after reload to debug"
    );
    assert!(
        current_mask().allows("x", &Level::INFO),
        "INFO must still be allowed after reload to debug"
    );

    // Reload back to "warn" — INFO should be denied, WARN allowed.
    reload(&LoggingConfig {
        level: "warn".into(),
        ..Default::default()
    });
    assert!(
        !current_mask().allows("x", &Level::INFO),
        "INFO must be denied after reload to warn"
    );
    assert!(
        current_mask().allows("x", &Level::WARN),
        "WARN must be allowed after reload to warn"
    );
}

#[test]
#[serial]
fn foreign_libraries_stay_quiet_at_info() {
    reload(&LoggingConfig {
        level: "info".into(),
        ..Default::default()
    });
    let mask = current_mask();
    assert!(!mask.allows("wasmtime::runtime", &Level::INFO));
    assert!(mask.allows("wasmtime::runtime", &Level::WARN));
    assert!(mask.allows("shamir_server::launch", &Level::INFO));
}

/// Rotation: after the file is moved away, `reopen` writes to the path again.
#[test]
#[serial]
fn reopen_writes_to_the_configured_path_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let (mut sender, guard) = batched_file_writer(&path, 10).expect("writer");
    std::fs::rename(&path, dir.path().join("server.log.1")).expect("rotate");
    reopen();
    sender.write_all(b"after rotation\n").expect("send");
    drop(guard);
    let text = std::fs::read_to_string(&path).expect("reopened file");
    assert!(text.contains("after rotation"), "{text:?}");
}

#[test]
fn a_line_the_full_sink_drops_is_counted() {
    let (tx, _rx) = std::sync::mpsc::sync_channel(1);
    let mut sender = BatchedSender { tx };
    let before = lost_log_lines();

    sender.write_all(b"kept").expect("queued");
    sender.write_all(b"dropped").expect("never blocks");

    assert!(lost_log_lines() > before);
}

/// Installs the logging of the process, so each caller needs a process of its
/// own, which nextest gives to every test.
fn start_logging(file: Option<&Path>) -> LogGuard {
    let config = LoggingConfig {
        level: "info".into(),
        file: file.map(|path| path.to_str().expect("UTF-8 path").to_owned()),
        ..Default::default()
    };
    let guard = init_for(&config, SinkMode::Config);
    tracing::info!(target: "ops.init", "shown at info");
    tracing::debug!(target: "ops.init", "hidden at info");
    set_namespace_level("ops.init", LevelFilter::DEBUG);
    tracing::debug!(target: "ops.init", "shown at debug");
    guard
}

fn lines_of_the_ring() -> Vec<String> {
    let filter = LogFilter {
        target_prefix: Some("ops.init".into()),
        ..Default::default()
    };
    let page = global_log_ring().read(&filter, None, 16);
    page.records.into_iter().map(|line| line.message).collect()
}

#[test]
#[serial]
fn the_ring_gets_the_lines_of_the_log_file_through_the_same_mask() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    let guard = start_logging(Some(&path));
    assert!(matches!(guard, LogGuard::File(_)));
    assert_eq!(log_file(), Some(path.as_path()));
    assert_eq!(lines_of_the_ring(), ["shown at debug", "shown at info"]);
    drop(guard);
    let text = std::fs::read_to_string(&path).expect("log file");
    let messages: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once(" ops.init: "))
        .map(|(_, message)| message)
        .collect();
    assert_eq!(messages, ["shown at info", "shown at debug"]);
}

#[test]
#[serial]
fn the_ring_is_filled_when_the_log_goes_to_stdout() {
    let guard = start_logging(None);
    assert!(matches!(guard, LogGuard::Stdout(_)));
    assert_eq!(log_file(), None);
    assert_eq!(lines_of_the_ring(), ["shown at debug", "shown at info"]);
}

#[test]
#[serial]
fn the_ring_is_filled_when_the_log_file_does_not_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let guard = start_logging(Some(&dir.path().join("missing").join("server.log")));
    assert!(matches!(guard, LogGuard::Stdout(_)));
    assert_eq!(log_file(), None);
    assert_eq!(lines_of_the_ring(), ["shown at debug", "shown at info"]);
}
