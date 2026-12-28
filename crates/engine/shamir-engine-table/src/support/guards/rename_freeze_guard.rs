use shamir_index::base_index::write_barrier_flags::{WriteBarrierFlags, RENAME_FREEZE};

/// Owns the source table's rename-freeze bit, not its DDL admission or lock.
/// Dropping this guard synchronously allows writes again, including when
/// preparation is cancelled before the writer drain or lock fence completes.
#[derive(Debug)]
#[must_use = "keep the guard alive for the entire source-table rename"]
pub struct RenameFreezeGuard {
    flags: WriteBarrierFlags,
    armed: bool,
}

impl RenameFreezeGuard {
    /// Atomically claim the bit and immediately establish its RAII owner.
    /// A rejected claim does not own or clear the existing freeze.
    pub fn try_set(flags: WriteBarrierFlags) -> Option<Self> {
        if flags.try_set(RENAME_FREEZE) {
            Some(Self { flags, armed: true })
        } else {
            None
        }
    }
    /// Retain the rename-freeze bit permanently after a successful rename.
    /// The consuming guard is disarmed, so its destructor leaves the bit set.
    pub fn retire(mut self) {
        self.armed = false;
    }
}

impl Drop for RenameFreezeGuard {
    fn drop(&mut self) {
        if self.armed {
            self.flags.clear(RENAME_FREEZE);
        }
    }
}
