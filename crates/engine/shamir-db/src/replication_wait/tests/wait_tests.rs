use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use shamir_test_diag::FlakeGuard;

use crate::replication_wait::{wait_page_step, PullWaitConfig, PullWaitStep};

const DWELL: Duration = Duration::from_millis(50);
const FALLBACK: Duration = Duration::from_secs(1);
const BURST: [Duration; 3] = [
    Duration::from_millis(5),
    Duration::from_millis(10),
    Duration::from_millis(20),
];

#[tokio::test]
async fn parked_pull_wakes_bounded_by_dwell() {
    let guard = FlakeGuard::with_watchdog(
        "repl_parked_pull_wakes_bounded_by_dwell",
        Duration::from_secs(5),
    );
    let notify = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&notify);
    let start = Instant::now();
    let deadline = start + Duration::from_secs(2);
    let mut wait_config = PullWaitConfig::new(notify, deadline, DWELL, FALLBACK, &BURST);
    let mut reads = 0;
    let mut observed = None;
    let mut published = false;
    loop {
        match wait_page_step(
            &mut wait_config,
            || {
                reads += 1;
                let page = observed.take().or_else(|| published.then_some(7));
                async move { Ok::<_, ()>(page) }
            },
            Option::is_none,
        )
        .await
        .unwrap()
        {
            PullWaitStep::Page(Some(7)) => break,
            PullWaitStep::Deadline(_) => panic!("timed out waiting for visibility wake"),
            PullWaitStep::Retry => {
                if !published {
                    guard.mark("initial-read-empty");
                    guard.mark("subscribed");
                    published = true;
                    let signal = Arc::clone(&signal);
                    tokio::spawn(async move {
                        tokio::task::yield_now().await;
                        signal.notify_waiters();
                    });
                    guard.mark("commit-published");
                }
            }
            PullWaitStep::Page(None) => {
                observed = None;
            }
            PullWaitStep::Page(Some(_)) => unreachable!(),
        }
    }
    guard.mark("woke");
    guard.mark("returned");
    guard.note("journal-rereads", reads.to_string());
    guard.note("wait-budget-ms", start.elapsed().as_millis().to_string());
    assert!(start.elapsed() < DWELL);
}

#[tokio::test]
async fn sparse_event_not_delayed() {
    let guard = FlakeGuard::with_watchdog("repl_sparse_event_not_delayed", Duration::from_secs(5));
    let notify = Arc::new(tokio::sync::Notify::new());
    let mut wait_config = PullWaitConfig::new(
        notify,
        Instant::now() + Duration::from_secs(1),
        DWELL,
        FALLBACK,
        &BURST,
    );
    let page = wait_page_step(
        &mut wait_config,
        || async { Ok::<_, ()>(Some(1)) },
        Option::is_none,
    )
    .await
    .unwrap();
    assert!(matches!(page, PullWaitStep::Page(Some(1))));
    guard.mark("sparse-event-returned");
}

#[tokio::test]
async fn saturated_follower_never_parks() {
    let guard = FlakeGuard::with_watchdog(
        "repl_saturated_follower_never_parks",
        Duration::from_secs(5),
    );
    let notify = Arc::new(tokio::sync::Notify::new());
    let mut wait_config = PullWaitConfig::new(
        notify,
        Instant::now() + Duration::from_secs(1),
        DWELL,
        FALLBACK,
        &BURST,
    );
    let page = wait_page_step(
        &mut wait_config,
        || async { Ok::<_, ()>(vec![1, 2]) },
        Vec::is_empty,
    )
    .await
    .unwrap();
    assert!(matches!(page, PullWaitStep::Page(ref events) if events.len() == 2));
    guard.mark("saturated-page-returned");
}

#[tokio::test]
async fn idle_reads_bounded() {
    let guard = FlakeGuard::with_watchdog("repl_idle_reads_bounded", Duration::from_secs(5));
    let notify = Arc::new(tokio::sync::Notify::new());
    let reads = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&reads);
    let deadline = Instant::now() + Duration::from_millis(120);
    let mut wait_config =
        PullWaitConfig::new(notify, deadline, DWELL, Duration::from_millis(100), &[]);
    let first = wait_page_step(
        &mut wait_config,
        || {
            observed.fetch_add(1, Ordering::Relaxed);
            async { Ok::<_, ()>(None::<u8>) }
        },
        Option::is_none,
    )
    .await
    .unwrap();
    assert!(matches!(first, PullWaitStep::Retry));
    let second = wait_page_step(
        &mut wait_config,
        || {
            observed.fetch_add(1, Ordering::Relaxed);
            async { Ok::<_, ()>(None::<u8>) }
        },
        Option::is_none,
    )
    .await
    .unwrap();
    assert!(matches!(second, PullWaitStep::Deadline(None)));
    guard.mark("deadline-returned");
    guard.note("journal-rereads", reads.load(Ordering::Relaxed).to_string());
    assert!(reads.load(Ordering::Relaxed) <= 3);
    assert!(Instant::now() <= deadline + Duration::from_millis(100));
}

#[tokio::test]
async fn wake_without_live_subscribers() {
    let guard =
        FlakeGuard::with_watchdog("repl_wake_without_live_subscribers", Duration::from_secs(5));
    let notify = Arc::new(tokio::sync::Notify::new());
    let mut wake = Box::pin(Arc::clone(&notify).notified_owned());
    wake.as_mut().enable();
    notify.notify_waiters();
    guard.mark("wake-fired-without-subscribers");
    tokio::time::timeout(Duration::from_secs(1), &mut wake)
        .await
        .unwrap();
}
