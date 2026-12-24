//! Re-open helper shared by the hybrid-repo restart tests.
//!
//! Split out of the former `hybrid_repo_ddl_tests.rs` (layout cap); the
//! tests live in the sibling `*_tests.rs` files in this folder.

use crate::shamir_db::SystemStoreConfig;
use crate::wait_released::wait_released;
use crate::ShamirDb;

/// Reopens once the dropped instance has released its stores.
pub async fn reinit_with_retry(sys_path: std::path::PathBuf) -> ShamirDb {
    wait_released(&sys_path).await;
    ShamirDb::init(SystemStoreConfig::Fjall(sys_path))
        .await
        .expect("reopen the system store")
}
