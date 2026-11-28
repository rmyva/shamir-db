use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use shamir_collections::TFxMap;

/// Identical refusal keys are coalesced for this monotonic window.
pub(super) const REFUSED_READ_COALESCE_WINDOW: Duration = Duration::from_secs(3);
pub(super) const REFUSED_READ_COALESCE_KEYS_PER_PRINCIPAL: usize = 64;
const REFUSED_READ_COALESCE_PRINCIPALS: usize = 256;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct RefusedReadKey {
    pub(super) operation: String,
    pub(super) db: String,
    pub(super) repo: String,
    pub(super) table: String,
    pub(super) outcome: String,
}

#[derive(Clone, Copy)]
struct Window {
    started: Instant,
    repeats: u64,
    touched: u64,
}
#[derive(Default)]
struct PrincipalState {
    tick: u64,
    keys: TFxMap<RefusedReadKey, Window>,
}
#[derive(Default)]
struct TableState {
    lru: TFxMap<String, u64>,
    tick: u64,
}

/// A concurrent bounded directory permits independent principal locks. The table mutex is
/// taken only with `try_lock`: it tracks accesses for LRU and admits new principals, while
/// contention can drop only a new principal's event. Existing-principal queue work never
/// waits for the table lock.
#[derive(Default)]
pub(super) struct RefusedReadCoalescer {
    principals: scc::HashMap<String, Arc<Mutex<PrincipalState>>>,
    principal_count: AtomicUsize,
    table: Mutex<TableState>,
}

impl RefusedReadCoalescer {
    /// Admission closure runs synchronously under only this principal's try-lock. State is
    /// committed only after the bounded queue returns Some; queue rejection/encoding errors
    /// preserve both the current window and its carried repeat count. `Err` means contention
    /// only (nothing recorded yet); a rejected enqueue is `Ok(None)`, already counted by `enqueue`.
    pub(super) fn coalesce_and_enqueue<T>(
        &self,
        principal: &str,
        key: RefusedReadKey,
        enqueue: impl FnOnce(Option<u64>) -> Option<T>,
    ) -> Result<Option<T>, ()> {
        let state = if let Some(state) = self
            .principals
            .read_sync(principal, |_, state| Arc::clone(state))
        {
            state
        } else {
            let Ok(mut table) = self.table.try_lock() else {
                return Err(());
            };
            if let Some(state) = self
                .principals
                .read_sync(principal, |_, state| Arc::clone(state))
            {
                state
            } else {
                if self.principal_count.load(Ordering::Acquire) >= REFUSED_READ_COALESCE_PRINCIPALS
                {
                    let Some(oldest) = table
                        .lru
                        .iter()
                        .min_by_key(|(_, touched)| *touched)
                        .map(|(name, _)| name.clone())
                    else {
                        return Err(());
                    };
                    if self.principals.remove_sync(&oldest).is_none() {
                        return Err(());
                    }
                    self.principal_count.fetch_sub(1, Ordering::AcqRel);
                    table.lru.remove(&oldest);
                }
                let state = Arc::new(Mutex::new(PrincipalState::default()));
                if self
                    .principals
                    .insert_sync(principal.to_owned(), Arc::clone(&state))
                    .is_err()
                {
                    return Err(());
                }
                self.principal_count.fetch_add(1, Ordering::AcqRel);
                table.tick = table.tick.wrapping_add(1);
                let tick = table.tick;
                table.lru.insert(principal.to_owned(), tick);
                state
            }
        };
        let Ok(mut state) = state.try_lock() else {
            return Err(());
        };
        // LRU means most recently accessed, not most recently admitted. Touch
        // duplicates and queue-rejected attempts too. The table lock is always
        // best-effort here, so this cannot block a principal's queue path.
        if let Ok(mut table) = self.table.try_lock() {
            table.tick = table.tick.wrapping_add(1);
            let tick = table.tick;
            if table.lru.contains_key(principal) {
                table.lru.insert(principal.to_owned(), tick);
            }
        }
        #[cfg(test)]
        let now = TEST_CLOCK.with(|clock| clock.borrow().unwrap_or_else(Instant::now));
        #[cfg(not(test))]
        let now = Instant::now();
        let existing = state.keys.get(&key).copied();
        if let Some(window) = existing {
            if now.saturating_duration_since(window.started) < REFUSED_READ_COALESCE_WINDOW {
                state.tick = state.tick.wrapping_add(1);
                let tick = state.tick;
                let stored = state.keys.get_mut(&key).expect("window exists");
                stored.repeats = stored.repeats.saturating_add(1);
                stored.touched = tick;
                return Ok(None);
            }
        }
        let repeated = existing.and_then(|window| (window.repeats != 0).then_some(window.repeats));
        // `enqueue` records its own drop when it returns `None`; reporting
        // `Err` here would make the caller count the same refusal twice.
        let Some(job) = enqueue(repeated) else {
            return Ok(None);
        };
        state.tick = state.tick.wrapping_add(1);
        let tick = state.tick;
        if existing.is_none() && state.keys.len() >= REFUSED_READ_COALESCE_KEYS_PER_PRINCIPAL {
            if let Some(oldest) = state
                .keys
                .iter()
                .min_by_key(|(_, window)| window.touched)
                .map(|(key, _)| key.clone())
            {
                state.keys.remove(&oldest);
            }
        }
        state.keys.insert(
            key,
            Window {
                started: now,
                repeats: 0,
                touched: tick,
            },
        );
        Ok(Some(job))
    }

    #[cfg(test)]
    pub(super) fn set_clock_for_test(&self, now: Instant) {
        TEST_CLOCK.with(|clock| *clock.borrow_mut() = Some(now));
    }
    #[cfg(test)]
    pub(super) fn key_count_for_test(&self, principal: &str) -> usize {
        self.principals
            .read_sync(principal, |_, state| {
                state.lock().map_or(0, |state| state.keys.len())
            })
            .unwrap_or(0)
    }
    #[cfg(test)]
    pub(super) fn principal_contains_for_test(&self, principal: &str) -> bool {
        self.principals.read_sync(principal, |_, _| ()).is_some()
    }
    #[cfg(test)]
    pub(super) fn principal_count_for_test(&self) -> usize {
        self.principal_count.load(Ordering::Acquire)
    }
    #[cfg(test)]
    pub(super) fn with_principal_locked_for_test(&self, principal: &str, action: impl FnOnce()) {
        if let Some(state) = self
            .principals
            .read_sync(principal, |_, state| Arc::clone(state))
        {
            let _state = state.lock().expect("principal mutex poisoned");
            action();
        }
    }
}

#[cfg(test)]
thread_local! { static TEST_CLOCK: std::cell::RefCell<Option<Instant>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
pub(super) fn coalesce_window_for_test() -> Duration {
    REFUSED_READ_COALESCE_WINDOW
}
#[cfg(test)]
pub(super) fn coalesce_key_cap_for_test() -> usize {
    REFUSED_READ_COALESCE_KEYS_PER_PRINCIPAL
}
#[cfg(test)]
pub(super) fn coalesce_principal_cap_for_test() -> usize {
    REFUSED_READ_COALESCE_PRINCIPALS
}
