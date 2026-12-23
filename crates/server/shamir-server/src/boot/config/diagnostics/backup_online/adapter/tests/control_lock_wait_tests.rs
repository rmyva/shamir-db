//! A run's wait for the control lock, after step A holds the data, ends on
//! cancel.

use std::sync::Arc;
use std::time::Duration;

use shamir_db::ShamirDb;
use tempfile::TempDir;
use tokio::runtime::Handle;

use crate::boot::config::diagnostics::backup_online::{EngineBackupPort, PortRunState};
use crate::sync::durability::backup::online::progress::CancelFlag;
use crate::sync::durability::backup::online::wal_capture::{OnlineBackupPort, PortError};

const BOUND: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_run_stops_waiting_for_the_control_lock() {
    let data = TempDir::new().unwrap();
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    let cancel = CancelFlag::default();
    let port = EngineBackupPort::new(
        Arc::clone(&db),
        data.path().to_path_buf(),
        Handle::current(),
        Arc::new(PortRunState::new()),
    )
    .with_cancel(cancel.clone());

    let control = db.lock_replication_control().await;
    let catalogue = tokio::task::spawn_blocking(move || port.catalogue().map(|_| ()));
    cancel.cancel();
    let answer = tokio::time::timeout(BOUND, catalogue)
        .await
        .expect("the wait ends on cancel")
        .expect("joined");

    assert!(
        matches!(answer, Err(PortError::ChangesRunning { .. })),
        "the control lock was never had"
    );
    drop(control);
}
