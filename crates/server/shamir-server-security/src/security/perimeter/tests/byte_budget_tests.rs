use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use super::{
    run_with_guard_slot, stash_serialized_response, take_stashed_serialized_response, ByteBudget,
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
