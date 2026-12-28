//! Tests for length-prefix msgpack framing.

use shamir_transport_tcp::framing::{
    read_frame, read_frame_into, write_close, write_frame, write_frame_into,
    write_frame_prereserved, FrameError, MAX_FRAME_SIZE_DEFAULT,
};
use tokio::io::duplex;
// Hoisted (P3): no name collisions in this file.
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn round_trip_small_payload() {
    let (mut a, mut b) = duplex(64 * 1024);
    let payload = b"hello world".to_vec();
    write_frame(&mut a, &payload).await.unwrap();
    let got = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    assert_eq!(got, payload);
}

#[tokio::test]
async fn round_trip_many_frames_in_sequence() {
    let (mut a, mut b) = duplex(64 * 1024);
    let writer = tokio::spawn(async move {
        for i in 0u8..16 {
            let payload = vec![i; (i as usize + 1) * 17];
            write_frame(&mut a, &payload).await.unwrap();
        }
    });

    for i in 0u8..16 {
        let frame = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
        let expected = vec![i; (i as usize + 1) * 17];
        assert_eq!(frame, expected);
    }
    writer.await.unwrap();
}

#[tokio::test]
async fn close_frame_returns_peer_close_error() {
    let (mut a, mut b) = duplex(16);
    write_close(&mut a).await.unwrap();
    let err = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::PeerClose));
}

/// A peer that ends the stream at a frame boundary (clean EOF while reading
/// the 4-byte length header) maps to `FrameError::PeerEof` in BOTH read
/// variants — distinct from a graceful close (`PeerClose`) and from a
/// mid-body truncation (`Io(UnexpectedEof)`).
#[tokio::test]
async fn header_eof_maps_to_peer_eof() {
    let (a, mut b) = duplex(16);
    drop(a);
    let err = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::PeerEof), "read_frame: {err:?}");

    let (a, mut b) = duplex(16);
    drop(a);
    let mut buf = Vec::new();
    let err = read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap_err();
    assert!(
        matches!(err, FrameError::PeerEof),
        "read_frame_into: {err:?}"
    );
}

/// A length header that announces N bytes but a truncated body maps to
/// `Io(UnexpectedEof)` — only header-boundary EOF is `PeerEof`.
#[tokio::test]
async fn truncated_body_maps_to_io_unexpected_eof() {
    let (mut a, mut b) = duplex(16);
    let mut partial = 8u32.to_be_bytes().to_vec();
    partial.extend_from_slice(b"abc");
    a.write_all(&partial).await.unwrap();
    drop(a);
    let err = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT)
        .await
        .unwrap_err();
    match err {
        FrameError::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        other => panic!("expected Io(UnexpectedEof), got {other:?}"),
    }
}

/// EOF after 1..=3 length-header bytes is a truncated frame, not a clean
/// boundary EOF: `Io(UnexpectedEof)` in both read variants.
#[tokio::test]
async fn partial_header_maps_to_io_unexpected_eof() {
    for header_bytes in 1..=3usize {
        let (mut a, mut b) = duplex(16);
        a.write_all(&8u32.to_be_bytes()[..header_bytes])
            .await
            .unwrap();
        drop(a);
        let err = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap_err();
        match err {
            FrameError::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
            other => panic!("read_frame {header_bytes}: expected Io(UnexpectedEof), got {other:?}"),
        }

        let (mut a, mut b) = duplex(16);
        a.write_all(&8u32.to_be_bytes()[..header_bytes])
            .await
            .unwrap();
        drop(a);
        let mut buf = Vec::new();
        let err = read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
            .await
            .unwrap_err();
        match err {
            FrameError::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
            other => {
                panic!("read_frame_into {header_bytes}: expected Io(UnexpectedEof), got {other:?}")
            }
        }
    }
}

#[tokio::test]
async fn rejects_oversized_frame_declaration() {
    let (mut a, mut b) = duplex(16);
    let too_big = (MAX_FRAME_SIZE_DEFAULT as u32 + 1).to_be_bytes();
    a.write_all(&too_big).await.unwrap();
    a.flush().await.unwrap();
    let err = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::TooLarge { .. }));
}

#[tokio::test]
async fn handles_partial_reads_via_read_exact() {
    let (mut a, mut b) = duplex(8);
    // Tiny duplex buffer forces fragmentation. read_exact must reassemble.
    let writer = tokio::spawn(async move {
        let payload = vec![0xab; 1024];
        write_frame(&mut a, &payload).await.unwrap();
    });
    let frame = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    assert_eq!(frame.len(), 1024);
    assert!(frame.iter().all(|&b| b == 0xab));
    writer.await.unwrap();
}

