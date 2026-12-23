use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::Notify;

tokio::task_local! {
    pub(crate) static ACTIVATION_HOOK: Arc<ActivationHook>;
}

pub(crate) struct ActivationHook {
    pub(crate) entered: Notify,
    pub(crate) release: Notify,
    pub(crate) failing_entered: Notify,
    pub(crate) failing_release: Notify,
    pub(crate) waiting_on_request_gate: Notify,
    pub(crate) request_gate_waiters: AtomicUsize,
    pub(crate) bridge_paused: AtomicUsize,
    pub(crate) bridge_release: tokio::sync::Semaphore,
    pub(crate) request_activation_entered: Notify,
    pub(crate) request_activation_release: Notify,
}

impl ActivationHook {
    pub(crate) fn new() -> Self {
        Self {
            entered: Notify::new(),
            release: Notify::new(),
            failing_entered: Notify::new(),
            failing_release: Notify::new(),
            waiting_on_request_gate: Notify::new(),
            request_gate_waiters: AtomicUsize::new(0),
            bridge_paused: AtomicUsize::new(0),
            bridge_release: tokio::sync::Semaphore::new(0),
            request_activation_entered: Notify::new(),
            request_activation_release: Notify::new(),
        }
    }
}

pub(crate) async fn pause_request_activation(hook: Option<Arc<ActivationHook>>) {
    if let Some(hook) = hook {
        hook.request_activation_entered.notify_one();
        hook.request_activation_release.notified().await;
    }
}

pub(crate) async fn pause_failing_alias(hook: Option<Arc<ActivationHook>>) {
    if let Some(hook) = hook {
        hook.failing_entered.notify_one();
        hook.failing_release.notified().await;
    }
}

pub(crate) fn current_activation_hook() -> Option<Arc<ActivationHook>> {
    ACTIVATION_HOOK.try_with(Arc::clone).ok()
}

pub(crate) async fn pause_activation_gate(hook: Option<Arc<ActivationHook>>) {
    if let Some(hook) = hook {
        hook.bridge_paused.fetch_add(1, Ordering::AcqRel);
        hook.entered.notify_one();
        hook.bridge_release
            .acquire()
            .await
            .expect("bridge release semaphore closed")
            .forget();
    }
}
