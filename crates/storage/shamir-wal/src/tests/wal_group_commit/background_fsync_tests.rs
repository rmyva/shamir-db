//! The background fsync timer sleeps while the WAL is clean. Time is paused,
//! so every `sleep` below is virtual and ordered against the timer's own.
use super::*;

const INTERVAL: Duration = Duration::from_millis(250);
/// Just past one interval.
const PAST: Duration = Duration::from_millis(260);
const IDLE: Duration = Duration::from_secs(60);

fn group() -> (Arc<WalSink>, Arc<WalGroupCommit>) {
    let sink = Arc::new(WalSink::mem());
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));
    (sink, gc)
}

async fn append(gc: &WalGroupCommit, id: u64) {
    gc.append(entry(id, id).encode().unwrap(), id, WalDurability::Buffered)
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn idle_timer_does_not_wake() {
    let (_, gc) = group();
    gc.spawn_background_fsync(INTERVAL);
    tokio::time::sleep(IDLE).await;
    assert_eq!(gc.timer_passes(), 1);
    assert_eq!(gc.fsync_count(), 0);

    append(&gc, 1).await;
    tokio::time::sleep(PAST).await;
    assert_eq!(gc.fsync_count(), 1, "synced within one interval");
    assert!(!gc.is_dirty());

    let passes = gc.timer_passes();
    tokio::time::sleep(IDLE).await;
    assert_eq!(gc.timer_passes(), passes, "parked again once clean");
}

#[tokio::test(start_paused = true)]
async fn append_before_the_timer_first_parks_is_synced() {
    let (_, gc) = group();
    append(&gc, 1).await;
    gc.spawn_background_fsync(INTERVAL);
    tokio::time::sleep(PAST).await;
    assert_eq!(gc.fsync_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn append_during_the_timer_fsync_is_synced() {
    let (sink, gc) = group();
    sink.arm_pause_next_sync();
    gc.spawn_background_fsync(INTERVAL);
    append(&gc, 1).await;
    sink.wait_sync_paused().await;

    // The timer is inside the fsync, not waiting for a notification.
    append(&gc, 2).await;
    sink.resume_sync();
    tokio::time::sleep(PAST).await;
    assert_eq!(gc.fsync_count(), 2);
    assert!(!gc.is_dirty());
}

#[tokio::test(start_paused = true)]
async fn parked_timer_exits_when_the_group_is_dropped() {
    let metrics = tokio::runtime::Handle::current().metrics();
    let (_, gc) = group();
    gc.spawn_background_fsync(INTERVAL);
    tokio::time::sleep(PAST).await;
    assert_eq!(metrics.num_alive_tasks(), 1);

    drop(gc);
    tokio::time::sleep(PAST).await;
    assert_eq!(metrics.num_alive_tasks(), 0);
}
