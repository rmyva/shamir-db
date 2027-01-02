use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_collections::THasher;
use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
use tokio::sync::{mpsc, oneshot};

use super::{PushSender, SubEnd};
use crate::client::transport::ClosedState;
#[cfg(test)]
use crate::client::transport::HookPoint;
use crate::error::CloseCause;

pub(crate) const EARLY_BUFFER_CAP: usize = 256;

/// RV-CLIENT-D5B9F8A3: aggregate cap over ALL early-buffer entries combined
/// (not per key). The set of subscription ids is server-controlled, so
/// per-key caps alone leave total memory unbounded for the connection's
/// life; pushes past this total are dropped (with a `tracing::debug!`).
/// Budget frees naturally: `register` removes its key's buffer on
/// registration.
pub(crate) const EARLY_BUFFER_TOTAL_CAP: usize = 1024;

/// Bytes of `data` held by all early buffers together; two of the largest frames.
pub(crate) const EARLY_BUFFER_BYTES_CAP: usize = 32 * 1024 * 1024;

/// Closed-subscription marks kept per connection; the oldest goes first.
pub(crate) const CLOSED_MARKS_CAP: usize = 1024;

/// Whether the `n`-th dropped push gets a log line: the 1st, 2nd, 4th, 8th, ...
pub(crate) fn logs_drop(n: usize) -> bool {
    n.is_power_of_two()
}

fn data_len(env: &PushEnvelope) -> usize {
    env.data.as_ref().map_or(0, Vec::len)
}

/// Per-subscription routing state. One map entry per subscription id, so
/// every transition is a single atomic per-key operation.
struct Early {
    items: VecDeque<PushEnvelope>,
    /// Number of envelopes retained before the first early loss.
    gap_at: Option<usize>,
}

enum RouteState {
    /// Pushes that arrived before registration, in arrival order.
    Early(Early),
    /// Registered route and its single-shot termination channel.
    Live {
        sender: PushSender,
        terminal: oneshot::Sender<SubEnd>,
        strict: bool,
    },
    /// The handle was dropped: late pushes are discarded, outside the budget.
    /// The field is the ring slot of the id's mark in `marks`.
    Closed(usize),
}

/// Lock-free subscription registry (RV-CLIENT-B80C0D09): replaces the
/// `std::sync::Mutex` that guarded live routes, early buffers, termination
/// channels and the aggregate early counter.
///
/// State machine per id: absent -> `Early` (first push before registration)
/// -> `Live` (registration, which flushes the early buffer in order before
/// any later push can be routed, because both run under the same entry
/// guard) -> `Closed` (stale-checked handle drop; a new registration replaces it,
/// and only [`CLOSED_MARKS_CAP`] marks are kept) -> absent (shutdown drain).
///
/// The aggregate early budget is an exact counter reserved with a CAS loop
/// and released by exactly the path that removes the buffered items.
///
/// Close protocol (shared `ClosedState` with the pending-request registry):
/// the cause is published BEFORE the drain, and every mutating operation
/// re-reads the close flag AFTER its map transition. A transition that lands
/// before the drain visits its entry is resolved by the drain; one that
/// lands after removes its own entry. The flag store and load are `SeqCst`,
/// which rules out the store-buffering outcome in which the drain misses the
/// entry and the operation misses the flag. The drain is a traversal, not a
/// global snapshot; correctness comes from the post-operation re-read.
pub(crate) struct SubscriptionRegistry {
    map: scc::HashMap<u64, RouteState, THasher>,
    /// Bounded ids that lost pushes before an early queue could be allocated.
    /// Access is serialized with the corresponding `map` entry guard.
    loss_marks: scc::HashMap<u64, (), THasher>,
    early_total: AtomicUsize,
    early_bytes: AtomicUsize,
    /// Ids of the latest marks; the slot being overwritten names the mark to
    /// evict.
    marks: Box<[AtomicU64]>,
    mark_cursor: AtomicUsize,
    dropped_full: AtomicUsize,
    terminal_only: AtomicUsize,
    loss_marks_held: AtomicUsize,
    loss_marks_saturated: AtomicBool,
    closed: Arc<ClosedState>,
}

