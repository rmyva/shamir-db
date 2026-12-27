use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use super::{
    run_with_guard_slot, stash_serialized_response, take_stashed_serialized_response, ByteBudget,
    RESPONSE_BUDGET_WAIT,
};

#[derive(Default)]
struct WakeFlag(AtomicBool);

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn contended_acquires_are_counted_until_dropped_or_admitted() {
    let budget = ByteBudget::new(Some(10));
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(full) = pin!(budget.acquire(10)).poll(&mut cx) else {
        panic!("acquire must be ready when the budget is empty");
    };
    assert_eq!(budget.waiters(), 0);

    let mut remaining = pin!(budget.acquire(4));
    assert!(remaining.as_mut().poll(&mut cx).is_pending());
    assert_eq!(budget.waiters(), 1);
    {
        let mut dropped = pin!(budget.acquire(4));
        assert!(dropped.as_mut().poll(&mut cx).is_pending());
        assert_eq!(budget.waiters(), 2);
    }
    assert_eq!(budget.waiters(), 1);
    assert_eq!(budget.used(), 10);

    let woke = Arc::new(WakeFlag::default());
    let waker = Waker::from(Arc::clone(&woke));
    let mut cx = Context::from_waker(&waker);
    assert!(remaining.as_mut().poll(&mut cx).is_pending());
    assert_eq!(budget.waiters(), 1);
    assert!(!woke.0.load(Ordering::Relaxed));
    drop(full);
    assert!(
        woke.0.load(Ordering::Relaxed),
        "release must wake the waiter"
    );

    let Poll::Ready(guard) = remaining.as_mut().poll(&mut cx) else {
        panic!("woken acquire must be ready after release");
    };
    assert_eq!(budget.waiters(), 0);
    assert_eq!(budget.used(), 4);
    drop(guard);
    assert_eq!(budget.used(), 0);
}

