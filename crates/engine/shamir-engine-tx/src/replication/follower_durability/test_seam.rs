use shamir_collections::TFxMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Fires before the Prepared batch is staged: the chunk guards are still
    /// UNARMED, so an injected failure settles them as unwritten.
    BeforePrepared,
    /// Finding 1: fires AFTER the Prepared batch staged (`on_staged` armed
    /// the guards) and IMMEDIATELY BEFORE its atomic commit. An injected
    /// failure here is WAL-free ambiguity with NO durable receipt pointer and
    /// NO reservation — only the PARKED armed guards prove the interruption,
    /// which is exactly the state the guarded Abandon job must refuse.
    PreparedStaged,
    Prepared,
    Materialized,
    Checkpointed,
}

#[cfg(any(test, feature = "test-util"))]
fn maybe_panic_after(hook: &Hook, phase: Phase) {
    if *hook
        .panic_after
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        == Some(phase)
    {
        hook.reached.notify_waiters();
        panic!("injected receipt panic after {phase:?}");
    }
}

#[derive(Default)]
pub struct Hook {
    pub park_at: Mutex<Option<Phase>>,
    pub abort_at: Mutex<Option<Phase>>,
    /// One-shot post-phase failure (S5c-X round 3): when the pipeline passes
    /// `phase` and this is `Some(phase)`, the pipeline returns
    /// `DbError::Storage("injected")`. Consumed on first fire — the flag does
    /// not fire again — UNLESS `fail_after_sticky` is set, in which case it
    /// stays armed (every retry fails too) until the test clears `fail_after`.
    pub fail_after: Mutex<Option<Phase>>,
    pub fail_after_sticky: AtomicBool,
    /// When set (with `fail_after` armed for the same phase), the injected
    /// error is `DbError::RepoRequiresReopen("injected")` instead of
    /// `DbError::Storage("injected")` — a NON-retryable kind, so the
    /// pipeline must park immediately instead of entering the 3-retry loop.
    pub fail_after_reopen: AtomicBool,
    /// #2626: fault injected AT the unwritten-proof commit
    /// (`record_unwritten_proof`), on the pre-Prepared (`!submitted`)
    /// exhaustion path only. One-shot — consumed by the first proof commit.
    pub fail_unwritten_proof: Mutex<Option<UnwrittenProofFault>>,
    /// Panic synchronously immediately after the selected phase boundary.
    #[cfg(any(test, feature = "test-util"))]
    pub panic_after: Mutex<Option<Phase>>,
    pub reached: Notify,
    pub resume: Notify,
}

/// The fault a test wants injected at the unwritten-proof commit (#2626).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnwrittenProofFault {
    /// `record_unwritten_proof` returns a plain `Err(DbError::Storage)`
    /// without committing — the ambiguous "proof persistence failed" case.
    PlainErr,
    /// The proof commit reports `Uncertain` and the read-back cannot prove
    /// the versions durably present (unresolved uncertainty) — the
    /// production fail-closed `RepoRequiresReopen` path of the proof itself.
    UnresolvedUncertain,
}

fn hooks() -> &'static Mutex<TFxMap<String, Arc<Hook>>> {
    static HOOKS: OnceLock<Mutex<TFxMap<String, Arc<Hook>>>> = OnceLock::new();
    HOOKS.get_or_init(|| Mutex::new(TFxMap::default()))
}

#[cfg(feature = "fjall")]
pub fn install(repo_name: &str, hook: Arc<Hook>) {
    hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(repo_name.to_owned(), hook);
}

#[cfg(feature = "fjall")]
pub fn remove(repo_name: &str) {
    hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(repo_name);
}

/// Consume the one-shot post-`phase` failure flag for `repo_name` (armed
/// only when it holds exactly this phase). Returns `true` exactly when the
/// caller must return the injected `DbError::Storage("injected")`. Sticky
/// mode leaves the flag armed so every retry attempt fails too.
pub(crate) fn take_fail_after(repo_name: &str, phase: Phase) -> bool {
    let hooks = hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(hook) = hooks.get(repo_name) else {
        return false;
    };
    let mut slot = hook
        .fail_after
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *slot != Some(phase) {
        return false;
    }
    if !hook.fail_after_sticky.load(Ordering::Acquire) {
        // One-shot: consumed by this firing.
        *slot = None;
    }
    true
}

/// Whether the armed `fail_after` for `repo_name` injects the NON-retryable
/// `RepoRequiresReopen` kind instead of `Storage`.
pub(crate) fn fail_after_reopen(repo_name: &str) -> bool {
    hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(repo_name)
        .is_some_and(|hook| hook.fail_after_reopen.load(Ordering::Acquire))
}

/// Consume the one-shot unwritten-proof fault flag for `repo_name` (#2626).
pub(crate) fn take_unwritten_proof_fault(repo_name: &str) -> Option<UnwrittenProofFault> {
    let hooks = hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let hook = hooks.get(repo_name)?;
    let fault = hook
        .fail_unwritten_proof
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    fault
}

pub(crate) async fn phase(repo_name: &str, phase: Phase) {
    let hook = hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(repo_name)
        .cloned();
    if let Some(hook) = hook {
        let park = *hook
            .park_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            == Some(phase);
        if park {
            let resumed = hook.resume.notified();
            tokio::pin!(resumed);
            resumed.as_mut().enable();
            hook.reached.notify_waiters();
            resumed.await;
        }
        #[cfg(any(test, feature = "test-util"))]
        maybe_panic_after(&hook, phase);
        if *hook
            .abort_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            == Some(phase)
        {
            // The notify lets an in-process observer proceed before the
            // abort (kill without graceful shutdown, for the crash harness).
            hook.reached.notify_waiters();
            // Distinctive stderr marker so the crash harness can prove the
            // abort hook fired (the child's death alone is ambiguous).
            eprintln!("SHAMIR_RECEIPT_ABORT_FIRED {phase:?}");
            std::process::abort();
        }
    }
}