pub(crate) type SubsMap = Arc<SubscriptionRegistry>;

impl SubscriptionRegistry {
    pub(crate) fn new(closed: Arc<ClosedState>) -> Self {
        Self {
            map: scc::HashMap::with_hasher(THasher::default()),
            loss_marks: scc::HashMap::with_hasher(THasher::default()),
            early_total: AtomicUsize::new(0),
            early_bytes: AtomicUsize::new(0),
            marks: (0..CLOSED_MARKS_CAP)
                .map(|_| AtomicU64::new(u64::MAX))
                .collect(),
            mark_cursor: AtomicUsize::new(0),
            dropped_full: AtomicUsize::new(0),
            terminal_only: AtomicUsize::new(0),
            loss_marks_held: AtomicUsize::new(0),
            loss_marks_saturated: AtomicBool::new(false),
            closed,
        }
    }

    /// Reserve one slot and `bytes` of the aggregate early budget.
    fn reserve(&self, bytes: usize) -> bool {
        if self
            .early_total
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < EARLY_BUFFER_TOTAL_CAP).then_some(count + 1)
            })
            .is_err()
        {
            return false;
        }
        if self.reserve_bytes(bytes) {
            true
        } else {
            self.early_total.fetch_sub(1, Ordering::AcqRel);
            false
        }
    }

    fn reserve_bytes(&self, bytes: usize) -> bool {
        self.early_bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                held.checked_add(bytes)
                    .filter(|total| *total <= EARLY_BUFFER_BYTES_CAP)
            })
            .is_ok()
    }

    fn release(&self, items: &Early) {
        if items.items.is_empty() {
            return;
        }
        let bytes: usize = items.items.iter().map(data_len).sum();
        let ordinary = items
            .items
            .iter()
            .filter(|env| env.push != PushKind::Closed)
            .count();
        let old = self.early_total.fetch_sub(ordinary, Ordering::AcqRel);
        if items
            .items
            .front()
            .is_some_and(|env| env.push == PushKind::Closed)
        {
            self.terminal_only.fetch_sub(1, Ordering::AcqRel);
        }
        let old_bytes = self.early_bytes.fetch_sub(bytes, Ordering::AcqRel);
        debug_assert!(
            old >= ordinary && old_bytes >= bytes,
            "early-buffer reservation underflow"
        );
    }

    /// Drop the entry the just-displaced mark names, but only while the
    /// displaced id still points at this very slot (`Closed(slot)`) and the
    /// ring no longer holds its id: a delayed eviction after the slot wrapped
    /// (the id closed again into another slot, or the mark was already
    /// displaced again) must not remove a live mark.
    fn evict_displaced(&self, slot: usize, evicted: u64) {
        self.map.remove_if_sync(&evicted, |state| {
            matches!(state, RouteState::Closed(mark_slot) if *mark_slot == slot)
                && self.marks[slot].load(Ordering::Acquire) != evicted
        });
    }

    fn send(&self, sender: &PushSender, env: PushEnvelope) {
        match sender.try_send(env) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(env)) => {
                let dropped = self.dropped_full.fetch_add(1, Ordering::Relaxed) + 1;
                if logs_drop(dropped) {
                    tracing::warn!(
                        "client mpsc full for sub={}; {dropped} pushes dropped on this connection",
                        env.sub
                    );
                }
            }
            // Consumer dropped — SubscriptionHandle::Drop has or will clean
            // up the registry entry.
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    fn record_loss(early: &mut Early) {
        early.gap_at.get_or_insert(early.items.len());
    }

    /// Record the first loss for a vacant id in a separately bounded map.
    /// The caller holds that id's entry guard in `map`, serializing this with
    /// registration and all other pushes for the id.
    fn mark_vacant_loss(&self, id: u64) {
        if self.loss_marks.contains_sync(&id) {
            return;
        }
        let admitted = self
            .loss_marks_held
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                (held < CLOSED_MARKS_CAP).then_some(held + 1)
            })
            .is_ok();
        if !admitted {
            self.loss_marks_saturated.store(true, Ordering::Release);
        }
        if admitted && self.loss_marks.insert_sync(id, ()).is_err() {
            self.loss_marks_held.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn remove_loss_mark(&self, id: u64) -> bool {
        if self.loss_marks.remove_sync(&id).is_some() {
            let _ =
                self.loss_marks_held
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                        held.checked_sub(1)
                    });
            true
        } else {
            false
        }
    }

    /// Route one push to a live route. Returns eviction info when the route
    /// was ended here by a `Closed` frame: the route is retired regardless of
    /// queue room (with room the frame flows through the channel; when full
    /// it is preserved on the terminal channel — the app sees it after the
    /// buffered events), the sender is dropped so the stream ends after the
    /// drain instead of waiting for ever, and the shared reader never waits
    /// for room. A `SlowConsumer` frame retires the route only when the queue is
    /// full; with room it is an ordinary ordered push and the route stays live
    /// until the connection ends.
    fn send_live(
        &self,
        id: u64,
        state: &mut RouteState,
        env: PushEnvelope,
    ) -> Option<(usize, u64)> {
        let RouteState::Live {
            sender,
            terminal,
            strict,
        } = state
        else {
            return None;
        };
        if *strict && env.push != PushKind::Closed && env.push != PushKind::SlowConsumer {
            match sender.try_send(env) {
                Ok(()) => return None,
                Err(mpsc::error::TrySendError::Closed(_)) => return None,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    let (dummy, _) = oneshot::channel();
                    let terminal = std::mem::replace(terminal, dummy);
                    let _ = terminal.send(SubEnd::Overflow);
                    let slot = self.mark_cursor.fetch_add(1, Ordering::Relaxed) % CLOSED_MARKS_CAP;
                    let evicted = self.marks[slot].swap(id, Ordering::AcqRel);
                    return Some((slot, evicted));
                }
            }
        }
        // Closed and a full-queue SlowConsumer go to the preserved terminal
        // path below, also for strict registrations.
        if env.push != PushKind::Closed && env.push != PushKind::SlowConsumer {
            self.send(sender, env);
            return None;
        }
        let is_closed = env.push == PushKind::Closed;
        let preserved = match sender.try_send(env) {
            // The frame flows through the channel; retiring the route drops
            // the registry's strong sender, so the stream ends right behind
            // the delivered frame (`next()` → `None`).
            Ok(()) if is_closed => None,
            // `SlowConsumer` with room was delivered in order; the route stays
            // live (the stream ends on connection close instead).
            Ok(()) => return None,
            // Consumer dropped: the handle is gone, nothing to preserve.
            Err(mpsc::error::TrySendError::Closed(_)) if is_closed => None,
            // `SlowConsumer` with a dropped receiver: the handle is gone.
            Err(mpsc::error::TrySendError::Closed(_)) => return None,
            // The queue could not take the terminal frame. The frame is
            // final: no further pushes of this subscription follow it, so
            // instead of dropping it (the app would wait for ever on a
            // drained queue) it is preserved on the terminal channel. This
            // local overflow is independent of the server-side
            // `slow_consumer` push.
            Err(mpsc::error::TrySendError::Full(env)) => Some(env),
        };
        let (dummy, _) = oneshot::channel();
        let terminal = std::mem::replace(terminal, dummy);
        if let Some(env) = preserved {
            let _ = terminal.send(SubEnd::ServerClosed(env));
        }
        // Claim the mark slot while the entry guard is still held (same
        // protocol as `remove_owned` without a cause).
        let slot = self.mark_cursor.fetch_add(1, Ordering::Relaxed) % CLOSED_MARKS_CAP;
        let evicted = self.marks[slot].swap(id, Ordering::AcqRel);
        Some((slot, evicted))
    }

    /// Route one push: to the live sender, or into the early buffer when the
    /// subscription has not registered yet. `false`: the end of a
    /// subscription could not be kept, so the connection must be closed
    /// instead of leaving its stream without an end.
    pub(crate) fn route(&self, env: PushEnvelope) -> bool {
        if !self.route_precheck() {
            return true;
        }
        let id = env.sub;
        let applied = self.route_apply(env);
        if let Ok(Some((slot, displaced))) = applied {
            // The entry guard must be released before the ring eviction
            // touches the map again (same ordering as `remove_owned`).
            self.evict_displaced(slot, displaced);
        }
        self.route_cleanup(id);
        applied.is_ok()
    }

    fn route_precheck(&self) -> bool {
        !self.closed.is_closed()
    }

    /// Eviction info of a route ended here; `Err` when a `Closed` frame found
    /// no room.
    fn route_apply(&self, env: PushEnvelope) -> Result<Option<(usize, u64)>, ()> {
        let id = env.sub;
        let bytes = data_len(&env);
        let mut evicted = None;
        match self.map.entry_sync(id) {
            scc::hash_map::Entry::Occupied(mut entry) => {
                if matches!(entry.get(), RouteState::Live { .. }) {
                    if let Some((slot, displaced)) = self.send_live(id, entry.get_mut(), env) {
                        *entry.get_mut() = RouteState::Closed(slot);
                        evicted = Some((slot, displaced));
                    }
                } else if let RouteState::Early(early) = entry.get_mut() {
                    if early
                        .items
                        .back()
                        .is_some_and(|last| last.push == PushKind::Closed)
                    {
                        return Ok(None);
                    }
                    if env.push == PushKind::Closed {
                        if !self.reserve_bytes(bytes) {
                            return Err(());
                        }
                        early.items.push_back(env);
                    } else if early.items.len() >= EARLY_BUFFER_CAP {
                        tracing::debug!(
                            "reader_task: early buffer full for sub {id}; push dropped"
                        );
                        Self::record_loss(early);
                    } else if self.reserve(bytes) {
                        early.items.push_back(env);
                    } else {
                        tracing::debug!(
                            "reader_task: aggregate early buffer full; push for sub {id} dropped"
                        );
                        Self::record_loss(early);
                    }
                }
            }
            scc::hash_map::Entry::Vacant(entry) => {
                if env.push == PushKind::Closed {
                    let admitted = self
                        .terminal_only
                        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                            (count < CLOSED_MARKS_CAP).then_some(count + 1)
                        })
                        .is_ok();
                    if !admitted || !self.reserve_bytes(bytes) {
                        if admitted {
                            self.terminal_only.fetch_sub(1, Ordering::AcqRel);
                        }
                        return Err(());
                    }
                    entry.insert_entry(RouteState::Early(Early {
                        items: VecDeque::from([env]),
                        gap_at: None,
                    }));
                } else {
                    if !self.reserve(bytes) {
                        tracing::debug!(
                            "reader_task: aggregate early buffer full; push for sub {id} dropped"
                        );
                        self.mark_vacant_loss(id);
                        return Ok(None);
                    }
                    entry.insert_entry(RouteState::Early(Early {
                        items: VecDeque::from([env]),
                        gap_at: None,
                    }));
                }
            }
        }
        Ok(evicted)
    }

    /// After a close, a buffer created or extended after the drain passed
    /// the key is removed here and its budget released.
    fn route_cleanup(&self, id: u64) {
        if !self.closed.is_closed() {
            return;
        }
        if let Some((_, RouteState::Early(items))) = self.map.remove_if_sync(&id, |state| {
            matches!(state, RouteState::Early(_) | RouteState::Closed(_))
        }) {
            self.release(&items);
        }
        self.remove_loss_mark(id);
    }

    /// Install the live route for `id`, flushing its early buffer in arrival
    /// order. `Err(cause)` when the client is closed: the termination channel
    /// has then been resolved with that cause and no route remains.
    pub(crate) fn register(
        &self,
        id: u64,
        sender: PushSender,
        terminal: oneshot::Sender<SubEnd>,
    ) -> Result<(), CloseCause> {
        self.register_mode(id, sender, terminal, false)
    }

    pub(crate) fn register_strict(
        &self,
        id: u64,
        sender: PushSender,
        terminal: oneshot::Sender<SubEnd>,
    ) -> Result<(), CloseCause> {
        self.register_mode(id, sender, terminal, true)
    }

    fn register_mode(
        &self,
        id: u64,
        sender: PushSender,
        terminal: oneshot::Sender<SubEnd>,
        strict: bool,
    ) -> Result<(), CloseCause> {
        let terminal = self.register_precheck(terminal)?;
        self.register_insert(id, &sender, terminal, strict);
        self.register_postcheck(id, &sender)
    }

    fn register_precheck(
        &self,
        terminal: oneshot::Sender<SubEnd>,
    ) -> Result<oneshot::Sender<SubEnd>, CloseCause> {
        match self.closed.cause() {
            Some(cause) => {
                let _ = terminal.send(SubEnd::Connection(cause.clone()));
                Err(cause)
            }
            None => Ok(terminal),
        }
    }

    fn register_insert(
        &self,
        id: u64,
        sender: &PushSender,
        terminal: oneshot::Sender<SubEnd>,
        strict: bool,
    ) {
        let mut evicted = None;
        match self.map.entry_sync(id) {
            scc::hash_map::Entry::Vacant(entry) => {
                let lost = self.remove_loss_mark(id);
                let saturated = strict && self.loss_marks_saturated.load(Ordering::Acquire);
                if strict && (lost || saturated) {
                    let _ = terminal.send(SubEnd::Overflow);
                    let slot = self.mark_cursor.fetch_add(1, Ordering::Relaxed) % CLOSED_MARKS_CAP;
                    let displaced = self.marks[slot].swap(id, Ordering::AcqRel);
                    entry.insert_entry(RouteState::Closed(slot));
                    evicted = Some((slot, displaced));
                } else {
                    entry.insert_entry(RouteState::Live {
                        sender: sender.clone(),
                        terminal,
                        strict,
                    });
                }
            }
            scc::hash_map::Entry::Occupied(mut entry) => {
                let lost = self.remove_loss_mark(id);
                let saturated = strict && self.loss_marks_saturated.load(Ordering::Acquire);
                let prior = std::mem::replace(
                    entry.get_mut(),
                    RouteState::Live {
                        sender: sender.clone(),
                        terminal,
                        strict,
                    },
                );
                if let RouteState::Early(buffered) = prior {
                    let overflow = strict && (lost || saturated || buffered.gap_at.is_some());
                    let limit = if lost || saturated {
                        0
                    } else {
                        buffered.gap_at.unwrap_or(buffered.items.len())
                    };
                    self.release(&buffered);
                    for env in
                        buffered
                            .items
                            .into_iter()
                            .take(if strict { limit } else { usize::MAX })
                    {
                        if let Some((slot, displaced)) = self.send_live(id, entry.get_mut(), env) {
                            *entry.get_mut() = RouteState::Closed(slot);
                            evicted = Some((slot, displaced));
                            break;
                        }
                    }
                    if overflow && evicted.is_none() {
                        if let RouteState::Live { terminal, .. } = entry.get_mut() {
                            let (dummy, _) = oneshot::channel();
                            let terminal = std::mem::replace(terminal, dummy);
                            let _ = terminal.send(SubEnd::Overflow);
                        }
                        let slot =
                            self.mark_cursor.fetch_add(1, Ordering::Relaxed) % CLOSED_MARKS_CAP;
                        let displaced = self.marks[slot].swap(id, Ordering::AcqRel);
                        *entry.get_mut() = RouteState::Closed(slot);
                        evicted = Some((slot, displaced));
                    }
                }
                drop(entry);
            }
        }
        if let Some((slot, displaced)) = evicted {
            self.evict_displaced(slot, displaced);
        }
    }

    fn register_postcheck(&self, id: u64, sender: &PushSender) -> Result<(), CloseCause> {
        match self.closed.cause() {
            Some(cause) => {
                self.remove_owned(id, sender, Some(cause.clone()));
                self.route_cleanup(id);
                Err(cause)
            }
            None => Ok(()),
        }
    }

    /// Retire the live route of `id` only if it is still `owner`'s channel.
    /// With a `cause` (closed client) the entry is removed and its termination
    /// channel resolved; without one a closed mark stays.
    pub(crate) fn remove_owned(
        &self,
        id: u64,
        owner: &PushSender,
        cause: Option<CloseCause>,
    ) -> bool {
        let scc::hash_map::Entry::Occupied(mut entry) = self.map.entry_sync(id) else {
            return false;
        };
        if !matches!(entry.get(), RouteState::Live { sender, .. } if sender.same_channel(owner)) {
            return false;
        }
        match cause {
            Some(cause) => {
                if let (_, RouteState::Live { terminal, .. }) = entry.remove_entry() {
                    let _ = terminal.send(SubEnd::Connection(cause));
                }
            }
            None => {
                // Claim the mark slot while the entry guard is still held:
                // the recorded slot is the identity later evictions check.
                let slot = self.mark_cursor.fetch_add(1, Ordering::Relaxed) % CLOSED_MARKS_CAP;
                let evicted = self.marks[slot].swap(id, Ordering::AcqRel);
                *entry.get_mut() = RouteState::Closed(slot);
                drop(entry);
                self.evict_displaced(slot, evicted);
                // A drain that passed this key before the mark leaves it to us.
                if self.closed.is_closed() {
                    self.map
                        .remove_if_sync(&id, |state| matches!(state, RouteState::Closed(_)));
                }
            }
        }
        true
    }

    /// Terminal drain: resolves every termination channel with `cause`,
    /// drops every route and early buffer and returns their budget. Called
    /// once, after the cause was published.
    pub(crate) fn shutdown_drain(&self, cause: &CloseCause) {
        self.map.retain_sync(|_, state| {
            match state {
                RouteState::Live { terminal, .. } => {
                    let (dummy, _) = oneshot::channel();
                    let _ =
                        std::mem::replace(terminal, dummy).send(SubEnd::Connection(cause.clone()));
                }
                RouteState::Early(items) => self.release(items),
                RouteState::Closed(_) => {}
            }
            false
        });
        let mut removed = 0usize;
        self.loss_marks.retain_sync(|_, _| {
            removed += 1;
            false
        });
        if removed > 0 {
            let _ =
                self.loss_marks_held
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                        held.checked_sub(removed)
                    });
        }
        self.loss_marks_saturated.store(false, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) async fn route_test(
        &self,
        env: PushEnvelope,
        after_precheck: Option<&HookPoint>,
        after_apply: Option<&HookPoint>,
    ) {
        if self.route_precheck() {
            let id = env.sub;
            if let Some(hook) = after_precheck {
                hook.fire().await;
            }
            let evicted = self.route_apply(env);
            if let Some(hook) = after_apply {
                hook.fire().await;
            }
            if let Ok(Some((slot, displaced))) = evicted {
                self.evict_displaced(slot, displaced);
            }
            self.route_cleanup(id);
        }
    }

    #[cfg(test)]
    pub(crate) async fn register_test(
        &self,
        id: u64,
        sender: PushSender,
        terminal: oneshot::Sender<SubEnd>,
        before_insert: Option<&HookPoint>,
        after_insert: Option<&HookPoint>,
    ) -> Result<(), CloseCause> {
        let terminal = self.register_precheck(terminal)?;
        if let Some(hook) = before_insert {
            hook.fire().await;
        }
        self.register_insert(id, &sender, terminal, false);
        if let Some(hook) = after_insert {
            hook.fire().await;
        }
        self.register_postcheck(id, &sender)
    }

    #[cfg(test)]
    pub(crate) fn early_total(&self) -> usize {
        self.early_total.load(Ordering::Acquire)
    }

    /// Sum of the ordinary buffered envelopes held by the map; must equal
    /// [`Self::early_total`] whenever no operation is in flight.
    #[cfg(test)]
    pub(crate) fn debug_early_total(&self) -> usize {
        let mut sum = 0;
        self.map.iter_sync(|_, state| {
            if let RouteState::Early(items) = state {
                sum += items
                    .items
                    .iter()
                    .filter(|env| env.push != PushKind::Closed)
                    .count();
            }
            true
        });
        sum
    }

    #[cfg(test)]
    pub(crate) fn early_bytes(&self) -> usize {
        self.early_bytes.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn marks_held(&self) -> usize {
        let mut held = 0;
        self.map.iter_sync(|_, state| {
            held += usize::from(matches!(state, RouteState::Closed(_)));
            true
        });
        held
    }

    #[cfg(test)]
    pub(crate) fn terminal_only(&self) -> usize {
        self.terminal_only.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, id: &u64) -> bool {
        self.map.contains_sync(id)
    }
}
