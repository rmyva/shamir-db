use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::executor::block_on;
use futures::poll;
use tokio::sync::oneshot;
use tokio::task::yield_now;

use crate::support::guards::owned_write::OwnedWrite;

/// Neither work that is ready at once nor work that waits needs a task while
/// its caller stays: there is no runtime here to start one on.
#[test]
fn a_caller_that_stays_needs_no_task() {
    assert_eq!(block_on(OwnedWrite::new(async { 1 })), 1);
    let (send, receive) = oneshot::channel();
    let sender = std::thread::spawn(move || send.send(2).unwrap());
    assert_eq!(
        block_on(OwnedWrite::new(async move { receive.await.unwrap() })),
        2
    );
    sender.join().unwrap();
}

#[tokio::test]
async fn a_caller_that_leaves_hands_the_rest_over() {
    let (go, gate) = oneshot::channel::<()>();
    let (done, finished) = oneshot::channel();
    let mut write = OwnedWrite::new(async move {
        gate.await.unwrap();
        done.send(()).unwrap();
    });
    assert!(poll!(&mut write).is_pending());
    drop(write);
    go.send(()).unwrap();
    finished
        .await
        .expect("the rest of the write runs to its end");
}

#[tokio::test]
async fn work_that_never_began_does_not_begin_in_drop() {
    let ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    drop(OwnedWrite::new(async move {
        flag.store(true, Ordering::Release);
    }));
    yield_now().await;
    assert!(!ran.load(Ordering::Acquire));
    assert_eq!(Arc::strong_count(&ran), 1, "the work is gone");
}

/// What the work owns drops in the panic, as an armed version guard must.
#[tokio::test]
async fn work_that_panics_is_not_handed_over() {
    let owned = Arc::new(());
    let held = Arc::clone(&owned);
    let (go, gate) = oneshot::channel::<()>();
    let mut write = Box::pin(OwnedWrite::new(async move {
        let _held = held;
        gate.await.unwrap();
        panic!("work failed");
    }));
    assert!(poll!(&mut write).is_pending());
    go.send(()).unwrap();
    let polled = catch_unwind(AssertUnwindSafe(|| block_on(&mut write)));
    assert!(polled.is_err());
    assert_eq!(Arc::strong_count(&owned), 1);
    drop(write);
    yield_now().await;
}
