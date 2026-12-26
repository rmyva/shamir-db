//! HTTP/1.1 request head parsing and bounded head reading.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Request head parsing failure reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadParseError {
    /// The head violated HTTP/1.1 framing or header syntax rules.
    Malformed,
    /// The head carried more headers than allowed.
    TooManyHeaders,
}

/// A single raw header field.
#[cfg_attr(feature = "testsupport", derive(Debug))]
struct HeaderField {
    name: String,
    value: Vec<u8>,
}

/// Parsed HTTP/1.1 request head.
#[cfg_attr(feature = "testsupport", derive(Debug))]
pub struct RequestHead {
    method: String,
    target: String,
    headers: Vec<HeaderField>,
    content_length: Option<u64>,
}

impl RequestHead {
    /// Request method (uppercase token).
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Request target path.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Declared `Content-Length`, when present.
    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    /// First value of the lower-case header `name`, if present.
    pub fn single_header(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|field| field.name == name)
            .map(|field| field.value.as_slice())
    }

    /// Whether the lower-case header `name` is present.
    pub fn has_header(&self, name: &str) -> bool {
        self.headers.iter().any(|field| field.name == name)
    }
}

/// Parse a complete raw request head (including the trailing `\r\n\r\n`).
pub(crate) fn parse_head(raw: &[u8], max_headers: usize) -> Result<RequestHead, HeadParseError> {
    let body_start = strip_head_suffix(raw)?;
    validate_line_endings(&raw[..body_start])?;
    let lines: Vec<&[u8]> = raw[..body_start].split(|&b| b == b'\n').collect();
    let (method, target) = parse_request_line(strip_cr(lines.first().copied().unwrap_or(&[])))?;

    let header_lines = lines.len().saturating_sub(1);
    if header_lines > max_headers {
        return Err(HeadParseError::TooManyHeaders);
    }

    let mut headers = Vec::with_capacity(header_lines);
    let mut content_length: Option<u64> = None;
    for line in &lines[1..] {
        let line = strip_cr(line);
        let (name, value) = parse_header_line(line)?;
        if name == "transfer-encoding" {
            return Err(HeadParseError::Malformed);
        }
        if SINGLETON_HEADERS.contains(&name.as_str())
            && headers.iter().any(|f: &HeaderField| f.name == name)
        {
            return Err(HeadParseError::Malformed);
        }
        if name == "content-length" {
            content_length = Some(parse_content_length(&value)?);
        }
        headers.push(HeaderField { name, value });
    }

    Ok(RequestHead {
        method,
        target,
        headers,
        content_length,
    })
}

/// Headers that must appear at most once.
const SINGLETON_HEADERS: [&str; 9] = [
    "host",
    "content-length",
    "content-type",
    "authorization",
    "x-shamir-rest-nonce",
    "x-shamir-proof",
    "x-shamir-request-id",
    "content-encoding",
    "expect",
];

/// Require the `\r\n\r\n` suffix and return the head length without it.
fn strip_head_suffix(raw: &[u8]) -> Result<usize, HeadParseError> {
    if raw.ends_with(b"\r\n\r\n") {
        Ok(raw.len() - 4)
    } else {
        Err(HeadParseError::Malformed)
    }
}

/// Every `\n` must be preceded by `\r` and every `\r` followed by `\n`.
fn validate_line_endings(head: &[u8]) -> Result<(), HeadParseError> {
    for (i, &b) in head.iter().enumerate() {
        let prev = if i == 0 { None } else { Some(head[i - 1]) };
        let next = head.get(i + 1).copied();
        if b == b'\n' && prev != Some(b'\r') {
            return Err(HeadParseError::Malformed);
        }
        if b == b'\r' && next != Some(b'\n') {
            return Err(HeadParseError::Malformed);
        }
    }
    Ok(())
}

/// Drop one trailing `\r` from a `\n`-split line.
fn strip_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Parse and validate the request line.
fn parse_request_line(line: &[u8]) -> Result<(String, String), HeadParseError> {
    let tokens: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
    if tokens.len() != 3 {
        return Err(HeadParseError::Malformed);
    }
    let (method_raw, target_raw, version) = (tokens[0], tokens[1], tokens[2]);
    if method_raw.is_empty()
        || !method_raw.iter().all(|&b| is_tchar(b))
        || target_raw.is_empty()
        || !target_raw.iter().all(|&b| (0x21..=0x7e).contains(&b))
        || version != b"HTTP/1.1"
        || line.contains(&b'\t')
    {
        return Err(HeadParseError::Malformed);
    }
    Ok((
        String::from_utf8(method_raw.to_vec()).map_err(|_| HeadParseError::Malformed)?,
        String::from_utf8(target_raw.to_vec()).map_err(|_| HeadParseError::Malformed)?,
    ))
}