#[tokio::test]
async fn frame_exactly_at_size_limit_is_accepted() {
    let (mut a, mut b) = duplex(2 * 1024 * 1024);
    let cap = 1024 * 1024;
    let writer = tokio::spawn(async move {
        let payload = vec![0xcd; cap];
        write_frame(&mut a, &payload).await.unwrap();
    });
    let frame = read_frame(&mut b, cap).await.unwrap();
    assert_eq!(frame.len(), cap);
    writer.await.unwrap();
}

/// Optim #1 (pooled buffer API): `read_frame_into` reads correctly into a
/// caller-supplied buffer.
#[tokio::test]
async fn read_frame_into_round_trip_small() {
    let (mut a, mut b) = duplex(64 * 1024);
    let payload = b"hello world".to_vec();
    write_frame(&mut a, &payload).await.unwrap();
    let mut buf = Vec::new();
    read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap();
    assert_eq!(buf, payload);
}

/// Optim #1: capacity is reused across calls — no growth after first read
/// when subsequent frames fit in existing capacity.
#[tokio::test]
async fn read_frame_into_reuses_capacity() {
    let (mut a, mut b) = duplex(64 * 1024);
    let mut buf = Vec::with_capacity(2048);
    let initial_cap = buf.capacity();

    // 5 frames of decreasing size — buf capacity must NOT change.
    for sz in [1024usize, 512, 256, 128, 64] {
        let payload = vec![0xefu8; sz];
        write_frame(&mut a, &payload).await.unwrap();
        read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
            .await
            .unwrap();
        assert_eq!(buf.len(), sz);
        assert_eq!(buf.capacity(), initial_cap, "capacity must not shrink");
    }
}

#[tokio::test]
async fn rv_transport_tcp_bbf93e33_incremental_accumulation_tracks_received_bytes() {
    let (mut tx, mut rx) = duplex(64 * 1024);
    tx.write_all(&(1024u32 * 1024).to_be_bytes()).await.unwrap();
    tx.write_all(b"received").await.unwrap();
    let mut payload = Vec::new();
    let mut read = Box::pin(read_frame_into(&mut rx, 2 * 1024 * 1024, &mut payload));
    tokio::select! { biased; _ = &mut read => panic!("frame body should be incomplete"), _ = std::future::ready(()) => {} }
    drop(read);
    assert_eq!(payload, b"received");
    assert!(
        payload.capacity() < 1024 * 1024,
        "capacity must follow arrived bytes, not declaration"
    );
    drop(tx);
}

#[tokio::test]
async fn rv_transport_tcp_884ddbf5_prereserved_contract_errors_are_malformed() {
    let (mut tx, _rx) = duplex(32);
    assert!(matches!(
        write_frame_prereserved(&mut tx, &[0, 0, 0]).await,
        Err(FrameError::MalformedBuffer(_))
    ));
    assert!(matches!(
        write_frame_prereserved(&mut tx, &[0, 0, 0, 2, b'x']).await,
        Err(FrameError::MalformedBuffer(_))
    ));
}

