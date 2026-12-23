//! Bounded `Content-Length` request body reading.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Bounded body reading failure reasons.
#[derive(Debug)]
pub(crate) enum BodyReadError {
    /// Underlying stream error.
    Io,
    /// The body deadline elapsed.
    Timeout,
    /// The body exceeded the byte limit.
    TooLarge,
    /// The stream closed before the declared body length arrived.
    Incomplete,
}

/// Read exactly `content_length` body bytes, seeded with `leftover` bytes
/// already read from the stream after the request head.
pub(crate) async fn read_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    leftover: Vec<u8>,
    content_length: usize,
    max_body_bytes: usize,
    deadline: Duration,
) -> Result<Vec<u8>, BodyReadError> {
    if content_length > max_body_bytes {
        return Err(BodyReadError::TooLarge);
    }
    tokio::time::timeout(deadline, read_body_inner(stream, leftover, content_length))
        .await
        .map_err(|_| BodyReadError::Timeout)?
}

/// Read the body until exactly `content_length` bytes are buffered.
async fn read_body_inner<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut leftover: Vec<u8>,
    content_length: usize,
) -> Result<Vec<u8>, BodyReadError> {
    if leftover.len() >= content_length {
        leftover.truncate(content_length);
        return Ok(leftover);
    }
    let mut buf = leftover;
    while buf.len() < content_length {
        let remaining = content_length - buf.len();
        let mut chunk = [0u8; 4096];
        let take = remaining.min(chunk.len());
        let read = stream
            .read(&mut chunk[..take])
            .await
            .map_err(|_| BodyReadError::Io)?;
        if read == 0 {
            return Err(BodyReadError::Incomplete);
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    Ok(buf)
}
