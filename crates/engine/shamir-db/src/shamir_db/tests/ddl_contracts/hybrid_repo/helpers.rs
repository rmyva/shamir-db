//! Re-open helper shared by the hybrid-repo restart tests.
//!
//! Split out of the former `hybrid_repo_ddl_tests.rs` (layout cap); the
//! tests live in the sibling `*_tests.rs` files in this folder.

use crate::shamir_db::SystemStoreConfig;
use crate::ShamirDb;

/// Re-open the system store, retrying briefly while the previous session's
/// store still holds the redb file lock. Mirrors `durable_repo_tests`'s
/// helper of the same name.
pub async fn reinit_with_retry(sys_path: std::path::PathBuf) -> ShamirDb {
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone())).await {
            Ok(shamir) => return shamir,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
    ShamirDb::init(SystemStoreConfig::Fjall(sys_path))
        .await
        .expect("system store still locked after retries")
}
