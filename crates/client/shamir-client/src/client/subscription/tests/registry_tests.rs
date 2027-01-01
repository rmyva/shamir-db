use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use shamir_collections::TFxSet;
use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
use tokio::sync::{mpsc, oneshot};
use tracing::subscriber::Subscriber;
use tracing::{
    span::{Attributes, Record},
    Event, Id, Level, Metadata,
};

use crate::client::subscription::{
    logs_drop, SubEnd, SubscriptionHandle, CLOSED_MARKS_CAP, EARLY_BUFFER_BYTES_CAP,
    EARLY_BUFFER_CAP, EARLY_BUFFER_TOTAL_CAP,
};
use crate::client::transport::{HookPoint, Lifecycle};
use crate::error::CloseCause;

fn envelope(id: u64, seq: u64) -> PushEnvelope {
    PushEnvelope {
        push: PushKind::Event,
        sub: id,
        seq,
        data: Some(seq.to_le_bytes().to_vec()),
        gap_at: None,
    }
}

/// Register through the real path and wrap the result in a handle.
fn register(lifecycle: &Lifecycle, id: u64) -> SubscriptionHandle {
    let (tx, rx) = mpsc::channel(EARLY_BUFFER_CAP);
    let (term_tx, term_rx) = oneshot::channel();
    lifecycle
        .subs
        .register(id, tx.clone(), term_tx)
        .expect("open registration");
    SubscriptionHandle::new(id, rx, tx.downgrade(), lifecycle.subs.clone(), term_rx)
}

fn register_strict(lifecycle: &Lifecycle, id: u64) -> SubscriptionHandle {
    let (tx, rx) = mpsc::channel(EARLY_BUFFER_CAP);
    let (term_tx, term_rx) = oneshot::channel();
    lifecycle
        .subs
        .register_strict(id, tx.clone(), term_tx)
        .expect("open strict registration");
    SubscriptionHandle::new(id, rx, tx.downgrade(), lifecycle.subs.clone(), term_rx)
}

fn assert_no_residue(lifecycle: &Lifecycle) {
    assert_eq!(lifecycle.subs.early_total(), 0, "early budget leaked");
    assert_eq!(lifecycle.subs.debug_early_total(), 0, "early items leaked");
    assert!(lifecycle.subs.is_empty(), "registry entry leaked");
}

#[tokio::test]
async fn live_strict_overflow_drains_prefix_then_ends_without_more_pushes() {
    let state = Lifecycle::new();
    let mut handle = register_strict(&state, 71);
    for seq in 0..EARLY_BUFFER_CAP as u64 {
        assert!(state.subs.route(envelope(71, seq)));
    }
    assert!(state.subs.route(envelope(71, EARLY_BUFFER_CAP as u64)));

    for seq in 0..EARLY_BUFFER_CAP as u64 {
        assert_eq!(handle.next().await, Some(envelope(71, seq)));
    }
    let ended = tokio::time::timeout(std::time::Duration::from_millis(500), handle.next())
        .await
        .expect("strict overflow must release its strong sender");
    assert_eq!(ended, None);
    assert!(handle.overflowed());
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test]
async fn early_strict_overflow_drains_prefix_then_ends_without_more_pushes() {
    let state = Lifecycle::new();
    for seq in 0..=EARLY_BUFFER_CAP as u64 {
        assert!(state.subs.route(envelope(72, seq)));
    }
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_CAP);

    let mut handle = register_strict(&state, 72);
    assert_eq!(
        state.subs.early_total(),
        0,
        "registration releases early budget"
    );
    for seq in 0..EARLY_BUFFER_CAP as u64 {
        assert_eq!(handle.next().await, Some(envelope(72, seq)));
    }
    let ended = tokio::time::timeout(std::time::Duration::from_millis(500), handle.next())
        .await
        .expect("early overflow must release its strong sender");
    assert_eq!(ended, None);
    assert!(handle.overflowed());
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test]
async fn early_strict_overflow_does_not_flush_closed_after_gap() {
    let state = Lifecycle::new();
    for seq in 0..=EARLY_BUFFER_CAP as u64 {
        assert!(state.subs.route(envelope(74, seq)));
    }
    assert!(state.subs.route(closed_envelope(74)));

    let mut handle = register_strict(&state, 74);
    for seq in 0..EARLY_BUFFER_CAP as u64 {
        assert_eq!(handle.next().await, Some(envelope(74, seq)));
    }
    assert_eq!(handle.next().await, None);
    assert!(handle.overflowed());
    assert_eq!(state.subs.marks_held(), 1, "overflow marks the route once");
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test]
async fn strict_registration_reports_loss_at_a_vacant_aggregate_key() {
    let state = Lifecycle::new();
    for id in 0..EARLY_BUFFER_TOTAL_CAP as u64 {
        assert!(state.subs.route(envelope(id, 0)));
    }
    let lost_id = EARLY_BUFFER_TOTAL_CAP as u64;
    assert!(state.subs.route(envelope(lost_id, 0)));
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_TOTAL_CAP);

    let mut handle = register_strict(&state, lost_id);
    let ended = tokio::time::timeout(std::time::Duration::from_millis(500), handle.next())
        .await
        .expect("vacant-key overflow must release its strong sender");
    assert_eq!(ended, None);
    assert!(handle.overflowed());
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_TOTAL_CAP);
    state.shutdown(CloseCause::PeerEof);
    assert_eq!(state.subs.early_total(), 0);
    assert_eq!(state.subs.early_bytes(), 0);
}

