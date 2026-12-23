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

    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = received.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if received.len() > MAX_HEAD_BYTES {
            return Err(ClientError::Protocol("REST reply head too large".into()));
        }
        let read = tls.read(&mut chunk).await?;
        if read == 0 {
            return Err(ClientError::Protocol("REST reply cut short".into()));
        }
        received.extend_from_slice(&chunk[..read]);
    };
    let (status, length) = parse_head(&received[..head_end])
        .ok_or_else(|| ClientError::Protocol("malformed REST reply head".into()))?;
    if length > MAX_BODY_BYTES {
        return Err(ClientError::Protocol("REST reply body too large".into()));
    }
    let mut body = received.split_off(head_end);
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
