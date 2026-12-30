//! #2836 — a wait that ends when nobody wants its result any more.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::poll;

use crate::CancelHandle;

/// A commit claim refuses the cancellation, and the wait of a request that has
/// claimed must end all the same.
#[tokio::test]
async fn a_wait_ends_with_the_request() {
    for (claimed, abandoned) in [(false, false), (false, true), (true, true)] {
        let request = CancelHandle::default();
        assert!(!claimed || request.try_commit());
        let mut wait = pin!(request.wait_given_up());
        assert!(poll!(wait.as_mut()).is_pending());
        if abandoned {
            request.abandon();
        } else {
            request.try_cancel().unwrap();
        }
        assert!(poll!(wait.as_mut()).is_ready(), "{claimed} {abandoned}");
        // Also for one that begins after it.
        assert!(poll!(pin!(request.wait_given_up())).is_ready());
    }
}

/// A server that stops tells no request about it: the wait asks now and then.
#[tokio::test(start_paused = true)]
async fn a_wait_ends_when_the_probe_says_so() {
    let request = CancelHandle::default();
    let stopped = Arc::new(AtomicBool::new(false));
    let probe = Arc::clone(&stopped);
    request.abandon_when(move || probe.load(Ordering::Acquire));
    let mut wait = pin!(request.wait_given_up());
    tokio::select! {
        biased;
        () = wait.as_mut() => panic!("nobody gave the request up"),
        () = tokio::time::sleep(Duration::from_secs(10)) => {}
    }
    stopped.store(true, Ordering::Release);
    wait.await;
}
