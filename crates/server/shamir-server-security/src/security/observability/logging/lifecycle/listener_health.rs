//! [`ListenerHealth`]: listeners that stopped and could not be restored.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Count of listeners that are down, shared by the accept loops and `/readyz`.
#[derive(Debug, Default)]
pub struct ListenerHealth {
    down: AtomicUsize,
}

impl ListenerHealth {
    /// Call once when a listener goes down.
    pub fn lost(&self) {
        self.down.fetch_add(1, Ordering::AcqRel);
    }

    /// Call once when a listener reported by [`Self::lost`] is back.
    pub fn restored(&self) {
        self.down.fetch_sub(1, Ordering::AcqRel);
    }

    pub fn all_up(&self) -> bool {
        self.down.load(Ordering::Acquire) == 0
    }
}
