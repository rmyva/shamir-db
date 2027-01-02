//! Isolated tests of the Tokio semaphore gate used by argon2id.

use super::{
    acquire_argon2id_permit, argon2id_with_permit, try_acquire_argon2id_permit,
    ARGON2ID_CONCURRENCY_CAP,
};
use shamir_types::types::value::QueryValue;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::task::Poll;

#[test]
fn try_acquire_bounds_at_cap_and_reuses_dropped_place() {
    let cap = ARGON2ID_CONCURRENCY_CAP as usize;
    let mut held = Vec::with_capacity(cap);
    for _ in 0..cap {
        held.push(try_acquire_argon2id_permit().expect("place available up to cap"));
    }
    assert!(
        try_acquire_argon2id_permit().is_none(),
        "gate must refuse once cap is reached"
    );
    held.pop();
    let reacquired = try_acquire_argon2id_permit().expect("dropped place must be obtainable");
    drop(reacquired);
    drop(held);
}

#[tokio::test]
async fn async_waiter_polls_pending_when_full_and_drop_does_not_leak_place() {
    let cap = ARGON2ID_CONCURRENCY_CAP as usize;
    let mut held = Vec::with_capacity(cap);
    for _ in 0..cap {
        held.push(try_acquire_argon2id_permit().expect("place available up to cap"));
    }

    let mut waiter = Box::pin(acquire_argon2id_permit());
    let first_poll = std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await;
    assert!(
        first_poll.is_pending(),
        "waiter must yield Pending when all places are held"
    );
    drop(waiter);

    held.pop();
    let freed = try_acquire_argon2id_permit().expect("freed place must be obtainable");
    drop(freed);
    drop(held);

    let mut all = Vec::with_capacity(cap);
    for _ in 0..cap {
        all.push(try_acquire_argon2id_permit().expect("all places must be free"));
    }
    assert!(try_acquire_argon2id_permit().is_none());
    drop(all);
}

#[test]
fn panic_unwinds_held_permit() {
    let cap = ARGON2ID_CONCURRENCY_CAP as usize;
    assert!(cap >= 1);
    let mut held = Vec::with_capacity(cap - 1);
    for _ in 0..(cap - 1) {
        held.push(try_acquire_argon2id_permit().expect("place available"));
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _last = try_acquire_argon2id_permit().expect("last place available");
        panic!("injected work panic");
    }));
    assert!(result.is_err());

    let reacquired = try_acquire_argon2id_permit().expect("unwound permit must be returned");
    drop(reacquired);
    drop(held);
}

#[test]
fn argon2id_with_permit_releases_place_after_compute() {
    let cap = ARGON2ID_CONCURRENCY_CAP as usize;
    let permit = try_acquire_argon2id_permit().expect("place available");
    let args = [
        QueryValue::Bin(b"pw".to_vec()),
        QueryValue::Bin(b"0123456789abcdef".to_vec()),
        QueryValue::Int(8),
        QueryValue::Int(1),
        QueryValue::Int(1),
        QueryValue::Int(8),
    ];
    let digest = argon2id_with_permit(&args, permit).expect("argon2id_with_permit succeeds");
    assert!(matches!(digest, QueryValue::Bin(b) if b.len() == 8));

    let mut all = Vec::with_capacity(cap);
    for _ in 0..cap {
        all.push(try_acquire_argon2id_permit().expect("all places must be free after return"));
    }
    assert!(try_acquire_argon2id_permit().is_none());
    drop(all);
}
