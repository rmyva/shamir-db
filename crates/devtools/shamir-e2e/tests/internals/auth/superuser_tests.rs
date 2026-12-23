//! The bootstrap path creates the first superuser only.

use tempfile::TempDir;

use super::support::{connect, launch, with_password, with_token};

const PASSWORD: &str = "correct horse battery staple";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_under_another_name_adds_no_second_superuser() {
    let temp = TempDir::new().expect("tempdir");
    launch(&temp, with_password("alice", PASSWORD))
        .await
        .shutdown()
        .await;

    // Without the original --bootstrap-user: no token, no `admin`.
    let handle = launch(&temp, with_token).await;
    assert!(!temp.path().join("bootstrap_token.txt").exists());
    let addr = handle.first_tls_exporter_addr().expect("bound");
    assert!(connect(addr, "admin", PASSWORD).await.is_err());
    handle.shutdown().await;

    let handle = launch(&temp, with_password("admin", PASSWORD)).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    assert!(connect(addr, "admin", PASSWORD).await.is_err());
    connect(addr, "alice", PASSWORD)
        .await
        .expect("the first superuser")
        .close()
        .await;
    handle.shutdown().await;
}
