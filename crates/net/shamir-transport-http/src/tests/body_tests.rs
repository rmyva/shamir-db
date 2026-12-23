//! Bounded `Content-Length` body reading tests.

use std::time::Duration;

use tokio::io::{duplex, AsyncWriteExt};

use crate::framing::body::{read_body, BodyReadError};

/// Leftover bytes covering the full body length are truncated exactly.
#[tokio::test]
async fn leftover_covers_full_body() {
    let (_client, mut server) = duplex(1024);
    let body = read_body(
        &mut server,
        b"abcdef".to_vec(),
        4,
        1024,
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    assert_eq!(body, b"abcd".to_vec());
}

/// Leftover bytes are combined with stream data to complete the body.
#[tokio::test]
async fn leftover_is_completed_from_stream() {
    let (mut client, mut server) = duplex(1024);
    client.write_all(b"cde").await.unwrap();
    client.flush().await.unwrap();
    let body = read_body(&mut server, b"ab".to_vec(), 5, 1024, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(body, b"abcde".to_vec());
}

/// A zero length body is empty even when leftover bytes exist.
#[tokio::test]
async fn zero_length_body_is_empty() {
    let (_client, mut server) = duplex(1024);
    let body = read_body(
        &mut server,
        b"junk".to_vec(),
        0,
        1024,
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    assert!(body.is_empty());
}

/// Content lengths above `max_body_bytes` fail before reading.
#[tokio::test]
async fn oversize_content_length_is_rejected() {
    let (_client, mut server) = duplex(1024);
    let error = read_body(&mut server, Vec::new(), 4096, 1024, Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(matches!(error, BodyReadError::TooLarge));
}

/// EOF before the declared length arrives fails with `Incomplete`.
#[tokio::test]
async fn incomplete_body_is_rejected() {
    let (mut client, mut server) = duplex(1024);
    client.write_all(b"ab").await.unwrap();
    client.flush().await.unwrap();
    drop(client);
    let error = read_body(&mut server, Vec::new(), 5, 1024, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(error, BodyReadError::Incomplete));
}

/// An idle partial body past the deadline fails with `Timeout`.
#[tokio::test(start_paused = true)]
async fn body_read_times_out() {
    let (mut client, mut server) = duplex(1024);
    client.write_all(b"ab").await.unwrap();
    client.flush().await.unwrap();
    let error = read_body(&mut server, Vec::new(), 5, 1024, Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(matches!(error, BodyReadError::Timeout));
}
