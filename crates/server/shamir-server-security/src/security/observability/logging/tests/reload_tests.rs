use crate::config::LoggingConfig;
use crate::logging::{
    batched_file_writer, current_mask, lost_log_lines, reload, reopen, set_mask, BatchedSender,
    LogMask,
};
use serial_test::serial;
use std::io::Write;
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