#[tokio::test]
async fn strict_closed_frame_survives_a_full_live_queue() {
    let state = Lifecycle::new();
    let mut handle = register_strict(&state, 73);
    for seq in 0..EARLY_BUFFER_CAP as u64 {
        state.subs.route(envelope(73, seq));
    }
    state.subs.route(closed_envelope(73));

    for seq in 0..EARLY_BUFFER_CAP as u64 {
        assert_eq!(handle.next().await, Some(envelope(73, seq)));
    }
    let closed = tokio::time::timeout(std::time::Duration::from_millis(500), handle.next())
        .await
        .expect("closed frame must be preserved after the full queue drains");
    assert_eq!(closed, Some(closed_envelope(73)));
    assert_eq!(handle.next().await, None);
    assert!(!handle.overflowed());
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_routes_never_exceed_aggregate_cap_and_denied_keys_are_not_kept() {
    let state = Lifecycle::new();
    let gate = Arc::new(tokio::sync::Barrier::new(8));
    let mut tasks = Vec::new();
    for worker in 0..8usize {
        let state = state.clone();
        let gate = Arc::clone(&gate);
        tasks.push(tokio::spawn(async move {
            gate.wait().await;
            for item in 0..256usize {
                let id = (worker * 256 + item) as u64;
                state.subs.route(envelope(id, item as u64));
                assert!(state.subs.early_total() <= EARLY_BUFFER_TOTAL_CAP);
            }
        }));
    }
    for task in tasks {
        task.await.expect("router");
    }
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_TOTAL_CAP);
    assert_eq!(state.subs.debug_early_total(), EARLY_BUFFER_TOTAL_CAP);
    let denied = 9_999;
    state.subs.route(envelope(denied, 0));
    assert!(!state.subs.contains(&denied));
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_key_cap_is_enforced_and_early_flush_precedes_live_route() {
    let state = Lifecycle::new();
    let count = EARLY_BUFFER_CAP * 2 + 2;
    let gate = Arc::new(tokio::sync::Barrier::new(count));
    let mut routers = Vec::new();
    for seq in 0..count {
        let state = state.clone();
        let gate = Arc::clone(&gate);
        routers.push(tokio::spawn(async move {
            gate.wait().await;
            state.subs.route(envelope(70, seq as u64));
        }));
    }
    for task in routers {
        task.await.expect("same-key router");
    }
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_CAP);
    assert_eq!(state.subs.debug_early_total(), EARLY_BUFFER_CAP);

    let mut handle = register(&state, 70);
    assert_eq!(state.subs.early_total(), 0);
    let mut observed = TFxSet::default();
    for _ in 0..EARLY_BUFFER_CAP {
        let seq = handle.next().await.expect("buffered envelope").seq;
        assert!(observed.insert(seq), "duplicate early envelope");
    }
    state.subs.route(envelope(70, 10_000));
    assert_eq!(
        handle.next().await.expect("later live envelope").seq,
        10_000
    );
    state.shutdown(CloseCause::PeerEof);
    assert_eq!(handle.termination(), Some(CloseCause::PeerEof));
}

