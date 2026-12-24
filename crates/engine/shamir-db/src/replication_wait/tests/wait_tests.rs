use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_test_diag::FlakeGuard;
use tokio::time::Instant;

use crate::replication_wait::{wait_page_step, PullWaitConfig, PullWaitStep};

const DWELL: Duration = Duration::from_millis(50);
const FALLBACK: Duration = Duration::from_secs(1);
const BURST: [Duration; 3] = [
    Duration::from_millis(5),
    Duration::from_millis(10),
    Duration::from_millis(20),
];

/// Drives `wait_page_step` until a page arrives. The read sees `visible` and nothing else, so
/// only a notify or a burst re-read can end the wait before the 1 s fallback.
async fn wait_until_visible(
    config: &mut PullWaitConfig<'_>,
    visible: &Arc<AtomicBool>,
    reads: &AtomicUsize,
) -> u8 {
    loop {
        let flag = Arc::clone(visible);
        let step = wait_page_step(
            config,
            || {
                reads.fetch_add(1, Ordering::SeqCst);
                let seen = flag.load(Ordering::SeqCst);
                async move { Ok::<_, ()>(seen.then_some(7_u8)) }
            },
            Option::is_none,
        )
        .await
        .unwrap();
        match step {
            PullWaitStep::Page(Some(page)) => return page,
            PullWaitStep::Retry => {}
            PullWaitStep::Page(None) => unreachable!("an empty page is never returned as a page"),
            PullWaitStep::Deadline(_) => panic!("deadline reached: the wake never arrived"),
        }
    }
}

/// A publish while the pull is parked ends the park at once: the page becomes visible only
/// after the publisher flips the flag, so only the notify can wake the step inside the 1 s
/// fallback.
#[tokio::test(start_paused = true)]
async fn parked_pull_wakes_bounded_by_dwell() {
    let guard = FlakeGuard::with_watchdog(
        "repl_parked_pull_wakes_bounded_by_dwell",
        Duration::from_secs(5),
    );
    let notify = Arc::new(tokio::sync::Notify::new());
    let visible = Arc::new(AtomicBool::new(false));
    let reads = AtomicUsize::new(0);
    let start = Instant::now();
    let mut config = PullWaitConfig::new(
        Arc::clone(&notify),
        (start + Duration::from_secs(3)).into_std(),
        DWELL,
        FALLBACK,
        &BURST,
    );
    let published = Arc::new(std::sync::Mutex::new(None::<Instant>));
    let publisher = {
        let (visible, notify, published) = (
            Arc::clone(&visible),
            Arc::clone(&notify),
            Arc::clone(&published),
        );
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            visible.store(true, Ordering::SeqCst);
            *published.lock().unwrap() = Some(Instant::now());
            notify.notify_waiters();
        })
    };
    guard.mark("initial-read-empty-and-parked");
    let page = wait_until_visible(&mut config, &visible, &reads).await;
    let returned = Instant::now();
    publisher.await.unwrap();
    guard.mark("woke-and-returned");
    let published_at = published.lock().unwrap().expect("publisher ran");
    let delay = returned.duration_since(published_at);
    guard.note("publish-to-return-ms", delay.as_millis().to_string());
    guard.note("journal-rereads", reads.load(Ordering::SeqCst).to_string());
    assert_eq!(page, 7);
    assert!(delay < DWELL * 3, "wake delivered after {delay:?}");
    assert!(
        start.elapsed() < FALLBACK,
        "the 1 s fallback ended the wait"
    );
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

/// A lone event after a long idle stretch (no burst running) is not held back by the dwell.
#[tokio::test(start_paused = true)]
async fn sparse_event_not_delayed() {
    let guard = FlakeGuard::with_watchdog("repl_sparse_event_not_delayed", Duration::from_secs(5));
    let notify = Arc::new(tokio::sync::Notify::new());
    let visible = Arc::new(AtomicBool::new(false));
    let reads = AtomicUsize::new(0);
    let mut config = PullWaitConfig::new(
        Arc::clone(&notify),
        (Instant::now() + Duration::from_secs(3)).into_std(),
        DWELL,
        FALLBACK,
        &BURST,
    );
    let started = Instant::now();
    let publisher = {
        let (visible, notify) = (Arc::clone(&visible), Arc::clone(&notify));
        tokio::spawn(async move {
            tokio::time::sleep(DWELL * 3).await;
            visible.store(true, Ordering::SeqCst);
            notify.notify_waiters();
        })
    };
    wait_until_visible(&mut config, &visible, &reads).await;
    publisher.await.unwrap();
    guard.mark("sparse-event-returned");
    let total = started.elapsed();
    guard.note("wait-ms", total.as_millis().to_string());
    assert!(total < FALLBACK / 2, "sparse event waited {total:?}");
}

/// A wake that finds nothing visible (completion lag) is followed by the bounded lag burst:
/// an event that becomes readable 15 ms later, with no second wake, is still seen inside the
/// dwell and not after the 1 s fallback.
#[tokio::test(start_paused = true)]
async fn lag_burst_catches_completion_lag_without_a_second_wake() {
    let guard = FlakeGuard::with_watchdog("repl_lag_burst_catches_lag", Duration::from_secs(5));
    let notify = Arc::new(tokio::sync::Notify::new());
    let visible = Arc::new(AtomicBool::new(false));
    let reads = AtomicUsize::new(0);
    let start = Instant::now();
    let mut config = PullWaitConfig::new(
        Arc::clone(&notify),
        (start + Duration::from_secs(3)).into_std(),
        DWELL,
        FALLBACK,
        &BURST,
    );
    let publisher = {
        let (visible, notify) = (Arc::clone(&visible), Arc::clone(&notify));
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            notify.notify_waiters();
            tokio::time::sleep(Duration::from_millis(15)).await;
            visible.store(true, Ordering::SeqCst);
        })
    };
    wait_until_visible(&mut config, &visible, &reads).await;
    publisher.await.unwrap();
    guard.mark("lag-event-returned");
    let total = start.elapsed();
    guard.note("wait-ms", total.as_millis().to_string());
    guard.note("journal-rereads", reads.load(Ordering::SeqCst).to_string());
    assert!(
        total < FALLBACK / 2,
        "burst missed the lag event: {total:?}"
    );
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
        (Instant::now() + Duration::from_secs(1)).into_std(),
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

#[tokio::test(start_paused = true)]
async fn idle_reads_bounded() {
    let guard = FlakeGuard::with_watchdog("repl_idle_reads_bounded", Duration::from_secs(5));
    let notify = Arc::new(tokio::sync::Notify::new());
    let reads = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&reads);
    let deadline = Instant::now() + Duration::from_millis(120);
    let mut wait_config = PullWaitConfig::new(
        notify,
        deadline.into_std(),
        DWELL,
        Duration::from_millis(100),
        &[],
    );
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