#[tokio::test]
async fn rv_transport_tcp_ac0beb92_prereserved_maximum_boundary_is_distinct() {
    let mut under = Vec::with_capacity(MAX_FRAME_SIZE_DEFAULT + 4);
    under.extend_from_slice(&(MAX_FRAME_SIZE_DEFAULT as u32).to_be_bytes());
    under.resize(MAX_FRAME_SIZE_DEFAULT + 4, b'x');
    let (mut tx, mut rx) = duplex(MAX_FRAME_SIZE_DEFAULT + 16);
    write_frame_prereserved(&mut tx, &under).await.unwrap();
    let frame = read_frame(&mut rx, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    assert_eq!(frame.len(), MAX_FRAME_SIZE_DEFAULT);
    let (mut tx, _rx) = duplex(8);
    let mut over = Vec::with_capacity(MAX_FRAME_SIZE_DEFAULT + 5);
    over.extend_from_slice(&((MAX_FRAME_SIZE_DEFAULT as u32) + 1).to_be_bytes());
    over.resize(MAX_FRAME_SIZE_DEFAULT + 5, b'x');
    assert!(matches!(
        write_frame_prereserved(&mut tx, &over).await,
        Err(FrameError::TooLarge { .. })
    ));
}

/// The write path rejects size above the protocol maximum and accepts the
/// exact valid limit; the neighbouring limit is not silently truncated.
#[tokio::test]
async fn rv_transport_tcp_ac0beb92_writer_limit_boundary_is_enforced() {
    let mut payload = Vec::with_capacity(MAX_FRAME_SIZE_DEFAULT + 1);
    payload.resize(MAX_FRAME_SIZE_DEFAULT, b'a');
    let (mut writer, mut reader) = duplex(MAX_FRAME_SIZE_DEFAULT + 16);
    write_frame(&mut writer, &payload).await.unwrap();
    assert_eq!(
        read_frame(&mut reader, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap(),
        payload
    );
    payload.push(b'b');
    let (mut writer, _reader) = duplex(16);
    assert!(
        matches!(write_frame(&mut writer, &payload).await, Err(FrameError::TooLarge { actual, max }) if actual == MAX_FRAME_SIZE_DEFAULT + 1 && max == MAX_FRAME_SIZE_DEFAULT)
    );
}

/// Optim #1: handles partial reads via `read_exact` correctly even into
/// pre-set-len buffer (no UB observable).
#[tokio::test]
async fn read_frame_into_handles_partial_reads() {
    let (mut a, mut b) = duplex(8); // tiny buffer forces fragmentation
    let writer = tokio::spawn(async move {
        let payload = vec![0xa5u8; 1024];
        write_frame(&mut a, &payload).await.unwrap();
    });
    let mut buf = Vec::with_capacity(64);
    read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap();
    assert_eq!(buf.len(), 1024);
    assert!(buf.iter().all(|&b| b == 0xa5));
    writer.await.unwrap();
}

/// Optim #1: peer-close on length=0 leaves buffer untouched.
#[tokio::test]
async fn read_frame_into_close_returns_peer_close() {
    let (mut a, mut b) = duplex(16);
    write_close(&mut a).await.unwrap();
    let mut buf = vec![0xffu8; 100];
    let err = read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::PeerClose));
}

#[tokio::test]
async fn rv_transport_tcp_bbf93e33_reader_capacity_tracks_arrived_body() {
    let (mut tx, mut rx) = duplex(64 * 1024);
    tx.write_all(&((1024 * 1024u32).to_be_bytes()))
        .await
        .unwrap();
    tx.write_all(b"arrived").await.unwrap();
    let mut body = Vec::new();
    let mut read = Box::pin(read_frame_into(&mut rx, 2 * 1024 * 1024, &mut body));
    tokio::select! { biased; _ = &mut read => panic!("declared body should remain incomplete"), _ = std::future::ready(()) => {} }
    drop(read);
    assert_eq!(body, b"arrived");
    assert!(
        body.capacity() < 1024 * 1024,
        "declaration must not allocate the absent body"
    );
    drop(tx);
}

#[tokio::test]
async fn rv_transport_tcp_884ddbf5_prereserved_malformed_buffer_is_distinct() {
    let (mut tx, _rx) = duplex(32);
    let short = write_frame_prereserved(&mut tx, &[0, 0, 0])
        .await
        .unwrap_err();
    assert!(matches!(short, FrameError::MalformedBuffer(_)));
    let mismatch = write_frame_prereserved(&mut tx, &[0, 0, 0, 2, b'x'])
        .await
        .unwrap_err();
    assert!(matches!(mismatch, FrameError::MalformedBuffer(_)));
}

#[tokio::test]
async fn rv_transport_tcp_ac0beb92_prereserved_writer_rejects_over_limit() {
    let mut frame = Vec::with_capacity(MAX_FRAME_SIZE_DEFAULT + 5);
    frame.extend_from_slice(&((MAX_FRAME_SIZE_DEFAULT as u32) + 1).to_be_bytes());
    frame.resize(MAX_FRAME_SIZE_DEFAULT + 5, 0);
    let (mut tx, _rx) = duplex(8);
    let err = write_frame_prereserved(&mut tx, &frame).await.unwrap_err();
    assert!(
        matches!(err, FrameError::TooLarge { actual, max } if actual == MAX_FRAME_SIZE_DEFAULT + 1 && max == MAX_FRAME_SIZE_DEFAULT)
    );
}