#[tokio::test]
async fn stale_handle_drop_does_not_remove_re_registered_route() {
    let state = Lifecycle::new();
    let (old_tx, old_rx) = mpsc::channel(8);
    let (old_term_tx, old_term_rx) = oneshot::channel();
    state
        .subs
        .register(9, old_tx.clone(), old_term_tx)
        .expect("first registration");
    let old = SubscriptionHandle::new(
        9,
        old_rx,
        old_tx.downgrade(),
        state.subs.clone(),
        old_term_rx,
    );

    let (new_tx, mut new_rx) = mpsc::channel(8);
    let (new_term_tx, mut new_term_rx) = oneshot::channel();
    state
        .subs
        .register(9, new_tx.clone(), new_term_tx)
        .expect("replacement registration");
    drop(old);

    state.subs.route(envelope(9, 1));
    assert_eq!(new_rx.try_recv().expect("replacement route remains").seq, 1);
    state.shutdown(CloseCause::PeerEof);
    assert_eq!(
        new_term_rx.try_recv(),
        Ok(SubEnd::Connection(CloseCause::PeerEof))
    );
}

#[tokio::test]
async fn registration_after_shutdown_yields_terminated_handle_without_residue() {
    let state = Lifecycle::new();
    state.shutdown(CloseCause::PeerEof);
    let (tx, rx) = mpsc::channel(8);
    let (term_tx, term_rx) = oneshot::channel();
    assert!(matches!(
        state.subs.register(12, tx.clone(), term_tx),
        Err(CloseCause::PeerEof)
    ));
    let owner = tx.downgrade();
    drop(tx);
    let mut handle = SubscriptionHandle::new(12, rx, owner, state.subs.clone(), term_rx);
    assert!(handle.next().await.is_none());
    assert_eq!(handle.termination(), Some(CloseCause::PeerEof));
    assert_no_residue(&state);
}

/// Shutdown lands after the router passed the closed check but before its
/// map transition: the drain sees an empty map, the late transition creates
/// an early buffer that only the post-operation cleanup can remove.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn route_shutdown_between_precheck_and_apply_leaves_no_residue() {
    let state = Lifecycle::new();
    let (hook, reached, release) = HookPoint::new();
    let registry = Arc::clone(&state.subs);
    let router = tokio::spawn(async move {
        registry
            .route_test(envelope(31, 1), Some(&hook), None)
            .await;
    });
    reached.await.expect("router reached the precheck hook");
    assert!(!state.subs.contains(&31), "apply must not have run yet");
    state.shutdown(CloseCause::PeerEof);
    release.send(()).expect("release router");
    router.await.expect("router task");
    assert_no_residue(&state);
}

/// Shutdown lands after the router's map transition but before its cleanup:
/// the drain itself must remove the entry and return its budget, and the
/// cleanup must not double-release.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn route_shutdown_between_apply_and_cleanup_leaves_no_residue() {
    let state = Lifecycle::new();
    let (hook, reached, release) = HookPoint::new();
    let registry = Arc::clone(&state.subs);
    let router = tokio::spawn(async move {
        registry
            .route_test(envelope(32, 1), None, Some(&hook))
            .await;
    });
    reached.await.expect("router reached the post-apply hook");
    assert!(state.subs.contains(&32), "apply must have run");
    assert_eq!(state.subs.early_total(), 1);
    state.shutdown(CloseCause::PeerEof);
    release.send(()).expect("release router");
    router.await.expect("router task");
    assert_no_residue(&state);
}

