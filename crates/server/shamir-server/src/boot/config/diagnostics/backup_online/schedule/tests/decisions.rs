use std::cell::{Cell, RefCell};
use std::future::{poll_fn, Future};
use std::mem::discriminant;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use shamir_private_dir::create_private_dir;
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{advance, timeout, Instant};
use tokio_util::sync::CancellationToken;

use super::super::super::metrics::{schedule_anchor, ScheduledResult};
use super::super::super::registry::ScheduledRunSignals;
use super::super::super::StartBackupError;
use super::super::runner::{
    first_deadline, next_deadline, next_window_delay, run, run_with_wall_clock,
};
use crate::config::{BackupScheduleConfig, DailyWindow};

const INTERVAL: Duration = Duration::from_secs(1);
const LIMIT: Duration = Duration::from_secs(120);
const SECOND_NS: u128 = 1_000_000_000;

type Event = (ScheduledResult, Instant);

async fn expect_event(events: &mut mpsc::Receiver<Event>, expected: ScheduledResult) -> Instant {
    let (result, at) = timeout(LIMIT, events.recv())
        .await
        .expect("scheduler outcome timeout")
        .expect("scheduler stopped before publishing outcome");
    assert_eq!(discriminant(&result), discriminant(&expected));
    at
}

/// Operator-trusted symlink aliases (Unix): the nearest-existing-ancestor
/// walk RESOLVES a symlinked ancestor (canonicalize) before the directory
/// check, so a nonexistent child beneath a link to a real directory is
/// accepted like the same child beneath the real directory — while a link
/// resolving OUTSIDE every configured root still fails the canonical
/// containment. No race or security sandbox claim: operators control the
/// local filesystem.
#[cfg(unix)]
#[test]
fn symlinked_ancestor_resolves_before_the_directory_check() {
    let validate = super::super::destination::validate_allowed_destination;
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let real = root.join("real");
    std::fs::create_dir(&real).unwrap();
    // Alias INSIDE the root: link -> root/real.
    let link = root.join("link");
    symlink(&real, &link).unwrap();
    // Alias resolving OUTSIDE the root: out -> <temp>/outside.
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let outside_link = root.join("out");
    symlink(&outside, &outside_link).unwrap();

    // The plain (link-free) nonexistent child is accepted (control).
    validate(&real.join("child"), std::slice::from_ref(&root))
        .expect("a plain nonexistent child inside the root is accepted");

    // The same nonexistent child beneath the alias is accepted too: the
    // ancestor `link` canonicalizes to `real`, which is a directory.
    validate(
        &link.join("child").join("grandchild"),
        std::slice::from_ref(&root),
    )
    .expect("a nonexistent child beneath an alias inside the root is accepted");

    // A nonexistent child beneath an alias resolving outside every root is
    // denied by canonical containment.
    let err = validate(&outside_link.join("child").join("grandchild"), &[root]).unwrap_err();
    assert!(
        matches!(err, StartBackupError::InvalidDestination(_)),
        "{err:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn first_tick_follows_run_on_start() {
    for run_on_start in [false, true] {
        let boot = Instant::now();
        let shutdown = CancellationToken::new();
        let (tx, mut events) = mpsc::channel(8);
        let task = tokio::spawn(run(
            (boot, INTERVAL, run_on_start),
            None,
            None,
            shutdown.clone(),
            || unreachable!(),
            || Err(StartBackupError::AlreadyRunning),
            move |result| tx.try_send((result, Instant::now())).unwrap(),
        ));
        let at = expect_event(&mut events, ScheduledResult::SkippedBusy).await;
        if run_on_start {
            assert_eq!(at, boot);
        } else {
            assert!((boot + INTERVAL..boot + INTERVAL * 2).contains(&at));
        }
        shutdown.cancel();
        timeout(LIMIT, task).await.unwrap().unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn daily_windows_gate_admission_at_half_open_boundaries() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let destination = root.join("backups");
    std::fs::create_dir(&data).unwrap();
    create_private_dir(&destination).unwrap();
    for (window, minutes) in [
        ("08:00-10:00", [479, 480, 599, 600]),
        ("23:00-01:00", [1379, 1380, 0, 60]),
    ] {
        let shutdown = CancellationToken::new();
        let (tx, mut events) = mpsc::channel(8);
        let mut minutes = minutes.into_iter();
        let schedule = BackupScheduleConfig {
            destination: destination.clone(),
            interval: "1m".into(),
            window: Some(window.into()),
            run_on_start: true,
            retention: Default::default(),
        }
        .resolve(&data)
        .unwrap();
        let task = tokio::spawn(run(
            (Instant::now(), INTERVAL, schedule.run_on_start),
            schedule.window,
            None,
            shutdown.clone(),
            move || minutes.next().expect("unexpected extra tick"),
            || Err(StartBackupError::AlreadyRunning),
            move |result| tx.try_send((result, Instant::now())).unwrap(),
        ));
        for expected in [
            ScheduledResult::SkippedWindow,
            ScheduledResult::SkippedBusy,
            ScheduledResult::SkippedBusy,
            ScheduledResult::SkippedWindow,
        ] {
            expect_event(&mut events, expected).await;
        }
        shutdown.cancel();
        timeout(LIMIT, task).await.unwrap().unwrap();
    }
}

#[test]
fn late_tick_keeps_the_original_cadence() {
    let boot = Instant::now();
    let sampled = boot + Duration::from_millis(10_500);
    assert_eq!(
        next_deadline(boot + INTERVAL, INTERVAL, sampled),
        Some(boot + INTERVAL * 11)
    );
}

#[tokio::test(start_paused = true)]
async fn late_tick_does_not_overlap_or_replay_missed_slots() {
    let boot = Instant::now();
    let shutdown = CancellationToken::new();
    let (tx, mut events) = mpsc::channel(8);
    let (complete, outcome) = oneshot::channel();
    let (finished, finished_rx) = oneshot::channel();
    let mut first = Some(ScheduledRunSignals {
        outcome,
        finished: finished_rx,
    });
    let task = tokio::spawn(run(
        (boot, INTERVAL, true),
        None,
        None,
        shutdown.clone(),
        || unreachable!(),
        move || Ok(first.take().expect("unexpected second admission")),
        move |result| tx.try_send((result, Instant::now())).unwrap(),
    ));
    expect_event(&mut events, ScheduledResult::Started).await;
    let elapsed = Duration::from_millis(10_500);
    advance(elapsed).await;
    let late = expect_event(&mut events, ScheduledResult::SkippedBusy).await;
    assert!((boot + elapsed..boot + INTERVAL * 11).contains(&late));
    let next = expect_event(&mut events, ScheduledResult::SkippedBusy).await;
    assert!((boot + INTERVAL * 11..boot + INTERVAL * 12).contains(&next));
    complete.send(true).unwrap();
    expect_event(&mut events, ScheduledResult::Completed).await;
    // The outcome is noted but the run is not over (retention): a tick here
    // must still be busy, never a second admission.
    advance(INTERVAL).await;
    expect_event(&mut events, ScheduledResult::SkippedBusy).await;
    // The late FINISHED signal is what clears the in-flight slot.
    finished.send(()).unwrap();
    shutdown.cancel();
    timeout(LIMIT, task).await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn admission_error_false_and_closed_have_distinct_accounting() {
    let shutdown = CancellationToken::new();
    let (tx, mut events) = mpsc::channel(8);
    let (failed, failed_rx) = oneshot::channel();
    failed.send(false).unwrap();
    let (failed_finished, failed_finished_rx) = oneshot::channel();
    failed_finished.send(()).unwrap();
    let (closed, closed_rx) = oneshot::channel();
    drop(closed);
    let (closed_finished, closed_finished_rx) = oneshot::channel();
    drop(closed_finished);
    let mut attempts = [
        Err(StartBackupError::InvalidDestination(String::new())),
        Ok(ScheduledRunSignals {
            outcome: failed_rx,
            finished: failed_finished_rx,
        }),
        Ok(ScheduledRunSignals {
            outcome: closed_rx,
            finished: closed_finished_rx,
        }),
    ]
    .into_iter();
    let task = tokio::spawn(run(
        (Instant::now(), INTERVAL, true),
        None,
        None,
        shutdown.clone(),
        || unreachable!(),
        move || attempts.next().expect("unexpected extra attempt"),
        move |result| tx.try_send((result, Instant::now())).unwrap(),
    ));
    for expected in [
        ScheduledResult::Failed,
        ScheduledResult::Started,
        ScheduledResult::Failed,
        ScheduledResult::Started,
        ScheduledResult::Failed,
    ] {
        expect_event(&mut events, expected).await;
    }
    shutdown.cancel();
    timeout(LIMIT, task).await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn shutdown_cancels_runner_token_and_drains_before_exit() {
    let shutdown = CancellationToken::new();
    let copy_token = shutdown.child_token();
    let (complete, outcome) = oneshot::channel();
    let (finished, finished_rx) = oneshot::channel();
    let mut first = Some(ScheduledRunSignals {
        outcome,
        finished: finished_rx,
    });
    let events = RefCell::new(Vec::new());
    let started = Cell::new(false);
    let boot = Instant::now();
    let mut task = pin!(run(
        (boot, INTERVAL, true),
        None,
        None,
        shutdown.clone(),
        || unreachable!(),
        || {
            assert!(!copy_token.is_cancelled());
            Ok(first.take().expect("unexpected extra admission"))
        },
        |result| {
            if matches!(result, ScheduledResult::Started) {
                started.set(true);
            }
            events.borrow_mut().push(discriminant(&result));
        },
    ));
    timeout(
        LIMIT,
        poll_fn(|cx| {
            assert!(task.as_mut().poll(cx).is_pending());
            if started.get() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }),
    )
    .await
    .unwrap();
    advance(INTERVAL).await;
    shutdown.cancel();
    assert!(copy_token.is_cancelled());
    poll_fn(|cx| {
        assert!(task.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert_eq!(*events.borrow(), [discriminant(&ScheduledResult::Started)]);
    complete.send(false).unwrap();
    finished.send(()).unwrap();
    timeout(LIMIT, task).await.unwrap();
    assert_eq!(
        *events.borrow(),
        [
            discriminant(&ScheduledResult::Started),
            discriminant(&ScheduledResult::Failed)
        ],
    );
}

#[tokio::test(start_paused = true)]
async fn skipped_window_moves_next_deadline_to_next_window_start() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let destination = root.join("backups");
    std::fs::create_dir(&data).unwrap();
    create_private_dir(&destination).unwrap();
    let day = Duration::from_secs(24 * 3600);
    let limit = Duration::from_secs(48 * 3600);
    for run_on_start in [false, true] {
        let schedule = BackupScheduleConfig {
            destination: destination.clone(),
            interval: "1d".into(),
            window: Some("02:00-04:00".into()),
            run_on_start,
            retention: Default::default(),
        }
        .resolve(&data)
        .unwrap();
        let boot = Instant::now();
        let shutdown = CancellationToken::new();
        let (tx, mut events) = mpsc::channel(8);
        let mut minutes = [14 * 60, 2 * 60].into_iter();
        let task = tokio::spawn(run(
            (boot, schedule.interval, run_on_start),
            schedule.window,
            None,
            shutdown.clone(),
            move || minutes.next().expect("unexpected extra tick"),
            || Err(StartBackupError::AlreadyRunning),
            move |result| tx.try_send((result, Instant::now())).unwrap(),
        ));
        let (first_result, first_at) = timeout(limit, events.recv())
            .await
            .expect("first tick timeout")
            .expect("scheduler stopped before first tick");
        assert!(matches!(first_result, ScheduledResult::SkippedWindow));
        let expected_first = if run_on_start { boot } else { boot + day };
        assert_eq!(first_at, expected_first);
        advance(Duration::from_secs(12 * 3600)).await;
        let (second_result, second_at) = timeout(limit, events.recv())
            .await
            .expect("second tick timeout")
            .expect("scheduler stopped before second tick");
        assert!(matches!(second_result, ScheduledResult::SkippedBusy));
        assert_eq!(second_at, expected_first + Duration::from_secs(12 * 3600));
        shutdown.cancel();
        timeout(limit, task).await.unwrap().unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn first_deadline_counts_from_last_success_across_restarts() {
    let week = Duration::from_secs(7 * 86_400);
    let limit = Duration::from_secs(8 * 86_400);
    for (age, expected_delay) in [
        (
            Duration::from_secs(2 * 86_400),
            Duration::from_secs(5 * 86_400),
        ),
        (Duration::from_secs(8 * 86_400), Duration::ZERO),
    ] {
        let boot = Instant::now();
        let shutdown = CancellationToken::new();
        let (tx, mut events) = mpsc::channel(8);
        let task = tokio::spawn(run(
            (boot, week, false),
            None,
            Some(age),
            shutdown.clone(),
            || unreachable!(),
            || Err(StartBackupError::AlreadyRunning),
            move |result| tx.try_send((result, Instant::now())).unwrap(),
        ));
        let (result, at) = timeout(limit, events.recv())
            .await
            .expect("first tick timeout")
            .expect("scheduler stopped before first tick");
        assert!(matches!(result, ScheduledResult::SkippedBusy));
        assert_eq!(at, boot + expected_delay);
        shutdown.cancel();
        timeout(limit, task).await.unwrap().unwrap();
    }
}

#[test]
fn window_start_and_first_deadline_and_anchor_arithmetic() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let destination = root.join("backups");
    std::fs::create_dir(&data).unwrap();
    create_private_dir(&destination).unwrap();
    let window = |label: &str| -> DailyWindow {
        BackupScheduleConfig {
            destination: destination.clone(),
            interval: "1m".into(),
            window: Some(label.into()),
            run_on_start: true,
            retention: Default::default(),
        }
        .resolve(&data)
        .unwrap()
        .window
        .unwrap()
    };
    let same_day = window("08:00-10:00");
    assert_eq!(same_day.minutes_until_next_start(479), 1);
    assert_eq!(same_day.minutes_until_next_start(480), 1440);
    assert_eq!(same_day.minutes_until_next_start(600), 1320);
    let overnight = window("23:00-01:00");
    assert_eq!(overnight.minutes_until_next_start(1379), 1);
    assert_eq!(overnight.minutes_until_next_start(1380), 1440);
    assert_eq!(overnight.minutes_until_next_start(30), 1350);

    let boot = Instant::now();
    let week = Duration::from_secs(7 * 86_400);
    assert_eq!(
        first_deadline(boot, week, true, Some(Duration::from_secs(8 * 86_400))),
        Some(boot)
    );
    assert_eq!(first_deadline(boot, week, false, None), Some(boot + week));
    assert_eq!(
        first_deadline(boot, week, false, Some(Duration::from_secs(2 * 86_400))),
        Some(boot + Duration::from_secs(5 * 86_400))
    );
    assert_eq!(
        first_deadline(boot, week, false, Some(Duration::from_secs(8 * 86_400))),
        Some(boot)
    );

    let now = 1_700_000_000;
    assert_eq!(schedule_anchor(None, None, now), None);
    assert_eq!(schedule_anchor(Some(0), Some(0), now), None);
    assert_eq!(schedule_anchor(Some(now + 1), None, now), None);
    assert_eq!(schedule_anchor(None, Some(now + 1), now), None);
    assert_eq!(schedule_anchor(Some(100), None, now), Some(100));
    assert_eq!(schedule_anchor(None, Some(200), now), Some(200));
    assert_eq!(schedule_anchor(Some(100), Some(200), now), Some(200));
    assert_eq!(schedule_anchor(Some(300), Some(200), now), Some(200));
    assert_eq!(schedule_anchor(Some(100), Some(now + 5), now), Some(100));
    assert_eq!(schedule_anchor(Some(300), Some(now + 5), now), Some(300));
    assert_eq!(schedule_anchor(Some(now), Some(now), now), Some(now));
}

#[test]
fn next_window_delay_aligns_to_window_start_minute() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let destination = root.join("backups");
    std::fs::create_dir(&data).unwrap();
    create_private_dir(&destination).unwrap();
    let window = BackupScheduleConfig {
        destination: destination.clone(),
        interval: "1d".into(),
        window: Some("02:00-04:00".into()),
        run_on_start: true,
        retention: Default::default(),
    }
    .resolve(&data)
    .unwrap()
    .window
    .unwrap();
    let boot = Instant::now();
    let whole_minute = 0_u128;
    let second_59 = 59_u128 * SECOND_NS;

    // A whole-minute tick keeps the exact 12-hour delay.
    assert_eq!(
        next_window_delay(boot, &window, 14 * 60, whole_minute),
        Some(boot + Duration::from_secs(12 * 3600))
    );
    // A tick at second :59 lands on the next window start at :00.
    assert_eq!(
        next_window_delay(boot, &window, 14 * 60, second_59),
        Some(boot + Duration::from_secs(12 * 3600 - 59))
    );
    // 01:59:59 is one second before the window opens.
    assert_eq!(
        next_window_delay(boot, &window, 119, second_59),
        Some(boot + Duration::from_secs(1))
    );
    // Sub-minute time advances the wall-clock offset too.
    let now = boot + Duration::from_secs(59);
    assert_eq!(
        next_window_delay(now, &window, 14 * 60, second_59),
        Some(now + Duration::from_secs(12 * 3600 - 59))
    );
}

#[tokio::test(start_paused = true)]
async fn skipped_window_at_second_59_aligns_next_tick_to_window_start_minute() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let destination = root.join("backups");
    std::fs::create_dir(&data).unwrap();
    create_private_dir(&destination).unwrap();
    let schedule = BackupScheduleConfig {
        destination: destination.clone(),
        interval: "1d".into(),
        window: Some("02:00-04:00".into()),
        run_on_start: true,
        retention: Default::default(),
    }
    .resolve(&data)
    .unwrap();
    let limit = Duration::from_secs(48 * 3600);
    let boot = Instant::now();
    // Local wall clock at boot is 14:00:59; the second tick is 02:00:00.
    let shutdown = CancellationToken::new();
    let (tx, mut events) = mpsc::channel(8);
    let mut ticks = [(14_u32 * 60, 59_u128 * SECOND_NS), (2_u32 * 60, 0_u128)].into_iter();
    let task = tokio::spawn(run_with_wall_clock(
        (boot, schedule.interval, schedule.run_on_start),
        schedule.window,
        None,
        shutdown.clone(),
        move || ticks.next().expect("unexpected extra tick"),
        || Err(StartBackupError::AlreadyRunning),
        move |result| tx.try_send((result, Instant::now())).unwrap(),
    ));
    let (first_result, first_at) = timeout(limit, events.recv())
        .await
        .expect("first tick timeout")
        .expect("scheduler stopped before first tick");
    assert!(matches!(first_result, ScheduledResult::SkippedWindow));
    assert_eq!(first_at, boot);
    // 14:00:59 -> next 02:00:00 is 11h 59m 1s later, not 12h.
    let expected_delay = Duration::from_secs(12 * 3600 - 59);
    advance(expected_delay).await;
    let (second_result, second_at) = timeout(limit, events.recv())
        .await
        .expect("second tick timeout")
        .expect("scheduler stopped before second tick");
    assert!(matches!(second_result, ScheduledResult::SkippedBusy));
    assert_eq!(second_at, boot + expected_delay);
    shutdown.cancel();
    timeout(limit, task).await.unwrap().unwrap();
}