/// RV-TRANSPORT-TCP-884DDBF5: a well-formed buffer (prefix == body length)
/// whose declared length exceeds the cap is TooLarge, not MalformedBuffer.
#[tokio::test]
async fn rv_transport_tcp_884ddbf5_wellformed_oversized_is_too_large() {
    let mut frame = Vec::with_capacity(MAX_FRAME_SIZE_DEFAULT + 5);
    frame.extend_from_slice(&((MAX_FRAME_SIZE_DEFAULT as u32) + 1).to_be_bytes());
    frame.resize(MAX_FRAME_SIZE_DEFAULT + 5, 0);
    let (mut tx, _rx) = duplex(8);
    let err = write_frame_prereserved(&mut tx, &frame).await.unwrap_err();
    assert!(
        matches!(err, FrameError::TooLarge { actual, max } if actual == MAX_FRAME_SIZE_DEFAULT + 1 && max == MAX_FRAME_SIZE_DEFAULT)
    );

    // Same expectation through the explicit-cap variant.
    let (mut tx, _rx) = duplex(8);
    let err = shamir_transport_tcp::framing::write_frame_prereserved_with_cap(&mut tx, &frame, 16)
        .await
        .unwrap_err();
    assert!(
        matches!(err, FrameError::TooLarge { actual, max } if actual == MAX_FRAME_SIZE_DEFAULT + 1 && max == 16)
    );
}

/// Optim #1: oversized declaration is rejected before the buffer is resized.
#[tokio::test]
async fn read_frame_into_rejects_oversized() {
    let (mut a, mut b) = duplex(16);
    let too_big = (MAX_FRAME_SIZE_DEFAULT as u32 + 1).to_be_bytes();
    a.write_all(&too_big).await.unwrap();
    a.flush().await.unwrap();
    let mut buf = Vec::new();
    let err = read_frame_into(&mut b, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::TooLarge { .. }));
    assert_eq!(buf.len(), 0);
}

/// Optim #7: write_frame_into reuses caller buffer + emits len+payload
/// in a single write_all (bench-confirmed halves TLS record overhead).
#[tokio::test]
async fn write_frame_into_round_trip_reuses_buffer() {
    let (mut a, mut b) = duplex(64 * 1024);
    let mut scratch = Vec::with_capacity(2048);
    let initial_cap = scratch.capacity();

    for sz in [16usize, 256, 1024, 256, 16] {
        let payload = vec![0xa5u8; sz];
        write_frame_into(&mut a, &payload, &mut scratch)
            .await
            .unwrap();
        let got = read_frame(&mut b, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
        assert_eq!(got, payload);
    }
    assert_eq!(
        scratch.capacity(),
        initial_cap,
        "scratch capacity must not grow when frames stay below initial size"
    );
}

// ── Miri-safe tests ──────────────────────────────────────────────────────────
//
// These two tests use `std::io::Cursor` (always `Poll::Ready`, no mio/IOCP)
// and a current-thread Tokio runtime built WITHOUT `.enable_io()`.  That means
// the mio `Selector` is never created, so `cargo miri test` can run them.
//
// Run with:
//   cargo +nightly miri test -p shamir-transport-tcp read_frame_into_miri
//
// They vet the buffer-fill path in `read_frame_into`:
//   • happy path  — the caller sees exactly the payload.
//   • error path  — truncated payload → `UnexpectedEof` → buf left empty.

/// Happy-path: the buffer holds exactly the payload.
#[test]
fn read_frame_into_miri_roundtrip_no_io_driver() {
    // Current-thread runtime WITHOUT .enable_io() — mio Selector never created.
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        let payload: &[u8] = b"hello shamir";
        let mut framed: Vec<u8> = Vec::new();
        framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        framed.extend_from_slice(payload);

        let mut cursor = std::io::Cursor::new(framed);
        let mut buf = Vec::new();
        read_frame_into(&mut cursor, 1024, &mut buf).await.unwrap();

        assert_eq!(&buf[..], payload);
    });
}

/// Error-path: truncated payload triggers `UnexpectedEof`; buf must be empty.
#[test]
fn read_frame_into_miri_partial_read_clears_buf() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        // Claim 32 bytes but supply 4: the read hits EOF.
        let mut framed: Vec<u8> = Vec::new();
        framed.extend_from_slice(&32u32.to_be_bytes());
        framed.extend_from_slice(&[0xffu8; 4]); // only 4 bytes instead of 32

        let mut cursor = std::io::Cursor::new(framed);
        let mut buf = Vec::new();
        let result = read_frame_into(&mut cursor, 1024, &mut buf).await;

        assert!(
            result.is_err(),
            "expected an error due to truncated payload"
        );
        assert!(
            buf.is_empty(),
            "buf must be cleared after error; found {} bytes",
            buf.len()
        );
    });
}