/// Shutdown lands after registration passed the closed check but before it
/// inserted its route: the drain sees nothing, so the registration itself
/// must notice the close, remove its own entry and resolve its termination.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn registration_shutdown_before_insert_self_removes_and_terminates() {
    let state = Lifecycle::new();
    let (hook, reached, release) = HookPoint::new();
    let (tx, _rx) = mpsc::channel(8);
    let (term_tx, mut term_rx) = oneshot::channel();
    let registry = Arc::clone(&state.subs);
    let task = tokio::spawn(async move {
        registry
            .register_test(44, tx, term_tx, Some(&hook), None)
            .await
    });
    reached
        .await
        .expect("registration reached the pre-insert hook");
    assert!(!state.subs.contains(&44), "insert must not have run yet");
    state.shutdown(CloseCause::PeerEof);
    release.send(()).expect("release registration");
    assert!(matches!(
        task.await.expect("registration task"),
        Err(CloseCause::PeerEof)
    ));
    assert_eq!(
        term_rx.try_recv(),
        Ok(SubEnd::Connection(CloseCause::PeerEof))
    );
    assert_no_residue(&state);
}

/// Shutdown lands after the registration inserted its route: the drain
/// resolves the termination channel, and the registration's own recheck must
/// find nothing left to remove and must not resolve a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn registration_shutdown_after_insert_terminates_exactly_once() {
    let state = Lifecycle::new();
    let (hook, reached, release) = HookPoint::new();
    let (tx, _rx) = mpsc::channel(8);
    let (term_tx, mut term_rx) = oneshot::channel();
    let registry = Arc::clone(&state.subs);
    let task = tokio::spawn(async move {
        registry
            .register_test(45, tx, term_tx, None, Some(&hook))
            .await
    });
    reached
        .await
        .expect("registration reached the post-insert hook");
    assert!(state.subs.contains(&45), "insert must have run");
    state.shutdown(CloseCause::PeerEof);
    release.send(()).expect("release registration");
    assert!(matches!(
        task.await.expect("registration task"),
        Err(CloseCause::PeerEof)
    ));
    assert_eq!(
        term_rx.try_recv(),
        Ok(SubEnd::Connection(CloseCause::PeerEof))
    );
    assert!(term_rx.try_recv().is_err(), "terminal resolved twice");
    assert_no_residue(&state);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn route_registration_shutdown_stress_terminates_current_handles_once() {
    let state = Lifecycle::new();
    let start = Arc::new(tokio::sync::Barrier::new(4));

    let registrants = {
        let state = state.clone();
        let gate = Arc::clone(&start);
        tokio::spawn(async move {
            gate.wait().await;
            let mut handles = Vec::new();
            for id in 0..8u64 {
                let (tx, rx) = mpsc::channel(256);
                let (term_tx, term_rx) = oneshot::channel();
                let _ = state.subs.register(id, tx.clone(), term_tx);
                handles.push((
                    id,
                    SubscriptionHandle::new(id, rx, tx.downgrade(), state.subs.clone(), term_rx),
                ));
            }
            handles
        })
    };
    let routers = {
        let state = state.clone();
        let gate = Arc::clone(&start);
        tokio::spawn(async move {
            gate.wait().await;
            for seq in 0..48u64 {
                for id in 0..8u64 {
                    state.subs.route(envelope(id, seq));
                }
            }
        })
    };
    let shutdown = {
        let state = state.clone();
        let gate = Arc::clone(&start);
        tokio::spawn(async move {
            gate.wait().await;
            state.shutdown(CloseCause::PeerEof);
        })
    };
    start.wait().await;
    let handles = registrants.await.expect("registrants");
    routers.await.expect("routers");
    shutdown.await.expect("shutdown");

    let mut seen = TFxSet::default();
    for (id, mut handle) in handles {
        let mut last: Option<u64> = None;
        while let Some(env) = handle.next().await {
            assert_eq!(env.sub, id);
            assert!(seen.insert((id, env.seq)), "duplicate envelope");
            if let Some(previous) = last {
                assert!(env.seq >= previous, "per-id order regressed");
            }
            last = Some(env.seq);
        }
        assert_eq!(handle.termination(), Some(CloseCause::PeerEof));
    }
    assert_no_residue(&state);
}

