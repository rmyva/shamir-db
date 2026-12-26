//! #2639: aborting the DDL caller mid-step must not split the operation.
//! The guards move into the awaited writer task, so the detached writer
//! finishes as one unit, reads fail closed in the window and the final
//! state survives a real restart.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

use super::super::support::{
    create_echo, echo_params, echo_result, echo_variant_wasm, echo_wasm, open_fjall, restart,
    stored_row,
};
use crate::shamir_db::shamir_db::core::FunctionDdlHookPoint;
use crate::shamir_db::ShamirDb;
use crate::DbError;

fn install_pause(db: &ShamirDb, target: FunctionDdlHookPoint) -> (Arc<Notify>, Arc<Notify>) {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let hook_entered = Arc::clone(&entered);
    let hook_release = Arc::clone(&release);
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_fired = Arc::clone(&fired);
    assert!(db
        .function_ddl_hook
        .set(Box::new(move |point| {
            let entered = Arc::clone(&hook_entered);
            let release = Arc::clone(&hook_release);
            let target = target.clone();
            let fired = Arc::clone(&hook_fired);
            Box::pin(async move {
                if point == target && !fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    entered.notify_one();
                    release.notified().await;
                }
            })
        }))
        .is_ok());
    (entered, release)
}

async fn wait_for_pause(entered: &Notify) {
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("operation reached its deterministic pause point");
}

async fn abort_and_assert_cancelled<R>(caller: tokio::task::JoinHandle<R>) {
    caller.abort();
    assert!(
        matches!(caller.await, Err(error) if error.is_cancelled()),
        "caller must have been cancelled mid-step"
    );
}

/// While the detached writer is paused it still owns the DDL guard.
fn assert_lock_still_held(db: &ShamirDb, name: &str) {
    assert!(
        db.function_ddl_locks.is_active(name),
        "guard for {name} must stay held by the writer task after caller abort"
    );
}

/// Deterministic completion signal: the writer released its guards.
async fn wait_writer_finished(db: &ShamirDb, name: &str) {
    drop(db.function_ddl_locks.lock(name).await);
}

fn artifact_id(row: &shamir_types::types::value::QueryValue) -> String {
    row.get("artifact_id")
        .and_then(|value| value.as_str())
        .expect("row artifact id")
        .to_string()
}

fn binding_id(db: &ShamirDb, name: &str) -> Option<String> {
    db.functions()
        .capture(name)
        .map(|binding| binding.artifact_id().expect("binding id").to_string())
}

async fn assert_invokes(db: &ShamirDb, name: &str) {
    let params = echo_params();
    let out = db
        .invoke_function(name, params.clone())
        .await
        .expect("invoke");
    assert_eq!(out, echo_result(&params));
}

#[tokio::test]
async fn aborted_create_caller_lets_detached_writer_finish_and_restart_sees_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("system.redb");
    let db = open_fjall(&path).await;
    let (entered, release) = install_pause(
        &db,
        FunctionDdlHookPoint::ReplaceAfterRowSaveBeforeRegistryWrite,
    );

    let writer_db = db.clone();
    let caller = tokio::spawn(async move {
        writer_db
            .create_function_from_wasm("aborted_create", &echo_wasm(), false)
            .await
    });
    wait_for_pause(&entered).await;
    abort_and_assert_cancelled(caller).await;

    // Mid-step window: the catalogue row exists, the registry does not yet,
    // reads fail closed and the writer still owns the DDL guard.
    let row = stored_row(&db, "aborted_create").await;
    let saved_id = artifact_id(&row);
    assert!(binding_id(&db, "aborted_create").is_none());
    assert!(matches!(
        db.describe_function("aborted_create").await,
        Err(DbError::NotFound(_))
    ));
    assert!(db
        .invoke_function("aborted_create", echo_params())
        .await
        .is_err());
    assert_lock_still_held(&db, "aborted_create");

    release.notify_one();
    wait_writer_finished(&db, "aborted_create").await;

    // The detached writer completed the whole create as one unit.
    let row = stored_row(&db, "aborted_create").await;
    assert_eq!(artifact_id(&row), saved_id);
    assert_eq!(
        binding_id(&db, "aborted_create").as_deref(),
        Some(saved_id.as_str())
    );
    db.describe_function("aborted_create")
        .await
        .expect("describe");
    assert_invokes(&db, "aborted_create").await;

    let db = restart(db, &path).await;
    let row = stored_row(&db, "aborted_create").await;
    assert_eq!(artifact_id(&row), saved_id);
    assert_eq!(
        binding_id(&db, "aborted_create").as_deref(),
        Some(saved_id.as_str())
    );
    db.describe_function("aborted_create")
        .await
        .expect("describe");
    assert_invokes(&db, "aborted_create").await;
}

