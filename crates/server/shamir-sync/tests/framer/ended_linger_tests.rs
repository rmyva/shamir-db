//! The ended-connection linger must drain raw bytes, never re-parse frames
//! after a cancelled mid-frame read.

use super::FrameReader;
use super::TcpFrameReader;
use shamir_transport_tcp::framing::MAX_FRAME_SIZE_DEFAULT;
use tokio::io::{duplex, split, AsyncWriteExt};

/// A cancelled frame read leaves body bytes in the stream. The linger drain
/// must consume them raw and keep waiting: re-parsing would accept four zero
/// octets as the graceful-close sentinel and end the wait before the peer
/// actually closes.
#[tokio::test]
async fn ended_linger_drains_raw_leftover_bytes() {
    let (mut peer, server) = duplex(64);
    let mut reader = TcpFrameReader(split(server).0);

    // Header declares a 64-byte body; send only a 16-byte prefix.
    peer.write_all(&64u32.to_be_bytes()).await.unwrap();
    peer.write_all(&[0u8; 16]).await.unwrap();

    // Park a frame read on the missing body tail; the block drops the
    // pinned future (and the mid-frame read state it holds) before the
    // reader is reborrowed for the drain.
    {
        let mut scratch = Vec::new();
        let mut read = std::pin::pin!(reader.read_frame_into(MAX_FRAME_SIZE_DEFAULT, &mut scratch));
        assert!(futures_util::poll!(&mut read).is_pending());
    }

    // The remaining body bytes sit raw in the stream.
    peer.write_all(&[0u8; 48]).await.unwrap();

    // Raw drain: consumes the zeros, then waits for EOF. Frame parsing on
    // the same bytes would see length 0 and return immediately.
    let mut drain = std::pin::pin!(reader.drain_until_eof(MAX_FRAME_SIZE_DEFAULT));
    assert!(futures_util::poll!(&mut drain).is_pending());

    // Only the peer's real close ends the drain.
    peer.shutdown().await.unwrap();
    assert!(futures_util::poll!(&mut drain).is_ready());
}
