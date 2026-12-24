//! Test support: the event a reopen of a dropped instance waits for. Shared
//! with the integration test binaries through `#[path]`.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Returns once no fjall store around the system store at `system` is locked:
/// the stores of a dropped instance are released by its background tasks.
/// Looks at the directory holding `system` (the test's own), so no other
/// instance may be alive there.
pub(crate) async fn wait_released(system: &Path) {
    let root = match system.parent() {
        Some(parent) if parent != std::env::temp_dir() => parent,
        _ => system,
    };
    // Real time: it must also expire under paused tokio time.
    let deadline = Instant::now() + Duration::from_secs(60);
    while let Some(held) = locked_store(root) {
        assert!(
            Instant::now() < deadline,
            "store still locked: {}",
            held.display()
        );
        tokio::task::yield_now().await;
    }
}

/// The first fjall store under `dir` whose lock cannot be taken.
fn locked_store(dir: &Path) -> Option<PathBuf> {
    if dir.join("keyspaces").is_dir() {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join("lock"))
            .ok()?;
        // The same advisory lock fjall takes; released when `lock` closes.
        return lock.try_lock().is_err().then(|| dir.to_path_buf());
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .find_map(|entry| locked_store(&entry.path()))
}