#[tokio::test]
async fn aborted_replace_caller_lets_detached_writer_finish_and_restart_sees_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("system.redb");
    let db = open_fjall(&path).await;
    create_echo(&db, "aborted_replace").await;
    let old_binding = binding_id(&db, "aborted_replace").expect("initial binding");
    let (entered, release) = install_pause(
        &db,
        FunctionDdlHookPoint::ReplaceAfterRowSaveBeforeRegistryWrite,
    );

    let writer_db = db.clone();
    let caller = tokio::spawn(async move {
        writer_db
            .create_function_from_wasm("aborted_replace", &echo_variant_wasm(), true)
            .await
    });
    wait_for_pause(&entered).await;
    abort_and_assert_cancelled(caller).await;

    // Mid-step window: the catalogue row is already the replacement while
    // the live binding is still the original artifact. The mismatching read
    // MUST refuse, and the writer still owns the DDL guard.
    let row = stored_row(&db, "aborted_replace").await;
    let saved_id = artifact_id(&row);
    assert_ne!(saved_id, old_binding);
    assert_eq!(
        binding_id(&db, "aborted_replace").as_deref(),
        Some(old_binding.as_str())
    );
    assert!(db
        .invoke_function("aborted_replace", echo_params())
        .await
        .is_err());
    assert_lock_still_held(&db, "aborted_replace");

    release.notify_one();
    wait_writer_finished(&db, "aborted_replace").await;

    let row = stored_row(&db, "aborted_replace").await;
    assert_eq!(artifact_id(&row), saved_id);
    assert_eq!(
        binding_id(&db, "aborted_replace").as_deref(),
        Some(saved_id.as_str())
    );
    db.describe_function("aborted_replace")
        .await
        .expect("describe");
    assert_invokes(&db, "aborted_replace").await;

    let db = restart(db, &path).await;
    let row = stored_row(&db, "aborted_replace").await;
    assert_eq!(artifact_id(&row), saved_id);
    assert_eq!(
        binding_id(&db, "aborted_replace").as_deref(),
        Some(saved_id.as_str())
    );
    assert_invokes(&db, "aborted_replace").await;
}

#[tokio::test]
async fn aborted_rename_before_writes_leaves_source_row_present() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("system.redb");
    let db = open_fjall(&path).await;
    create_echo(&db, "aborted_from").await;
    let original_row = stored_row(&db, "aborted_from").await;
    let (entered, _release) =
        install_pause(&db, FunctionDdlHookPoint::RenameAfterRowReadBeforeWrite);

    let writer_db = db.clone();
    let caller = tokio::spawn(async move {
        writer_db
            .rename_function("aborted_from", "aborted_to")
            .await
    });
    wait_for_pause(&entered).await;
    abort_and_assert_cancelled(caller).await;

    // The pause sits in the caller before any write: aborting leaves the
    // source row present, the target row absent and no writer task behind.
    assert_eq!(stored_row(&db, "aborted_from").await, original_row);
    assert!(db
        .system_store()
        .load_function("aborted_to")
        .await
        .expect("load target")
        .is_none());
    assert!(db.functions().capture("aborted_from").is_some());
    assert!(db.functions().capture("aborted_to").is_none());
    assert!(!db.function_ddl_locks.is_active("aborted_from"));
    assert!(!db.function_ddl_locks.is_active("aborted_to"));
}

