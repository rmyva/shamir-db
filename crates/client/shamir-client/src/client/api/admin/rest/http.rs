//! One HTTP/1.1 exchange over TLS: one request per connection, no redirects,
//! no retries.

use std::sync::atomic::{AtomicBool, Ordering};

use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::error::ClientError;

/// Largest response head read.
const MAX_HEAD_BYTES: usize = 16 * 1024;

/// Largest response body read.
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Host and port of an authority; a missing port means 443.
pub(super) fn split_authority(authority: &str) -> (&str, u16) {
    if let Some(bracketed) = authority.strip_prefix('[') {
        if let Some((host, rest)) = bracketed.split_once(']') {
            let port = rest.strip_prefix(':').and_then(|p| p.parse().ok());
            return (host, port.unwrap_or(443));
        }
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => match port.parse() {
            Ok(port) => (host, port),
            Err(_) => (authority, 443),
        },
        _ => (authority, 443),
    }
}

/// Accumulated reply-head bytes with a split-independent size check.
///
/// The limit applies to the head itself (the bytes up to and including the
/// `\r\n\r\n` delimiter), never to body bytes arriving in the same read,
/// and the verdict is the same however the stream split the bytes across
/// reads. Earlier bytes are not rescanned: only the last three could
/// complete a delimiter seen in a previous push.
#[derive(Default)]
pub(super) struct HeadBuf {
    buf: Vec<u8>,
    searched: usize,
}

/// Outcome of one [`HeadBuf::push`].
pub(super) enum HeadScan {
    /// No delimiter yet; keep reading.
    Partial,
    /// The head is complete: `body` holds bytes of the same read that
    /// follow the delimiter.
    Complete { body: Vec<u8> },
}

/// Offset just past the `\r\n\r\n` delimiter in `buf`, searching only from
/// `from` (three bytes back can complete an earlier partial delimiter).
fn head_end(buf: &[u8], from: usize) -> Option<usize> {
    buf[from..]
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| from + at + 4)
}

impl HeadBuf {
    /// The complete head bytes (after [`HeadScan::Complete`]).
    pub(super) fn bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Absorb one read. An error once the head itself reaches
    /// [`MAX_HEAD_BYTES`] without a delimiter, or exceeds it with one.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Result<HeadScan, ClientError> {
        let too_large = || ClientError::Protocol("REST reply head too large".into());
        self.buf.extend_from_slice(bytes);
        let from = self.searched.saturating_sub(3);
        if let Some(end) = head_end(&self.buf, from) {
            if end > MAX_HEAD_BYTES {
                return Err(too_large());
            }
            let body = self.buf.split_off(end);
            return Ok(HeadScan::Complete { body });
        }
        self.searched = self.buf.len();
        if self.buf.len() >= MAX_HEAD_BYTES {
            return Err(too_large());
        }
        Ok(HeadScan::Partial)
    }
}

/// Send `message` to `authority` and return the status and body of the reply.
///
/// `sent` is set before the first request byte is written: an error after
/// that leaves the outcome unknown.
pub(super) async fn exchange(
    connector: &TlsConnector,
    authority: &str,
    message: &[u8],
    sent: &AtomicBool,
) -> Result<(u16, Vec<u8>), ClientError> {
    let (host, port) = split_authority(authority);
    let name =
        ServerName::try_from(host.to_owned()).map_err(|e| ClientError::tls("server name", e))?;
    let tcp = TcpStream::connect((host, port)).await?;
    let mut tls = connector.connect(name, tcp).await?;
    sent.store(true, Ordering::Release);
    tls.write_all(message).await?;
    tls.flush().await?;

    let mut head = HeadBuf::default();
    let mut chunk = [0u8; 4096];
    let (status, length, mut body) = loop {
        let read = tls.read(&mut chunk).await?;
        if read == 0 {
            return Err(ClientError::Protocol("REST reply cut short".into()));
        }
        if let HeadScan::Complete { body } = head.push(&chunk[..read])? {
            let parsed = parse_head(head.bytes())
                .ok_or_else(|| ClientError::Protocol("malformed REST reply head".into()))?;
            break (parsed.0, parsed.1, body);
        }
    };
    if length > MAX_BODY_BYTES {
        return Err(ClientError::Protocol("REST reply body too large".into()));
    }
    while body.len() < length {
        let read = tls.read(&mut chunk).await?;
        if read == 0 {
            return Err(ClientError::Protocol("REST reply cut short".into()));
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Ok((status, body))
}

/// Status code and `Content-Length` of a response head.
pub(super) fn parse_head(head: &[u8]) -> Option<(u16, usize)> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let status = lines.next()?.strip_prefix("HTTP/1.1 ")?;
    let status = status.split(' ').next()?.parse().ok()?;
    let length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())?;
    Some((status, length))
}
