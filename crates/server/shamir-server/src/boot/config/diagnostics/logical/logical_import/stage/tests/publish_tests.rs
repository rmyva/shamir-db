use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio_util::sync::CancellationToken;

use crate::boot::config::diagnostics::logical_import::stage::dir::ImportStage;
use crate::boot::config::diagnostics::logical_import::LogicalImportError;

#[tokio::test]
async fn destination_appearing_after_prepare_is_never_replaced() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let stage = ImportStage::prepare(&target).expect("prepare stage");
    let stage_path = stage.path().to_path_buf();
    std::fs::write(stage_path.join("payload"), b"stage").expect("stage payload");
    std::fs::create_dir(&target).expect("destination appears after prepare");
    let error = stage
        .publish(&target, &CancellationToken::new())
        .await
        .expect_err("existing destination refuses atomic publication");

    assert!(matches!(error, LogicalImportError::Publish(_)));
    assert!(target.is_dir(), "existing empty target remains present");
    assert!(
        sidecar_path(&stage_path).is_file(),
        "failed publication leaves the stage ownership sidecar intact"
    );
    assert!(
        stage_path.join("payload").is_file(),
        "stage remains unpublished"
    );
    std::fs::remove_dir_all(&stage_path).expect("remove refused stage");
    remove_sidecar(&stage_path).expect("remove refused stage sidecar");
}

/// The ownership sidecar of a stage is the stage path plus `.owner`.
fn sidecar_path(stage_path: &std::path::Path) -> std::path::PathBuf {
    let mut sidecar = stage_path.as_os_str().to_os_string();
    sidecar.push(".owner");
    std::path::PathBuf::from(sidecar)
}

fn remove_sidecar(stage_path: &std::path::Path) -> std::io::Result<()> {
    std::fs::remove_file(sidecar_path(stage_path))
}

#[tokio::test]
async fn refused_publish_does_not_sync_parent() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    std::fs::create_dir(&target).expect("occupied target");
    std::fs::write(target.join("existing"), b"keep").expect("target content");
    let stage = ImportStage::prepare(&target).expect("prepare stage");
    let stage_path = stage.path().to_path_buf();
    let sync_called = AtomicBool::new(false);

    let error = stage
        .publish_with_parent_sync(&target, &CancellationToken::new(), |_| {
            sync_called.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
        .expect_err("occupied target refuses rename");

    assert!(matches!(error, LogicalImportError::Publish(_)));
    assert!(!sync_called.load(Ordering::SeqCst));
    assert!(sidecar_path(&stage_path).is_file());
    assert_eq!(
        std::fs::read(target.join("existing")).expect("existing file"),
        b"keep"
    );
    std::fs::remove_dir_all(&stage_path).expect("remove refused stage");
    remove_sidecar(&stage_path).expect("remove refused stage sidecar");
}

#[tokio::test]
async fn matching_retry_sync_failure_can_be_retried_successfully() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let stage = ImportStage::prepare(&target).expect("prepare stage");
    let stage_path = stage.path().to_path_buf();
    std::fs::write(stage_path.join("payload"), b"published").expect("stage payload");
    let sync_called = AtomicBool::new(false);

    let error = stage
        .publish_with_parent_sync(&target, &CancellationToken::new(), |actual_target| {
            assert_eq!(actual_target, target);
            assert!(!stage_path.exists(), "rename precedes parent sync");
            assert!(
                sidecar_path(&stage_path).is_file(),
                "ownership sidecar persists through the rename"
            );
            assert_eq!(
                std::fs::read(target.join("payload")).expect("published payload"),
                b"published"
            );
            sync_called.store(true, Ordering::SeqCst);
            Err(io::Error::other("injected first sync failure"))
        })
        .await
        .expect_err("failed post-rename sync must report non-durable publication");
    assert!(matches!(
        error,
        LogicalImportError::PublishedButNotDurable { .. }
    ));
    assert!(error.to_string().contains("target retained"));
    assert!(sync_called.load(Ordering::SeqCst));
    assert!(target.is_dir(), "the publication remains present");
    assert_eq!(
        std::fs::read(target.join("payload")).expect("retained payload"),
        b"published"
    );
    assert!(
        !sidecar_path(&stage_path).exists(),
        "ownership sidecar removal is attempted even when the parent sync fails"
    );

    ImportStage::sync_existing_target_with_parent_sync(&target, |_| Ok(()))
        .expect("matching retry succeeds after parent sync");
}

#[tokio::test]
async fn publish_syncs_parent_after_rename_before_success() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let stage = ImportStage::prepare(&target).expect("prepare stage");
    let stage_path = stage.path().to_path_buf();
    std::fs::write(stage_path.join("payload"), b"published").expect("stage payload");
    let synced = AtomicBool::new(false);

    stage
        .publish_with_parent_sync(&target, &CancellationToken::new(), |actual_target| {
            assert_eq!(actual_target, target);
            assert!(!stage_path.exists(), "rename precedes parent sync");
            assert!(
                sidecar_path(&stage_path).is_file(),
                "ownership sidecar persists through the rename"
            );
            assert_eq!(
                std::fs::read(target.join("payload")).expect("published payload"),
                b"published"
            );
            synced.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
        .expect("publish succeeds after parent sync");

    assert!(synced.load(Ordering::SeqCst), "sync precedes success");
    assert!(target.is_dir());
    assert!(
        !sidecar_path(&stage_path).exists(),
        "ownership sidecar is removed after the publish completes"
    );
}

#[tokio::test]
async fn failed_parent_sync_returns_typed_error_and_retains_publication() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let stage = ImportStage::prepare(&target).expect("prepare stage");
    let stage_path = stage.path().to_path_buf();
    std::fs::write(stage_path.join("payload"), b"published").expect("stage payload");

    let error = stage
        .publish_with_parent_sync(&target, &CancellationToken::new(), |actual_target| {
            assert_eq!(actual_target, target);
            assert!(!stage_path.exists(), "rename precedes parent sync");
            assert!(
                sidecar_path(&stage_path).is_file(),
                "ownership sidecar persists through the rename"
            );
            Err(io::Error::other("injected parent sync failure"))
        })
        .await
        .expect_err("failed parent sync is not success");

    assert!(matches!(
        error,
        LogicalImportError::PublishedButNotDurable { .. }
    ));
    assert!(error.to_string().contains("published target"));
    assert!(error.to_string().contains("target retained"));
    assert_eq!(
        std::fs::read(target.join("payload")).expect("retained payload"),
        b"published"
    );
    assert!(!sidecar_path(&stage_path).exists());
    assert!(
        !stage_path.exists(),
        "there is no second rename or leftover stage"
    );
}
