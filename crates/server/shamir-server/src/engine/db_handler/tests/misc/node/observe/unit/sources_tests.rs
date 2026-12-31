//! Which file counts as the log of the server.

use std::fs;

use shamir_server_security::ops::LogFileSource;

use super::written_log_file;
use crate::config::LoggingConfig;

/// The file is there and can be read, but the logger of this process does not
/// write it, as after a start that fell back to stdout: its lines are old.
#[test]
fn a_file_that_the_logger_did_not_open_is_no_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.log");
    fs::write(&path, "2026-01-01T00:00:00Z  INFO api: old\n").expect("history");
    let logging = LoggingConfig {
        file: Some(path.display().to_string()),
        ..LoggingConfig::default()
    };
    assert!(LogFileSource::resolve(&logging).is_ok());
    assert!(
        crate::logging::log_file().is_none(),
        "nothing starts a logger"
    );
    assert!(written_log_file(&logging).is_none());
}
