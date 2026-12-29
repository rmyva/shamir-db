use std::sync::{Arc, Mutex};

use crate::boot::config::diagnostics::backup_online::progress_attribution::{
    catalogue_records_or_empty, full_error_chain,
};
use crate::sync::durability::backup::online::progress::BackupStage;
use crate::sync::durability::backup::online::protocol::{
    CleanupFailure, OnlineBackupError, OnlineBackupFailure,
};

#[test]
fn manual_error_chain_keeps_primary_and_cleanup_failure() {
    let error = OnlineBackupError::Failed {
        stage: BackupStage::Copying,
        source: OnlineBackupFailure::Io(std::io::Error::other("primary cause at /private/path")),
        cleanup: Some(CleanupFailure {
            kind: std::io::ErrorKind::PermissionDenied,
        }),
    };
    let rendered = full_error_chain(&error);
    assert!(rendered.contains("primary cause at /private/path"));
    assert!(rendered.contains("cleanup failed (PermissionDenied)"));
}

#[test]
fn manual_cancel_without_cleanup_keeps_typed_error() {
    let error = OnlineBackupError::Cancelled {
        stage: BackupStage::Copying,
        cleanup: None,
    };
    let rendered = full_error_chain(&error);
    assert!(rendered.contains("cancelled at stage Copying"));
    assert!(!rendered.contains("cleanup failed"));
}

#[test]
fn manual_cancel_with_cleanup_keeps_typed_cleanup_failure() {
    let error = OnlineBackupError::Cancelled {
        stage: BackupStage::Copying,
        cleanup: Some(CleanupFailure {
            kind: std::io::ErrorKind::PermissionDenied,
        }),
    };
    let rendered = full_error_chain(&error);
    assert!(rendered.contains("cancelled at stage Copying"));
    assert!(rendered.contains("cleanup failed (PermissionDenied)"));
}

#[test]
fn catalogue_records_helper_preserves_empty_success_and_warns_path_free_on_failure() {
    let output = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&output);
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(move || CapturedWriter(Arc::clone(&writer)))
        .finish();
    let (empty, failed) = tracing::subscriber::with_default(subscriber, || {
        (
            catalogue_records_or_empty::<u8, &str>(Ok(Vec::new())),
            catalogue_records_or_empty::<u8, &str>(Err("/private/catalogue/path")),
        )
    });
    assert!(empty.is_empty());
    assert!(failed.is_empty());
    let rendered = String::from_utf8(output.lock().unwrap().clone()).unwrap();
    assert!(rendered.contains("catalogue-read-failed"));
    assert!(!rendered.contains("/private/catalogue/path"));
}

#[derive(Clone)]
struct CapturedWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for CapturedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