#[tokio::test]
async fn renewed_closed_mark_survives_eviction_of_its_old_slot() {
    let state = Lifecycle::new();
    for id in 1..=1023u64 {
        drop(register(&state, id));
    }
    // The re-close of 1 lands in the empty slot 1023; the next close
    // displaces 1's STALE mark in slot 0 and must not touch the fresh entry.
    drop(register(&state, 1));
    drop(register(&state, 1024));
    assert!(state.subs.contains(&1), "fresh closed entry must survive");
    state.subs.route(sized(1, 4096));
    assert_eq!(state.subs.early_total(), 0, "closed id consumed an event");
    assert_eq!(state.subs.early_bytes(), 0, "closed id consumed bytes");

    // Closes slot 1, whose displaced mark names the true oldest id 2.
    drop(register(&state, 1025));
    assert!(!state.subs.contains(&2), "the oldest mark must be evicted");
    assert!(
        state.subs.contains(&1),
        "the fresh entry must not be evicted"
    );

    // The budget of early events still works for a genuinely fresh id.
    state.subs.route(envelope(2048, 1));
    assert_eq!(state.subs.early_total(), 1);
    let mut fresh = register(&state, 2048);
    assert_eq!(fresh.next().await.expect("early event").seq, 1);
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test]
async fn a_real_u64_max_id_is_evicted_like_any_other() {
    let state = Lifecycle::new();
    drop(register(&state, u64::MAX));
    // Slot 1 displaces the empty-slot value `u64::MAX`; that must not evict
    // the real id `u64::MAX` whose mark sits in slot 0.
    drop(register(&state, 1));
    assert!(state.subs.contains(&u64::MAX));
    for id in 2..=1023u64 {
        drop(register(&state, id));
    }
    // The ring wraps to slot 0 and evicts the id `u64::MAX` normally.
    drop(register(&state, 1024));
    assert!(!state.subs.contains(&u64::MAX));
    assert!(state.subs.contains(&1024));
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

fn sized(id: u64, bytes: usize) -> PushEnvelope {
    PushEnvelope {
        data: Some(vec![0; bytes]),
        ..envelope(id, 0)
    }
}

// Old code: a dropped handle left no entry, so its late events filled the
// early budget for the rest of the connection.
#[tokio::test]
async fn late_events_of_dropped_handles_do_not_use_the_early_budget() {
    let state = Lifecycle::new();
    for id in 1..=4u64 {
        drop(register(&state, id));
        for seq in 0..EARLY_BUFFER_CAP as u64 {
            state.subs.route(envelope(id, seq));
        }
    }
    assert_eq!(state.subs.early_total(), 0);
    state.subs.route(envelope(50, 7));
    let mut handle = register(&state, 50);
    assert_eq!(handle.next().await.expect("early event").seq, 7);

    // A new registration of a closed number replaces the mark.
    let mut again = register(&state, 1);
    state.subs.route(envelope(1, 9));
    assert_eq!(again.next().await.expect("live event").seq, 9);
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test]
async fn closed_marks_are_bounded_and_the_oldest_goes_first() {
    let state = Lifecycle::new();
    for id in 0..=CLOSED_MARKS_CAP as u64 {
        drop(register(&state, id));
    }
    assert_eq!(state.subs.marks_held(), CLOSED_MARKS_CAP);
    assert!(!state.subs.contains(&0));
    assert!(state.subs.contains(&1));
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

// Old code bounded only the number of events, not their bytes.
#[tokio::test]
async fn the_early_budget_counts_bytes() {
    let state = Lifecycle::new();
    let half = EARLY_BUFFER_BYTES_CAP / 2;
    state.subs.route(sized(1, half));
    state.subs.route(sized(2, half));
    assert_eq!(state.subs.early_bytes(), EARLY_BUFFER_BYTES_CAP);
    state.subs.route(sized(3, 1));
    assert!(!state.subs.contains(&3));
    assert_eq!(state.subs.early_total(), 2);
    drop(register(&state, 1));
    assert_eq!(state.subs.early_bytes(), half);
    state.subs.route(sized(3, 1));
    assert!(state.subs.contains(&3));
    state.shutdown(CloseCause::PeerEof);
    assert_eq!(state.subs.early_bytes(), 0);
}

#[tokio::test]
async fn closed_survives_full_per_key_early_buffer() {
    let state = Lifecycle::new();
    for seq in 0..EARLY_BUFFER_CAP as u64 {
        state.subs.route(envelope(800, seq));
    }
    state.subs.route(closed_envelope(800));
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_CAP);
    assert_eq!(state.subs.early_bytes(), EARLY_BUFFER_CAP * 8);
    assert_eq!(state.subs.terminal_only(), 0);
    let (tx, mut rx) = mpsc::channel(EARLY_BUFFER_CAP);
    let (term_tx, mut term_rx) = oneshot::channel();
    state
        .subs
        .register(800, tx, term_tx)
        .expect("open registration");
    for seq in 0..EARLY_BUFFER_CAP as u64 {
        let event = rx.try_recv().expect("buffered event");
        assert_eq!(
            (event.push, event.sub, event.seq),
            (PushKind::Event, 800, seq)
        );
    }
    assert!(matches!(
        rx.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
    assert!(matches!(
        term_rx.try_recv(),
        Ok(SubEnd::ServerClosed(PushEnvelope {
            push: PushKind::Closed,
            sub: 800,
            ..
        }))
    ));
    assert_eq!(state.subs.early_total(), 0);
    assert_eq!(state.subs.early_bytes(), 0);
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

#[tokio::test]
async fn closed_survives_full_aggregate_early_buffer() {
    let state = Lifecycle::new();
    for id in 0..EARLY_BUFFER_TOTAL_CAP as u64 {
        state.subs.route(envelope(id, 0));
    }
    state.subs.route(closed_envelope(99_999));
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_TOTAL_CAP);
    assert!(state.subs.contains(&99_999));
    assert_eq!(state.subs.terminal_only(), 1);
    let (tx, mut rx) = mpsc::channel(1);
    let (term_tx, mut term_rx) = oneshot::channel();
    state
        .subs
        .register(99_999, tx, term_tx)
        .expect("open registration");
    assert!(matches!(
        rx.try_recv(),
        Ok(PushEnvelope {
            push: PushKind::Closed,
            sub: 99_999,
            ..
        })
    ));
    assert!(matches!(
        rx.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
    assert!(matches!(
        term_rx.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert_eq!(state.subs.terminal_only(), 0);
    assert_eq!(state.subs.early_total(), EARLY_BUFFER_TOTAL_CAP);
    assert_eq!(state.subs.early_bytes(), EARLY_BUFFER_TOTAL_CAP * 8);
    state.shutdown(CloseCause::PeerEof);
    assert_eq!(state.subs.early_total(), 0);
    assert_eq!(state.subs.early_bytes(), 0);
}

#[tokio::test]
async fn terminal_only_ids_are_bounded_and_overflow_asks_to_close() {
    let state = Lifecycle::new();
    assert!(state.subs.route(envelope(1, 0)));
    for id in 0..CLOSED_MARKS_CAP as u64 {
        assert!(state.subs.route(closed_envelope(100_000 + id)));
    }
    assert_eq!(state.subs.terminal_only(), CLOSED_MARKS_CAP);

    let overflow_id = 200_000;
    assert!(!state.subs.route(closed_envelope(overflow_id)));
    assert!(!state.subs.contains(&overflow_id));
    assert_eq!(state.subs.terminal_only(), CLOSED_MARKS_CAP);

    // An id with buffered events still keeps its own end.
    assert!(state.subs.route(closed_envelope(1)));
    let mut handle = register(&state, 1);
    assert_eq!(handle.next().await, Some(envelope(1, 0)));
    assert_eq!(handle.next().await, Some(closed_envelope(1)));
    assert_eq!(handle.next().await, None);
    assert_eq!(state.subs.terminal_only(), CLOSED_MARKS_CAP);

    state.shutdown(CloseCause::PeerEof);
    assert_eq!(state.subs.early_total(), 0);
    assert_eq!(state.subs.early_bytes(), 0);
    assert_eq!(state.subs.terminal_only(), 0);
}

#[test]
fn dropped_pushes_are_logged_ever_more_rarely() {
    let logged: Vec<usize> = (1..=20).filter(|n| logs_drop(*n)).collect();
    assert_eq!(logged, [1, 2, 4, 8, 16]);
}

/// #2589 report point 5: old code wrote a `warn!` line for EVERY push a slow
/// reader lost; now the 1st, 2nd, 4th, 8th, 16th dropped push is logged and
/// the rest are silent.
#[test]
fn a_full_channel_is_logged_ever_more_rarely() {
    struct CountWarn(Arc<AtomicUsize>);
    impl Subscriber for CountWarn {
        fn enabled(&self, meta: &Metadata<'_>) -> bool {
            meta.level() <= &Level::WARN
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            if event.metadata().level() == &Level::WARN {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    let state = Lifecycle::new();
    // Capacity 1, prefilled: every `try_send` of the live route is a lost push.
    let (sender, _rx) = mpsc::channel(1);
    sender.try_send(envelope(1, 999)).expect("prefill");
    let (term_tx, _term_rx) = oneshot::channel();
    state
        .subs
        .register(1, sender, term_tx)
        .expect("open registration");
    let warns = Arc::new(AtomicUsize::new(0));
    tracing::subscriber::with_default(CountWarn(Arc::clone(&warns)), || {
        for seq in 0..20u64 {
            state.subs.route(envelope(1, seq));
        }
    });
    assert_eq!(warns.load(Ordering::SeqCst), 5);
}

fn closed_envelope(id: u64) -> PushEnvelope {
    PushEnvelope {
        push: PushKind::Closed,
        sub: id,
        seq: 0,
        data: None,
        gap_at: None,
    }
}

fn slow_consumer_envelope(id: u64) -> PushEnvelope {
    PushEnvelope {
        push: PushKind::SlowConsumer,
        sub: id,
        seq: 0,
        data: None,
        gap_at: None,
    }
}

/// b14/c8: a `closed` frame routed into a FULL subscription queue must not
/// be dropped like an ordinary push. The buffered events drain first, then
/// the actual preserved `closed` frame is delivered exactly once, and only
/// then the stream ends (`None`) — while the connection stays open and a
/// second subscription keeps flowing. The old code dropped the frame, so
/// the `next()` call below waited for ever on the drained queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_frame_on_full_queue_ends_the_stream_after_the_drain() {
    let state = Lifecycle::new();
    // Capacity 1, prefilled before registration: the live route starts full.
    let (tx, rx) = mpsc::channel(1);
    tx.try_send(envelope(1, 0)).expect("prefill");
    let (term_tx, term_rx) = oneshot::channel();
    state
        .subs
        .register(1, tx.clone(), term_tx)
        .expect("open registration");
    // Only the registry may hold a strong sender, or the receiver never ends.
    let owner = tx.downgrade();
    drop(tx);
    let mut first = SubscriptionHandle::new(1, rx, owner, state.subs.clone(), term_rx);
    // The queue is full: a data push is lost, but the `closed` frame retires
    // the route with the frame preserved.
    state.subs.route(envelope(1, 1));
    state.subs.route(closed_envelope(1));
    // The entry stays as a closed mark, so late pushes are not buffered.
    assert!(state.subs.contains(&1));
    state.subs.route(envelope(1, 2));

    // The connection is not closed: a second subscription still delivers.
    let mut second = register(&state, 2);
    state.subs.route(envelope(2, 7));
    assert_eq!(second.next().await, Some(envelope(2, 7)));

    // FIFO: the buffered event, then exactly one terminal frame, then the
    // end of the stream.
    assert_eq!(first.next().await, Some(envelope(1, 0)));
    let end = tokio::time::timeout(std::time::Duration::from_millis(500), first.next())
        .await
        .expect("the preserved frame must arrive; old code waited for ever");
    assert_eq!(end, Some(closed_envelope(1)));
    let over = tokio::time::timeout(std::time::Duration::from_millis(500), first.next())
        .await
        .expect("the stream must end after the single terminal frame");
    assert_eq!(over, None);
    // The connection did not end: no connection cause is recorded.
    assert_eq!(first.termination(), None);
    assert_eq!(first.next().await, None);
}

/// A server `slow_consumer` frame on a full queue is preserved in order; a
/// following `closed` frame must not replace that terminal reason.
#[tokio::test]
async fn slow_consumer_on_full_queue_is_preserved_once_before_closed() {
    let state = Lifecycle::new();
    // Capacity 1, prefilled before registration: the terminal route starts full.
    let (tx, rx) = mpsc::channel(1);
    tx.try_send(envelope(4, 0)).expect("prefill");
    let (term_tx, term_rx) = oneshot::channel();
    state
        .subs
        .register(4, tx.clone(), term_tx)
        .expect("open registration");
    let owner = tx.downgrade();
    drop(tx);
    let mut handle = SubscriptionHandle::new(4, rx, owner, state.subs.clone(), term_rx);

    state.subs.route(slow_consumer_envelope(4));
    state.subs.route(closed_envelope(4));

    assert_eq!(handle.next().await, Some(envelope(4, 0)));
    let reason = tokio::time::timeout(std::time::Duration::from_millis(500), handle.next())
        .await
        .expect("the preserved slow-consumer frame must arrive");
    assert_eq!(reason, Some(slow_consumer_envelope(4)));
    let eof = tokio::time::timeout(std::time::Duration::from_millis(500), handle.next())
        .await
        .expect("the stream must end after the single terminal frame");
    assert_eq!(eof, None);
    assert_eq!(handle.termination(), None);

    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

/// A `closed` frame that arrives before registration must not leave the
/// route live for ever: the registration flushes the buffered frames in
/// FIFO order, then retires the route like `send_live`, so the stream ends
/// (`next()` → `None`) with the budget fully released. Old code kept the
/// route live after the flush, so the final `next()` waited for ever.
#[tokio::test]
async fn an_early_closed_frame_ends_the_stream_right_after_registration() {
    let state = Lifecycle::new();
    state.subs.route(envelope(7, 0));
    state.subs.route(closed_envelope(7));
    // Ignore duplicate Closed frames and late events. Only the first event
    // counts against the ordinary early budget.
    state.subs.route(closed_envelope(7));
    state.subs.route(envelope(7, 1));
    assert_eq!(state.subs.early_total(), 1);
    let mut handle = register(&state, 7);
    assert_eq!(
        state.subs.early_total(),
        0,
        "flush releases the full budget"
    );
    assert_eq!(handle.next().await, Some(envelope(7, 0)));
    assert_eq!(handle.next().await, Some(closed_envelope(7)));
    assert_eq!(handle.termination(), None);
    // Old code hung here: the registry held the sender for ever.
    assert_eq!(handle.next().await, None);
    assert_eq!(state.subs.marks_held(), 1, "the route was retired");
    state.subs.route(envelope(7, 2));
    assert_eq!(state.subs.early_total(), 0, "closed mark buffers nothing");
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

/// A lone early `closed` frame (no data frames buffered before it) ends the
/// stream right behind itself.
#[tokio::test]
async fn a_lone_early_closed_frame_ends_the_stream_after_registration() {
    let state = Lifecycle::new();
    state.subs.route(closed_envelope(8));
    assert_eq!(state.subs.early_total(), 0);
    assert_eq!(state.subs.terminal_only(), 1);
    let mut handle = register(&state, 8);
    assert_eq!(state.subs.early_total(), 0);
    assert_eq!(state.subs.terminal_only(), 0);
    assert_eq!(handle.next().await, Some(closed_envelope(8)));
    assert_eq!(handle.termination(), None);
    // Old code hung here: the registry held the sender for ever.
    assert_eq!(handle.next().await, None);
    state.shutdown(CloseCause::PeerEof);
    assert_no_residue(&state);
}

/// The neighbouring path must not change: with room in the queue the
/// `closed` frame still flows through the channel like any push, and the
/// stream ends right behind it without touching the terminal channel.
#[tokio::test]
async fn a_closed_frame_with_queue_room_flows_through_the_channel() {
    let state = Lifecycle::new();
    let mut handle = register(&state, 3);
    state.subs.route(envelope(3, 0));
    state.subs.route(closed_envelope(3));
    assert_eq!(handle.next().await, Some(envelope(3, 0)));
    assert_eq!(handle.next().await, Some(closed_envelope(3)));
    assert_eq!(handle.termination(), None);
    // The route was retired behind the frame: the stream ends instead of
    // waiting for ever (old code kept the route live for ever).
    assert_eq!(handle.next().await, None);
}
