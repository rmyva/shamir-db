use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::tx::commit::core::RepoCore;

#[derive(Default)]
pub struct State {
    pub fail_checkpoint: bool,
    pub bypass_checkpoint: bool,
    pub order: Vec<&'static str>,
    pub(crate) on_sample_w: Option<Box<dyn FnOnce() + Send>>,
    pub before_delete: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

pub fn with_state<T>(repo: &RepoCore, action: impl FnOnce(&mut State) -> T) -> T {
    let slot = repo.clean_horizon_test_state();
    let state = slot.get_or_init(|| Arc::new(Mutex::new(State::default())));
    action(&mut state.lock().expect("test seam mutex poisoned"))
}

pub fn bypass(repo: &RepoCore) -> bool {
    with_state(repo, |state| state.bypass_checkpoint)
}

pub fn should_fail(repo: &RepoCore) -> bool {
    with_state(repo, |state| state.fail_checkpoint)
}

/// Pause after preparation, before deletion admission. Channels establish the
/// interleaving without a timing sleep; no seam mutex survives the await.
pub async fn before_delete(repo: &RepoCore) {
    let pause = with_state(repo, |state| state.before_delete.take());
    if let Some((entered, resume)) = pause {
        entered.send(()).expect("deletion observer alive");
        resume.await.expect("deletion resumer alive");
    }
}

pub fn record(repo: &RepoCore, phase: &'static str) {
    let callback = with_state(repo, |state| {
        state.order.push(phase);
        if phase == "sampled_w" {
            state.on_sample_w.take()
        } else {
            None
        }
    });
    if let Some(callback) = callback {
        callback();
    }
}

#[cfg(all(any(test, feature = "test-util"), feature = "fjall"))]
pub fn on_sample_w(repo: &RepoCore, callback: impl FnOnce() + Send + 'static) {
    with_state(repo, |state| state.on_sample_w = Some(Box::new(callback)));
}

#[cfg(all(any(test, feature = "test-util"), feature = "fjall"))]
pub fn take_order(repo: &RepoCore) -> Vec<&'static str> {
    with_state(repo, |state| std::mem::take(&mut state.order))
}