/// RFC 7230 `tchar`.
fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Parse and validate one header line into a lower-case name and trimmed
/// value.
fn parse_header_line(line: &[u8]) -> Result<(String, Vec<u8>), HeadParseError> {
    if line.is_empty() || line.first() == Some(&b' ') || line.first() == Some(&b'\t') {
        return Err(HeadParseError::Malformed);
    }
    let colon = line
        .iter()
        .position(|&b| b == b':')
        .ok_or(HeadParseError::Malformed)?;
    let name_raw = &line[..colon];
    if name_raw.is_empty() || !name_raw.iter().all(|&b| is_tchar(b)) {
        return Err(HeadParseError::Malformed);
    }
    let value = trim_ows(&line[colon + 1..]);
    if value.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(HeadParseError::Malformed);
    }
    let name = String::from_utf8(name_raw.to_vec())
        .map_err(|_| HeadParseError::Malformed)?
        .to_ascii_lowercase();
    Ok((name, value.to_vec()))
}

/// Trim leading and trailing OWS (` ` / `\t`).
fn trim_ows(value: &[u8]) -> &[u8] {
    let start = value
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map_or(start, |p| p + 1);
    &value[start..end]
}

/// Parse a canonical ASCII-digit `Content-Length`.
fn parse_content_length(value: &[u8]) -> Result<u64, HeadParseError> {
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return Err(HeadParseError::Malformed);
    }
    value
        .iter()
        .try_fold(0u64, |acc, &b| {
            acc.checked_mul(10)
                .and_then(|a| a.checked_add(u64::from(b - b'0')))
        })
        .ok_or(HeadParseError::Malformed)
}

/// A parsed head plus stream bytes read past the head.
pub(crate) struct HeadRead {
    pub(crate) head: RequestHead,
    pub(crate) leftover: Vec<u8>,
}

/// Bounded head reading failure reasons.
#[derive(Debug)]
pub(crate) enum HeadReadError {
    /// Underlying stream error.
    Io,
    /// The head deadline elapsed.
    Timeout,
    /// The head exceeded the byte limit.
    TooLarge,
    /// The head carried too many headers.
    TooManyHeaders,
    /// The head violated framing or syntax rules.
    Malformed,
    /// The stream closed before a complete head arrived.
    Incomplete,
}

/// Read a bounded HTTP/1.1 request head from `stream` before `deadline`.
pub(crate) async fn read_head<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_bytes: usize,
    max_headers: usize,
    deadline: Duration,
) -> Result<HeadRead, HeadReadError> {
    tokio::time::timeout(deadline, read_head_inner(stream, max_bytes, max_headers))
        .await
        .map_err(|_| HeadReadError::Timeout)?
}

/// Loop-read the stream until a complete head is buffered.
async fn read_head_inner<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_bytes: usize,
    max_headers: usize,
) -> Result<HeadRead, HeadReadError> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let mut chunk = [0u8; 1024];
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|_| HeadReadError::Io)?;
        if read == 0 {
            return Err(HeadReadError::Incomplete);
        }
        for (i, &byte) in chunk[..read].iter().enumerate() {
            let prev = buf.last().copied();
            if byte == b'\n' && prev != Some(b'\r') {
                return Err(HeadReadError::Malformed);
            }
            if prev == Some(b'\r') && byte != b'\n' {
                return Err(HeadReadError::Malformed);
            }
            buf.push(byte);
            if buf.len() > max_bytes {
                return Err(HeadReadError::TooLarge);
            }
            if buf.ends_with(b"\r\n\r\n") {
                let head = match parse_head(&buf, max_headers) {
                    Ok(head) => head,
                    Err(HeadParseError::TooManyHeaders) => {
                        return Err(HeadReadError::TooManyHeaders)
                    }
                    Err(HeadParseError::Malformed) => return Err(HeadReadError::Malformed),
                };
                return Ok(HeadRead {
                    head,
                    leftover: chunk[i + 1..read].to_vec(),
                });
            }
        }
    }
}