/// Optim #7: write_frame produces byte-identical wire output to
/// write_frame_into (single concatenated write vs two separate writes
/// from the original implementation).
#[tokio::test]
async fn write_frame_and_write_frame_into_produce_identical_bytes() {
    let payload = vec![0xefu8; 1234];

    let (mut a1, mut b1) = duplex(8 * 1024);
    write_frame(&mut a1, &payload).await.unwrap();
    let frame1 = read_frame(&mut b1, MAX_FRAME_SIZE_DEFAULT).await.unwrap();

    let (mut a2, mut b2) = duplex(8 * 1024);
    let mut scratch = Vec::new();
    write_frame_into(&mut a2, &payload, &mut scratch)
        .await
        .unwrap();
    let frame2 = read_frame(&mut b2, MAX_FRAME_SIZE_DEFAULT).await.unwrap();

    assert_eq!(frame1, frame2);
    assert_eq!(frame1, payload);
}

/// §3.4: write_frame_prereserved produces byte-identical wire output to
/// write_frame_into — the only change is the memcpy to prepend the length
/// prefix is eliminated (caller serializes directly into a pre-length-prefixed
/// buffer).
#[tokio::test]
async fn write_frame_prereserved_produces_identical_bytes() {
    // Test across several payload sizes including large ones (simulating
    // multi-MB SELECT responses).
    for &size in &[1usize, 64, 1024, 16 * 1024, 256 * 1024] {
        let payload = vec![0xabu8; size];

        // write_frame_into path (the old way: scratch + prepend).
        let (mut a1, mut b1) = duplex(size + 1024);
        let mut scratch = Vec::new();
        write_frame_into(&mut a1, &payload, &mut scratch)
            .await
            .unwrap();
        let frame1 = read_frame(&mut b1, MAX_FRAME_SIZE_DEFAULT).await.unwrap();

        // write_frame_prereserved path (the new way: caller pre-prefixes).
        let len = payload.len() as u32;
        let mut buf = Vec::with_capacity(4 + payload.len());
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(&payload);
        let (mut a2, mut b2) = duplex(size + 1024);
        write_frame_prereserved(&mut a2, &buf).await.unwrap();
        let frame2 = read_frame(&mut b2, MAX_FRAME_SIZE_DEFAULT).await.unwrap();

        assert_eq!(frame1, frame2, "size {size}: frames differ");
        assert_eq!(frame1, payload, "size {size}: frame != payload");
    }
}

/// §3.4: write_frame_prereserved rejects malformed buffers (short buffer,
/// length-prefix mismatch) with `MalformedBuffer`, and only rejects a
/// WELL-FORMED buffer whose declared payload exceeds the frame cap with
/// `TooLarge` — defensive contract check.
#[tokio::test]
async fn write_frame_prereserved_rejects_malformed_buffers() {
    let (_a, _b) = duplex(1024);

    // Buffer too small (< 4 bytes).
    let (mut a1, _) = duplex(1024);
    let result = write_frame_prereserved(&mut a1, &[0u8; 3]).await;
    assert!(matches!(result, Err(FrameError::MalformedBuffer(_))));

    // Declared length doesn't match actual payload.
    let (mut a2, _) = duplex(1024);
    let mut bad = vec![0u8; 4 + 100];
    bad[0..4].copy_from_slice(&999u32.to_be_bytes()); // says 999, has 100
    let result = write_frame_prereserved(&mut a2, &bad).await;
    assert!(matches!(result, Err(FrameError::MalformedBuffer(_))));

    // Well-formed buffer, but the declared payload exceeds the frame cap.
    let (mut a3, _) = duplex(1024);
    let mut oversized = Vec::with_capacity(4 + MAX_FRAME_SIZE_DEFAULT + 1);
    oversized.extend_from_slice(&((MAX_FRAME_SIZE_DEFAULT + 1) as u32).to_be_bytes());
    oversized.resize(4 + MAX_FRAME_SIZE_DEFAULT + 1, 0);
    let result = write_frame_prereserved(&mut a3, &oversized).await;
    assert!(matches!(result, Err(FrameError::TooLarge { .. })));
}

/// RV-TRANSPORT-TCP-884DDBF5: a buffer whose prefix declares a length that is
/// BOTH oversized (> cap) AND mismatched with the actual payload is reported
/// as `MalformedBuffer`, not `TooLarge` — the malformed-buffer contract takes
/// priority over the size cap. On the old code the cap check ran first and
/// returned `TooLarge`.
#[tokio::test]
async fn write_frame_prereserved_oversized_mismatch_is_malformed_not_too_large() {
    let mut buf = Vec::with_capacity(4 + 10);
    buf.extend_from_slice(&((MAX_FRAME_SIZE_DEFAULT + 2) as u32).to_be_bytes());
    buf.resize(4 + 10, 0);
    let (mut a, _b) = duplex(1024);
    let result = write_frame_prereserved(&mut a, &buf).await;
    assert!(
        matches!(result, Err(FrameError::MalformedBuffer(_))),
        "got: {result:?}"
    );
}
