use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::task::noop_waker;
use shamir_storage::error::DbError;
use tokio::runtime::Builder;

use crate::group_commit::GroupCommit;

/// Regression for rust-intel B3 #2: if the leader TASK ITSELF is destroyed
/// while holding leadership (real Tokio runtime shutdown), the next `run()`
/// on the same `Arc<GroupCommit>` must not hang forever waiting for a leader
/// that no longer exists.
///
/// Fix: the leader task owns the sole sender of a lifetime `watch` channel;
/// the state keeps a receiver. Task destruction closes the channel: a caller
/// waiting on the dead leader gets an error, and the next `run()` clears the
/// stale entry and elects a fresh leader.
///
/// Fully synchronous: two SEQUENTIAL current-thread runtimes, the follower
/// is manually polled once to `Pending` (registered behind the live leader),
/// then runtime 1 is dropped — aborting the leader task — and the follower
/// is driven to its error, then a fresh run succeeds, on runtime 2. No
/// threads, no sleeping.
#[test]
fn destroyed_leader_does_not_hang_and_recovers() {
    let gc = Arc::new(GroupCommit::new());
    let flush_started = Arc::new(tokio::sync::Notify::new());
    let flush_count = Arc::new(AtomicUsize::new(0));

    // Runtime 1: elect a leader whose flush body parks forever.
    let gc1 = Arc::clone(&gc);
    let fs = Arc::clone(&flush_started);
    let fc = Arc::clone(&flush_count);
    let rt1 = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime 1 builds");
    rt1.block_on(async move {
        tokio::spawn(gc1.run(move || {
            let fs = Arc::clone(&fs);
            let fc = Arc::clone(&fc);
            async move {
                fc.fetch_add(1, Ordering::SeqCst);
                fs.notify_one();
                // Park: destroyed with the runtime below, mid-flush.
                std::future::pending::<()>().await;
                Ok(())
            }
        }));
        flush_started.notified().await;
    });
    // block_on returned; the leader task stays parked inside runtime 1.

    // The follower registers behind the LIVE leader and parks: poll it once
    // to Pending with a no-op waker (no runtime needed for registration).
    let fc2 = Arc::clone(&flush_count);
    let mut follower = Box::pin(Arc::clone(&gc).run(move || {
        let fc = Arc::clone(&fc2);
        async move {
            fc.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }));
    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);
    assert!(
        matches!(follower.as_mut().poll(&mut cx), Poll::Pending),
        "the follower must park behind the live leader, not complete"
    );

    // Destroy the leader for real: dropping runtime 1 aborts the leader task
    // and closes its lifetime watch — the runtime-shutdown destruction event.
    drop(rt1);
    let rt2 = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime 2 builds");
    // The closed lifetime watch ends the follower's wait with an ERROR: the
    // destroyed leader's flush never completed, so its durability outcome is
    // unknown (before the fix this hung forever).
    let stranded = rt2.block_on(&mut follower);
    assert!(
        matches!(&stranded, Err(DbError::Internal(msg)) if msg.contains("leader task lost")),
        "a waiter whose leader was destroyed must get an error, got {stranded:?}"
    );

    // A separate fresh run on the same Arc must succeed: it clears the stale
    // leader entry and elects a new leader — never a parallel flush — and its
    // flush increments the count.
    assert_eq!(
        flush_count.load(Ordering::SeqCst),
        1,
        "the destroyed leader's single parked flush is the only one so far"
    );
    let gc3 = Arc::clone(&gc);
    let fc3 = Arc::clone(&flush_count);
    let recovered = rt2.block_on(async move {
        gc3.run(move || {
            let fc = Arc::clone(&fc3);
            async move {
                fc.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        })
        .await
    });
    assert!(
        recovered.is_ok(),
        "a fresh run() after leader destruction must succeed, got {recovered:?}"
    );
    assert_eq!(
        flush_count.load(Ordering::SeqCst),
        2,
        "the fresh run must have flushed exactly once more"
    );
    assert!(
        !rt2.block_on(gc.is_leader_busy()),
        "leadership must be released after recovery"
    );
}