#[tokio::test]
async fn aborted_rename_between_writes_finishes_via_detached_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("system.redb");
    let db = open_fjall(&path).await;
    create_echo(&db, "aborted_from").await;
    let original_row = stored_row(&db, "aborted_from").await;
    let original_id = artifact_id(&original_row);
    let original_binding = db
        .functions()
        .capture("aborted_from")
        .expect("source binding");
    // The new hook pauses between the two rename catalogue writes.
    let (entered, release) = install_pause(
        &db,
        FunctionDdlHookPoint::RenameAfterDestinationWriteBeforeSourceRemoval,
    );

    let writer_db = db.clone();
    let caller = tokio::spawn(async move {
        writer_db
            .rename_function("aborted_from", "aborted_to")
            .await
    });
    wait_for_pause(&entered).await;
    abort_and_assert_cancelled(caller).await;

    // Mid-step window: both catalogue rows exist while the registry and
    // metadata still bind the source name. A describe of the (not yet
    // bound) target fails closed, both guards stay held.
    let destination = stored_row(&db, "aborted_to").await;
    assert_eq!(artifact_id(&destination), original_id);
    assert_eq!(stored_row(&db, "aborted_from").await, original_row);
    assert!(db.functions().capture("aborted_from").is_some());
    assert!(db.functions().capture("aborted_to").is_none());
    assert!(matches!(
        db.describe_function("aborted_to").await,
        Err(DbError::NotFound(_))
    ));
    assert_lock_still_held(&db, "aborted_from");
    assert_lock_still_held(&db, "aborted_to");

    release.notify_one();
    wait_writer_finished(&db, "aborted_to").await;

    // The detached writer completed the rename — compensation included —
    // as one unit.
    let moved = stored_row(&db, "aborted_to").await;
    assert_eq!(artifact_id(&moved), original_id);
    assert!(db
        .system_store()
        .load_function("aborted_from")
        .await
        .expect("load source")
        .is_none());
    assert!(db.functions().capture("aborted_from").is_none());
    let renamed = db
        .functions()
        .capture("aborted_to")
        .expect("renamed binding");
    assert!(renamed.same_as(&original_binding));
    db.describe_function("aborted_to").await.expect("describe");
    assert_invokes(&db, "aborted_to").await;

    // The completed rename refuses a replay onto the same target.
    let replay = db.rename_function("aborted_from", "aborted_to").await;
    assert!(
        replay.is_err(),
        "renaming the removed source must be refused"
    );
    let recreate = db
        .create_function_from_wasm("aborted_to", &echo_wasm(), false)
        .await;
    assert!(
        recreate.is_err(),
        "creating over the target must be refused"
    );

    let db = restart(db, &path).await;
    let moved = stored_row(&db, "aborted_to").await;
    assert_eq!(artifact_id(&moved), original_id);
    assert!(db
        .system_store()
        .load_function("aborted_from")
        .await
        .expect("load source")
        .is_none());
    assert_eq!(
        binding_id(&db, "aborted_to").as_deref(),
        Some(original_id.as_str())
    );
    db.describe_function("aborted_to").await.expect("describe");
    assert_invokes(&db, "aborted_to").await;
}

#[tokio::test]
async fn aborted_rename_after_writes_finishes_via_detached_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("system.redb");
    let db = open_fjall(&path).await;
    create_echo(&db, "aborted_from").await;
    let original_row = stored_row(&db, "aborted_from").await;
    let original_id = artifact_id(&original_row);
    let (entered, release) = install_pause(
        &db,
        FunctionDdlHookPoint::RenameAfterCatalogueWritesBeforeRegistryRename,
    );

    let writer_db = db.clone();
    let caller = tokio::spawn(async move {
        writer_db
            .rename_function("aborted_from", "aborted_to")
            .await
    });
    wait_for_pause(&entered).await;
    abort_and_assert_cancelled(caller).await;

    // Mid-step window: both catalogue writes are done, the registry still
    // binds the source name, reads on both names fail closed, guards held.
    assert!(db
        .system_store()
        .load_function("aborted_from")
        .await
        .expect("load source")
        .is_none());
    assert!(stored_row(&db, "aborted_to")
        .await
        .get("artifact_id")
        .is_some());
    assert!(db.functions().capture("aborted_from").is_some());
    assert!(db.functions().capture("aborted_to").is_none());
    assert!(matches!(
        db.describe_function("aborted_from").await,
        Err(DbError::NotFound(_))
    ));
    assert!(matches!(
        db.describe_function("aborted_to").await,
        Err(DbError::NotFound(_))
    ));
    assert_lock_still_held(&db, "aborted_from");
    assert_lock_still_held(&db, "aborted_to");

    release.notify_one();
    wait_writer_finished(&db, "aborted_to").await;

    let moved = stored_row(&db, "aborted_to").await;
    assert_eq!(artifact_id(&moved), original_id);
    assert!(db.functions().capture("aborted_from").is_none());
    assert_eq!(
        binding_id(&db, "aborted_to").as_deref(),
        Some(original_id.as_str())
    );
    db.describe_function("aborted_to").await.expect("describe");
    assert_invokes(&db, "aborted_to").await;

    let db = restart(db, &path).await;
    assert_eq!(
        binding_id(&db, "aborted_to").as_deref(),
        Some(original_id.as_str())
    );
    assert_invokes(&db, "aborted_to").await;
}