#[test]
fn unbounded_acquires_are_ready_without_accounting() {
    let budget = ByteBudget::unbounded();
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(first) = pin!(budget.acquire(usize::MAX)).poll(&mut cx) else {
        panic!("unbounded acquire must be ready");
    };
    let Poll::Ready(second) = pin!(budget.acquire(usize::MAX)).poll(&mut cx) else {
        panic!("unbounded acquire must be ready while another guard is held");
    };
    assert_eq!(budget.cap(), None);
    assert_eq!(budget.waiters(), 0);
    assert_eq!(budget.used(), 0);
    drop((first, second));
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn serialized_reply_stash_roundtrips_numeric_bytes_once() {
    run_with_guard_slot(async {
        stash_serialized_response(b"numeric-reply".to_vec());
        assert_eq!(
            take_stashed_serialized_response(),
            Some(b"numeric-reply".to_vec()),
        );
        assert!(take_stashed_serialized_response().is_none());
    })
    .await;
}

#[tokio::test]
async fn serialized_reply_stash_outside_scope_is_a_noop() {
    stash_serialized_response(b"dropped".to_vec());
    assert!(take_stashed_serialized_response().is_none());
}

#[tokio::test]
async fn growth_is_refused_instead_of_waiting_on_another_holder() {
    let budget = ByteBudget::new(Some(100));
    let first = budget.acquire(10).await;
    let second = budget.acquire(10).await;
    let first_growth = budget.growth(&first, 100, true).expect("bounded");
    let second_growth = budget.growth(&second, 100, true).expect("bounded");

    assert!(first_growth.cover(80));
    // Both hold a part and want more: the answer is immediate, not a wait.
    assert!(!second_growth.cover(40));
    assert_eq!(budget.used(), 90);

    drop(first_growth);
    drop(first);
    assert!(second_growth.cover(40));
    assert_eq!(budget.used(), 40);
    drop(second_growth);
    drop(second);
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn sole_holder_grows_past_the_cap_and_absorb_releases_once() {
    let budget = ByteBudget::new(Some(100));
    let mut guard = budget.acquire(10).await;
    let growth = budget.growth(&guard, 500, true).expect("bounded");
    assert!(growth.cover(300));
    guard.absorb(&growth);
    drop(growth);
    assert_eq!(budget.used(), guard.bytes_reserved());
    assert!(guard.bytes_reserved() >= 300);
    drop(guard);
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn growth_after_effects_is_counted_over_the_cap() {
    let budget = ByteBudget::new(Some(100));
    let _other = budget.acquire(90).await;
    let guard = budget.acquire(10).await;
    let growth = budget.growth(&guard, 500, false).expect("bounded");
    assert!(growth.cover(60));
    assert_eq!(budget.used(), 150);
}

#[test]
fn one_session_cannot_hold_the_whole_reply_budget() {
    let budget = ByteBudget::new(Some(400));
    let hog = [1u8; 32];
    let competing = [2u8; 32];
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(held) = pin!(budget.acquire_for_session(hog, 200)).poll(&mut cx) else {
        panic!("a session must get its half of the reply budget");
    };
    let Poll::Ready(other) = pin!(budget.acquire_for_session(competing, 100)).poll(&mut cx) else {
        panic!("a competing session must still get its share");
    };
    let mut more = pin!(budget.acquire_for_session(hog, 10));
    assert!(more.as_mut().poll(&mut cx).is_pending());
    drop(other);
    // The share is still full while the hog keeps its first reservation.
    assert!(more.as_mut().poll(&mut cx).is_pending());
    drop(held);
    let Poll::Ready(extra) = more.as_mut().poll(&mut cx) else {
        panic!("a release must unblock the waiting session's next reply");
    };
    assert_eq!(budget.used(), 10);
    drop(extra);
    assert_eq!(budget.used(), 0);
}

#[test]
fn an_oversized_single_reservation_is_admitted_while_the_session_holds_nothing() {
    let budget = ByteBudget::new(Some(400));
    let session = [3u8; 32];
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(oversized) = pin!(budget.acquire_for_session(session, 350)).poll(&mut cx)
    else {
        panic!("a single oversized reply must not wedge the gate");
    };
    let mut second = pin!(budget.acquire_for_session(session, 10));
    assert!(second.as_mut().poll(&mut cx).is_pending());
    drop(oversized);
    let Poll::Ready(guard) = second.as_mut().poll(&mut cx) else {
        panic!("release must free the session's line");
    };
    drop(guard);
    assert_eq!(budget.used(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_session_waiting_past_its_share_is_refused_after_the_deadline() {
    let budget = ByteBudget::new(Some(400));
    let hog = [4u8; 32];
    let competing = [5u8; 32];
    let _held = budget.acquire_for_session(hog, 200).await;
    let _other = budget.acquire_for_session(competing, 200).await;
    let started = tokio::time::Instant::now();
    assert!(
        budget
            .acquire_for_session_within(hog, 10, RESPONSE_BUDGET_WAIT)
            .await
            .is_none(),
        "a full share must refuse after the bounded wait",
    );
    assert!(started.elapsed() >= RESPONSE_BUDGET_WAIT);
}

#[tokio::test]
async fn refusable_growth_stays_inside_the_session_share() {
    // cap 400, share 200: a below-share base of 100 may grow to exactly the
    // share (but one byte beyond it refuses and charges nothing); the
    // hog's own next byte then WAITS while the competitor fits its half;
    // releasing the competitor and the growth restores the hog's exact
    // remaining 100, and everything drains.
    let budget = ByteBudget::new(Some(400));
    let hog = [6u8; 32];
    let competitor = [7u8; 32];
    let mut cx = Context::from_waker(Waker::noop());

    let guard = budget.acquire_for_session(hog, 100).await;
    let growth = budget.growth(&guard, 400, true).expect("bounded");

    // Incremental growth exactly up to the session's share is admitted.
    assert!(growth.cover(200), "growth up to the share must be admitted");
    assert_eq!(budget.used(), 200, "growth charged up to the share");

    // Old over-share check restored: growth one byte (and ten bytes)
    // beyond the share refuses and charges NOTHING.
    assert!(!growth.cover(201), "one byte past the share must refuse");
    assert!(!growth.cover(210), "ten bytes past the share must refuse");
    assert_eq!(budget.used(), 200, "refused growth charged nothing");

    // The hog's own next BYTE now waits (the share is fully occupied).
    // Owning Box::pin: dropping it cancels the wait and releases the lease.
    // Mutation note: a missing session-ledger charge leaves `mine` at the
    // base 100 (NOT 0) - then 100 + 1 <= 200 admits, this pending
    // assertion fails, and the mutation is caught.
    let mut waiting = Box::pin(budget.acquire_for_session(hog, 1));
    assert!(
        waiting.as_mut().poll(&mut cx).is_pending(),
        "a share-spent session's next byte must wait"
    );
    assert_eq!(budget.used(), 200);
    drop(waiting);

    // The competitor still fits its half of the cap while the hog waits.
    // Manual poll: on a regression the failure is prompt, not a hang.
    let mut other = Box::pin(budget.acquire_for_session(competitor, 200));
    let Poll::Ready(other) = other.as_mut().poll(&mut cx) else {
        panic!("the competitor's half must be admitted without waiting");
    };
    assert_eq!(budget.used(), 400);

    // Releasing the competitor and the growth restores the hog's EXACT
    // original remaining capacity (share 200 - base 100 = 100): a separate
    // acquisition of exactly those 100 bytes admits, and everything drains.
    drop(other);
    drop(growth);
    let mut exact = Box::pin(budget.acquire_for_session(hog, 100));
    let Poll::Ready(extra) = exact.as_mut().poll(&mut cx) else {
        panic!("the release must restore the session's exact remaining capacity");
    };
    assert_eq!(budget.used(), 200, "100 base + 100 exact remaining");

    drop(extra);
    drop(exact);
    drop(guard);
    assert_eq!(budget.used(), 0);
}

/// A zero-byte keyed acquisition holds nothing, leaves no ledger line, and
/// never disturbs the share: the full share stays available afterwards.
#[test]
fn zero_byte_keyed_acquisition_holds_nothing_and_leaves_no_line() {
    let budget = ByteBudget::new(Some(8));
    let session = [8u8; 32];
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(zero) = pin!(budget.acquire_for_session(session, 0)).poll(&mut cx) else {
        panic!("a zero-byte reservation must be admitted");
    };
    assert_eq!(budget.used(), 0);
    drop(zero);

    // The whole share is still available: no phantom line shrank it.
    let Poll::Ready(full) = pin!(budget.acquire_for_session(session, 4)).poll(&mut cx) else {
        panic!("the share must be untouched by a zero-byte reservation");
    };
    drop(full);
    assert_eq!(budget.used(), 0);
}

/// Strict growth refuses overflow instead of saturating: a `usize::MAX`
/// growth charges nothing, keeps the guard's bytes intact, and leaves the
/// share available for exact growth.
#[tokio::test]
async fn checked_growth_refuses_overflow_and_overshare() {
    let budget = ByteBudget::new(Some(8));
    let session = [9u8; 32];
    let mut guard = budget.acquire_for_session(session, 4).await;
    assert!(!guard.grow_checked(usize::MAX), "overflow must refuse");
    assert_eq!(budget.used(), 4, "overflow charged nothing");
    assert!(!guard.grow_checked(1), "growth past the share must refuse");
    assert!(guard.grow_checked(0), "a zero-byte growth is a no-op");
    assert_eq!(budget.used(), 4);
}

/// Strict growth from a zero line: zero-byte charges and a refused
/// over-share growth leave NO session ledger entry — the whole share stays
/// available to the same session afterwards.
#[tokio::test]
async fn strict_growth_and_zero_charges_leave_no_ledger_entry() {
    let budget = ByteBudget::new(Some(8));
    let session = [0x0A; 32];
    let mut guard = budget.acquire_for_session(session, 0).await;
    assert_eq!(budget.used(), 0, "a zero-byte reservation holds nothing");
    assert!(
        !budget.inner.sessions.contains_sync(&session),
        "a zero-byte acquisition must not open a ledger entry"
    );
    assert!(guard.grow_checked(0), "zero growth is a no-op");
    assert_eq!(budget.used(), 0);
    // Share = 4: one byte past it refuses STRICTLY, even from a zero line.
    assert!(!guard.grow_checked(5), "an over-share growth must refuse");
    assert_eq!(budget.used(), 0, "a refused growth charges nothing");
    // Direct ledger check: zero charges and refused growths left no entry.
    assert!(
        !budget.inner.sessions.contains_sync(&session),
        "no session ledger entry may survive zero or refused charges"
    );

    // No ledger entry: the whole share is still available to this session.
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(full) = pin!(budget.acquire_for_session(session, 4)).poll(&mut cx) else {
        panic!("the share must be untouched by zero and refused growths");
    };
    assert_eq!(budget.used(), 4);
    drop(full);
    drop(guard);
    assert_eq!(budget.used(), 0);
}

/// `try_acquire_for_session` is STRICT and never waits: no empty-budget
/// escape past the cap, no zero-line escape past the share — `None` comes
/// back immediately on every refusal, and a admitted reservation is a
/// normal RAII guard.
#[test]
fn strict_try_acquire_for_session_refuses_without_escapes() {
    let budget = ByteBudget::new(Some(8));
    let session = [0x0Bu8; 32];

    // Over-share from a ZERO line: the waiting keyed path admits this via
    // its escape; the strict nonwaiting path must refuse, immediately.
    assert!(
        budget.try_acquire_for_session(session, 5).is_none(),
        "an over-share reservation must refuse even from a zero line"
    );
    // Over-cap on a fully drained budget: no empty-budget escape either.
    assert!(
        budget.try_acquire_for_session(session, 100).is_none(),
        "an over-cap reservation must refuse even while the budget is empty"
    );
    assert_eq!(budget.used(), 0, "every refusal must charge nothing");

    // A fitting reservation is admitted as a plain RAII guard.
    let guard = budget
        .try_acquire_for_session(session, 4)
        .expect("a fitting reservation must be admitted");
    assert_eq!(guard.bytes_reserved(), 4);
    assert_eq!(budget.used(), 4);
    // Same-session growth past the share refuses without waiting.
    assert!(budget.try_acquire_for_session(session, 1).is_none());
    // Another session's fitting reservation is independent of the share.
    let other = budget
        .try_acquire_for_session([0x0Cu8; 32], 4)
        .expect("another session must get its own share");
    assert_eq!(budget.used(), 8);

    drop(guard);
    assert_eq!(budget.used(), 4, "the guard must release only its bytes");
    drop(other);
    assert_eq!(budget.used(), 0);
}

/// Unbounded and zero-byte cases are harmless: an unbounded budget admits
/// anything without accounting, and a zero-byte charge holds nothing and
/// leaves no session ledger line.
#[test]
fn strict_try_acquire_unbounded_and_zero_are_harmless() {
    let session = [0x0Bu8; 32];

    // Unbounded: no cap, no accounting, any bytes succeed immediately.
    let unbounded = ByteBudget::unbounded();
    let guard = unbounded
        .try_acquire_for_session(session, usize::MAX)
        .expect("an unbounded budget must admit anything");
    assert_eq!(guard.bytes_reserved(), 0, "unbounded holds nothing");
    assert_eq!(unbounded.used(), 0);
    drop(guard);
    assert_eq!(unbounded.used(), 0);

    // Zero bytes on a bounded budget: admitted, holds nothing, and the
    // session's full share stays available afterwards (no ledger line).
    let budget = ByteBudget::new(Some(8));
    let zero = budget
        .try_acquire_for_session(session, 0)
        .expect("a zero-byte reservation must be admitted");
    assert_eq!(budget.used(), 0);
    assert!(
        !budget.inner.sessions.contains_sync(&session),
        "a zero-byte charge must leave no ledger line"
    );
    let full = budget
        .try_acquire_for_session(session, 4)
        .expect("the full share must stay available after a zero charge");
    assert_eq!(budget.used(), 4);
    drop((zero, full));
    assert_eq!(budget.used(), 0);
}

/// A saturated gate refuses strictly with no waiters and no ledger residue:
/// three independent sessions fill the cap (share = cap / 2), a third is
/// refused until room is released, and every drop cleans its line.
#[test]
fn strict_try_acquire_refuses_saturation_without_waiters_or_residue() {
    let budget = ByteBudget::new(Some(12));
    let (a, b, c) = ([0x0Bu8; 32], [0x0Cu8; 32], [0x0Du8; 32]);

    let first = budget
        .try_acquire_for_session(a, 6)
        .expect("session A must get its share");
    let second = budget
        .try_acquire_for_session(b, 6)
        .expect("session B must get its share");
    assert_eq!(budget.used(), 12, "the cap is saturated");

    // Saturated: over-cap and even one byte refuse, registering no waiter.
    assert!(budget.try_acquire_for_session(c, 6).is_none());
    assert!(budget.try_acquire_for_session(c, 1).is_none());
    assert_eq!(budget.waiters(), 0, "a strict refusal must never wait");

    drop(first);
    let third = budget
        .try_acquire_for_session(c, 6)
        .expect("a release must free room for session C");
    drop((second, third));
    assert_eq!(budget.used(), 0);
    for s in [a, b, c] {
        assert!(
            !budget.inner.sessions.contains_sync(&s),
            "no ledger line may survive a fully released reservation"
        );
    }
}
