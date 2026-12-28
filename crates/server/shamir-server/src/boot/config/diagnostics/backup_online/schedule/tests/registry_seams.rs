//! Test-only arming seams of `OnlineBackupRegistry`, moved out of
//! `registry.rs` for layout (the impl body is unchanged). This module is a
//! CHILD of `registry` (declared by `#[path]` from `registry.rs`), not of
//! `schedule::tests`: the seam impl touches the registry's private fields, so
//! it lives next to them, and every call path is unchanged.
//!
//! The engine-step dispatcher itself lives in its OWN `schedule` module
//! (`schedule::online_backup_step_hooks`, declared by `#[path]` over
//! `schedule/tests/online_backup_step_hooks.rs`) and is re-exported by
//! `registry.rs`.

use std::path::{Path, PathBuf};

use crate::boot::config::diagnostics::backup_online::schedule::retention_pass::PendingAdoptions;

use super::{BackupStepCallback, TestPostRunCallback};

impl super::OnlineBackupRegistry {
    /// Arm a one-shot step callback for this registry's NEXT `start`: the
    /// callback is moved onto that run's runner thread (and only that
    /// thread) before the protocol runs, and fires at each engine
    /// barrier-step boundary through the shared dispatcher
    /// ([`super::install_test_step_hook`]). Per-registry opt-in: no other run,
    /// registry instance or test observes it.
    pub(crate) fn arm_runner_step_callback(&self, callback: BackupStepCallback) {
        *self.pending_step_callback.lock() = Some(callback);
    }

    #[cfg(test)]
    pub(in crate::boot::config::diagnostics::backup_online) fn pending_adoption_count_for_test(
        &self,
        root: &Path,
        owner: &str,
    ) -> usize {
        self.record
            .lock()
            .pending_adoptions
            .recorded_for(root, owner)
            .len()
    }

    /// Arm a one-shot post-run callback for this registry's NEXT `start`:
    /// after the protocol returns `Ok` on the runner thread and before the
    /// guard stamp, completion capture and retention pass, it may rename the
    /// published child (`None` keeps the report path). Per-registry opt-in.
    pub(in crate::boot::config::diagnostics::backup_online) fn arm_post_run_callback(
        &self,
        callback: TestPostRunCallback,
    ) {
        *self.pending_post_run_callback.lock() = Some(callback);
    }

    /// Ordered-shutdown test seam: arm the one-shot post-run callback the NEXT
    /// `start` moves onto its runner thread.
    ///
    /// Generic on purpose: the crate-private callback type never becomes an API
    /// surface, and no existing item's visibility changes. A shutdown test parks
    /// the REAL runner here — after the protocol returned, before the completion
    /// signal — to prove the shutdown deadline does not abandon the worker.
    pub(crate) fn arm_post_run_callback_for_shutdown_test(
        &self,
        callback: impl Fn(&Path) -> Option<PathBuf> + Send + 'static,
    ) {
        self.arm_post_run_callback(Box::new(callback));
    }
}

// Report #2737: one retire call with both adjacent adopted tuples removes
// exactly those records (no clones); sibling/other-owner/other-root records
// survive and re-applying the same result changes nothing.
#[test]
fn retire_adopted_removes_adjacent_records_exactly_and_is_idempotent() {
    let mut pending = PendingAdoptions::default();
    let root = Path::new("/backup");
    for (name, digest) in [
        ("snap-a", "d1"),
        ("snap-b", "d2"),
        ("snap-b", "d2prime"),
        ("snap-c", "d3"),
    ] {
        pending.record(root, "owner", name, 7, digest.to_owned());
    }
    pending.record(Path::new("/other"), "owner", "snap-b", 7, "d2".to_owned());
    pending.record(root, "other-owner", "snap-b", 7, "d2".to_owned());
    let adopted = [
        ("snap-a".to_owned(), 7, "d1".to_owned()),
        ("snap-b".to_owned(), 7, "d2".to_owned()),
    ];
    let remainder = |pending: &PendingAdoptions, root: &Path, owner: &str| {
        let mut names: Vec<_> = pending
            .recorded_for(root, owner)
            .into_iter()
            .map(|(name, _, digest)| (name, digest))
            .collect();
        names.sort();
        names
    };
    let expected_owner = vec![
        ("snap-b".to_owned(), "d2prime".to_owned()),
        ("snap-c".to_owned(), "d3".to_owned()),
    ];
    pending.retire_adopted(root, "owner", &adopted);
    assert_eq!(remainder(&pending, root, "owner"), expected_owner);
    assert_eq!(
        remainder(&pending, Path::new("/other"), "owner"),
        vec![("snap-b".to_owned(), "d2".to_owned())]
    );
    assert_eq!(
        remainder(&pending, root, "other-owner"),
        vec![("snap-b".to_owned(), "d2".to_owned())]
    );
    // Re-applying the SAME result must not change the remainder.
    pending.retire_adopted(root, "owner", &adopted);
    assert_eq!(remainder(&pending, root, "owner"), expected_owner);
}
