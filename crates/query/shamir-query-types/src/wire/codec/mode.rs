//! Scoped opt-in for indexed wire serialization.

use std::cell::Cell;

thread_local! {
    static WIRE_MODE: Cell<bool> = const { Cell::new(false) };
}

/// Returns whether the current thread is encoding or decoding indexed wire data.
pub fn is_wire_mode() -> bool {
    WIRE_MODE.with(Cell::get)
}

/// Temporarily enables indexed wire serialization and restores the prior mode on drop.
pub struct WireModeGuard(bool);

impl WireModeGuard {
    /// Enables wire mode, preserving the prior state for nested calls.
    pub fn enter() -> Self {
        let previous = WIRE_MODE.with(|mode| mode.replace(true));
        Self(previous)
    }
}

impl Drop for WireModeGuard {
    fn drop(&mut self) {
        WIRE_MODE.with(|mode| mode.set(self.0));
    }
}
