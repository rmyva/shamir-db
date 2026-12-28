//! The linger drain must never discard more than the promised budget.

use super::drain_bounded;
use super::LINGER_DISCARD_LIMIT;
use tokio::io::AsyncReadExt;

/// The 64 KiB budget is a multiple of the 1 024-byte scratch buffer, so the
/// overshoot only appears when a short read (the 1 023-byte first slice)
/// precedes full-buffer reads: the old code then consumed past `limit`.
#[tokio::test]
async fn drain_bounded_stops_exactly_at_limit() {
    let first = [0u8; 1023];
    let second = vec![0u8; 65536];
    let mut stream = first.as_slice().chain(second.as_slice());

    drain_bounded(&mut stream, LINGER_DISCARD_LIMIT).await;

    // 66 559 bytes offered, 65 536 discarded: exactly the limit.
    let (first, second) = stream.into_inner();
    assert!(first.is_empty());
    assert_eq!(second.len(), 1023);
}
