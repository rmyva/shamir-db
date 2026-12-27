use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::time::Instant;

use crate::framer::{Framer, FramerError, TcpFramer};

/// A complete two-byte frame.
const FRAME: &[u8] = &[0, 0, 0, 2, 1, 2];

#[tokio::test]
async fn the_first_frame_deadline_covers_the_first_frame_only() {
    let (mut peer, stream) = tokio::io::duplex(64);
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut framer = TcpFramer::new(stream).with_first_frame_deadline(deadline);
    let mut buf = Vec::new();
    peer.write_all(FRAME).await.expect("write");
    framer.read_frame_into(16, &mut buf).await.expect("first");

    let late = async {
        tokio::time::sleep_until(deadline + Duration::from_millis(100)).await;
        peer.write_all(FRAME).await.expect("write");
    };
    let (second, ()) = tokio::join!(framer.read_frame_into(16, &mut buf), late);
    second.expect("a later frame has no deadline here");
}

#[tokio::test]
async fn a_first_frame_left_unfinished_ends_at_the_deadline() {
    let (mut peer, stream) = tokio::io::duplex(64);
    peer.write_all(&FRAME[..5]).await.expect("write");
    let mut framer = TcpFramer::new(stream)
        .with_first_frame_deadline(Instant::now() + Duration::from_millis(50));
    let mut buf = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_secs(20),
        framer.read_frame_into(16, &mut buf),
    )
    .await
    .expect("the deadline ends the read");
    assert!(matches!(read, Err(FramerError::Io(_))), "{read:?}");
}

#[tokio::test]
async fn the_login_hook_runs_at_split_and_not_before() {
    let (mut peer, stream) = tokio::io::duplex(64);
    let logged_in = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&logged_in);
    let mut framer =
        TcpFramer::new(stream).with_on_login(move || seen.store(true, Ordering::SeqCst));
    peer.write_all(FRAME).await.expect("write");
    let mut buf = Vec::new();
    framer.read_frame_into(16, &mut buf).await.expect("read");
    assert!(!logged_in.load(Ordering::SeqCst));

    let _halves = framer.split();
    assert!(logged_in.load(Ordering::SeqCst));
}
