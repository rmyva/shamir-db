use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::observability::{ListenerHealth, ObservabilityState};

#[test]
fn a_server_with_a_listener_down_is_not_ready() {
    let state = ObservabilityState::new();
    let health = Arc::new(ListenerHealth::default());
    state.set_listener_health(Arc::clone(&health));
    assert!(!state.is_ready(), "not ready before the boot ends");
    state.ready.store(true, Ordering::Release);
    assert!(state.is_ready());

    health.lost();
    health.lost();
    health.restored();
    assert!(!state.is_ready(), "one of two is still down");
    health.restored();
    assert!(state.is_ready());
}
