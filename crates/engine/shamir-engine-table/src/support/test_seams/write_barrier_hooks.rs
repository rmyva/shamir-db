//! Test-only pause seams for the non-tx write barrier and the deferred
//! SSI batch-completion window. The hook statics are
//! `#[cfg(any(test, feature = "test-util"))]`; with them unset each fire
//! function is a no-op (no lock, no allocation, no await point taken).

#[cfg(any(test, feature = "test-util"))]
use std::future::Future;
#[cfg(any(test, feature = "test-util"))]
use std::panic::Location;
#[cfg(any(test, feature = "test-util"))]
use std::sync::atomic::{AtomicBool, AtomicUsize};
#[cfg(any(test, feature = "test-util"))]
use std::time::Duration;

/// Test-only pause of a direct write between its two halves: the row is
/// durable under a deferred version, footprint, postings and publication are
/// still to come. Can also make the next posting fail.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Default)]
#[doc(hidden)]
pub struct DirectWritePostingsPauseHook {
    reached: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    after_footprint: bool,
    fail_next_posting: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "test-util"))]
impl DirectWritePostingsPauseHook {
    /// Pause one step later: the footprint is recorded, no posting is there.
    pub fn after_footprint() -> Self {
        Self {
            after_footprint: true,
            ..Self::default()
        }
    }

    pub(crate) async fn wait_at_window(&self, footprint_recorded: bool) {
        if footprint_recorded == self.after_footprint {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }

    /// Panics after 30 s, naming the caller: a write that never gets here must
    /// not hang the test.
    #[track_caller]
    pub fn wait_until_parked(&self) -> impl Future<Output = ()> + '_ {
        let caller = Location::caller();
        async move {
            tokio::time::timeout(Duration::from_secs(30), self.reached.notified())
                .await
                .unwrap_or_else(|_| {
                    panic!("{caller}: no direct write reached the pause within 30 s")
                });
        }
    }

    pub fn release(&self) {
        self.resume.notify_one();
    }

    pub fn fail_next_posting(&self) {
        self.fail_next_posting
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Test-only single injected failure at the requested posting phase.
    pub(crate) fn take_posting_failure(&self) -> bool {
        self.fail_next_posting
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }
}

/// Test-only pause/resume handshake installed via
/// [`TEST_POST_BARRIER_PRE_WRITE_HOOK`] and
/// [`TEST_SSI_PRE_COMPLETION_HOOK`]. `reached` lets the harness detect (via
/// polling, no sleeps) that the writer under test has actually parked at the
/// seam; `resume` is the release signal; `armed` makes the pause one-shot
/// (CAS true→false) so only the FIRST writer to reach the seam parks — every
/// later arrival passes through immediately. Shape mirrors
/// `commit.rs::PostValidatePrePublishHook` (F-46) exactly.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug)]
#[doc(hidden)]
pub struct PostBarrierPreWriteHook {
    pub reached: AtomicUsize,
    pub resume: tokio::sync::Notify,
    pub armed: AtomicBool,
}

/// F-48 (#859) seam: parks a non-tx writer strictly AFTER
/// `needs_write_barrier()` returns and BEFORE the data-store write, so a
/// test can drive the DDL barrier + drain + count-proof while the writer is
/// parked and deterministically reproduce the check-then-act interleaving
/// the review's P0-3 finding describes.
///
/// `nextest` runs each test in its own process, so this global cannot leak
/// across test files.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub static TEST_POST_BARRIER_PRE_WRITE_HOOK: std::sync::OnceLock<
    std::sync::Arc<PostBarrierPreWriteHook>,
> = std::sync::OnceLock::new();

/// Parks on `TEST_POST_BARRIER_PRE_WRITE_HOOK` if a test installed one; a
/// true no-op otherwise.
pub(crate) async fn fire_post_barrier_pre_write_test_hook() {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(hook) = TEST_POST_BARRIER_PRE_WRITE_HOOK.get() {
        fire_pause(hook).await;
    }
}

/// #2665 seam: parks a batched non-tx writer strictly AFTER the SSI
/// predicate footprint has been recorded and BEFORE the deferred batch
/// version completion (`DeferredBatchWrite::complete`). A test parking a
/// writer here deterministically holds the exact window the deferred
/// ordering exists for: footprint already in the commit-write log, versions
/// still below the contiguous watermark.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub static TEST_SSI_PRE_COMPLETION_HOOK: std::sync::OnceLock<
    std::sync::Arc<PostBarrierPreWriteHook>,
> = std::sync::OnceLock::new();

/// Parks on `TEST_SSI_PRE_COMPLETION_HOOK` if a test installed one; a true
/// no-op otherwise.
#[cfg(any(test, feature = "test-util"))]
pub(crate) async fn fire_ssi_pre_completion_test_hook() {
    if let Some(hook) = TEST_SSI_PRE_COMPLETION_HOOK.get() {
        fire_pause(hook).await;
    }
}

/// #2665 second seam: parks a batched non-tx writer AFTER the postings have
/// landed and AFTER `DeferredBatchWrite::commit_prefix` has settled every
/// guard except the last — the contiguous watermark sits exactly one below
/// the batch maximum, so a Serializable snapshot opened here registers
/// STRICTLY BETWEEN two versions of the batch, with the footprint already
/// in the commit-write log.
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub static TEST_SSI_POST_POSTINGS_PRE_LAST_COMMIT_HOOK: std::sync::OnceLock<
    std::sync::Arc<PostBarrierPreWriteHook>,
> = std::sync::OnceLock::new();

/// Parks on `TEST_SSI_POST_POSTINGS_PRE_LAST_COMMIT_HOOK` if a test
/// installed one; a true no-op otherwise.
#[cfg(any(test, feature = "test-util"))]
pub(crate) async fn fire_ssi_post_postings_pre_last_commit_test_hook() {
    if let Some(hook) = TEST_SSI_POST_POSTINGS_PRE_LAST_COMMIT_HOOK.get() {
        fire_pause(hook).await;
    }
}

/// One-shot pause: bump `reached`, CAS `armed` true→false so only the FIRST
/// writer to reach the seam parks (every later arrival passes straight
/// through — the concurrent DDL-side writer or any other in-flight op must
/// not deadlock here), then wait for `resume`.
#[cfg(any(test, feature = "test-util"))]
async fn fire_pause(hook: &PostBarrierPreWriteHook) {
    hook.reached
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let should_pause = hook
        .armed
        .compare_exchange(
            true,
            false,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_ok();
    if should_pause {
        hook.resume.notified().await;
    }
}
