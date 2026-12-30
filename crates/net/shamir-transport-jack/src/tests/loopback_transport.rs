use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream as BlockingTcpStream};
use std::time::Duration;

use mcp_jack::client::transport::{HttpRequest, HttpResponse, Transport, TransportError};

const HTTP_BODY_LIMIT: usize = 2 * 1024 * 1024;
const HTTP_HEADER_LIMIT: usize = 64 * 1024;

/// Blocking HTTP/1.1 transport for these tests; it refuses everything but a literal loopback.
pub(super) struct LoopbackHttpTransport;

impl Transport for LoopbackHttpTransport {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        loopback_round_trip(request)
    }
}

fn loopback_round_trip(request: HttpRequest) -> Result<HttpResponse, TransportError> {
    let destination = request
        .url
        .parse::<http::Uri>()
        .map_err(|error| transport_error(format!("invalid URL: {error}")))?;
    if destination.scheme_str() != Some("http") {
        return Err(transport_error("only plain HTTP is supported"));
    }
    let host_text = destination
        .host()
        .ok_or_else(|| transport_error("URL has no host"))?;
    let host = host_text
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .map_err(|_| transport_error("host must be a literal loopback IP"))?;
    if !host.is_loopback() {
        return Err(transport_error("destination is not loopback"));
    }
    let port = destination.port_u16().unwrap_or(80);
    let address = SocketAddr::new(host, port);
    let target = destination
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str);
    let method = http::Method::from_bytes(request.method.as_bytes())
        .map_err(|error| transport_error(format!("invalid method: {error}")))?;
    if method == http::Method::CONNECT {
        return Err(transport_error("CONNECT is not supported"));
    }

    let authority = destination
        .authority()
        .ok_or_else(|| transport_error("URL has no authority"))?
        .as_str();
    let mut headers: Vec<(String, http::HeaderValue)> =
        Vec::with_capacity(request.headers.len() + 2);
    for (name, value) in request.headers {
        let name = http::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| transport_error(format!("invalid header name: {error}")))?;
        let value = http::header::HeaderValue::from_bytes(value.as_bytes())
            .map_err(|error| transport_error(format!("invalid header value: {error}")))?;
        if name == http::header::CONTENT_LENGTH || name == http::header::TRANSFER_ENCODING {
            return Err(transport_error(
                "caller-supplied HTTP framing is not supported",
            ));
        }
        if name == http::header::HOST
            && (value.to_str().ok() != Some(authority)
                || headers.iter().any(|(existing, _)| existing == "host"))
        {
            return Err(transport_error("invalid or duplicate Host header"));
        }
        headers.push((name.as_str().to_owned(), value));
    }
    if !headers.iter().any(|(name, _)| name == "host") {
        headers.push((
            "host".to_owned(),
            http::HeaderValue::from_str(authority)
                .map_err(|error| transport_error(format!("invalid Host authority: {error}")))?,
        ));
    }
    let length = u32::try_from(request.body.len())
        .map_err(|_| transport_error("request body exceeds HTTP/1.1 framing capacity"))?;
    headers.push((
        "content-length".to_owned(),
        http::HeaderValue::from_str(&length.to_string())
            .map_err(|error| transport_error(format!("invalid Content-Length: {error}")))?,
    ));
    headers.push((
        "connection".to_owned(),
        http::HeaderValue::from_static("close"),
    ));

    let mut stream = BlockingTcpStream::connect_timeout(&address, Duration::from_secs(3))
        .map_err(|error| transport_error(format!("connect failed: {error}")))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .and_then(|_| stream.set_write_timeout(Some(Duration::from_secs(5))))
        .map_err(|error| transport_error(format!("socket timeout setup failed: {error}")))?;
    write!(stream, "{} {} HTTP/1.1\r\n", method.as_str(), target)
        .map_err(|error| transport_error(format!("request write failed: {error}")))?;
    for (name, value) in &headers {
        write!(
            stream,
            "{name}: {}\r\n",
            value.to_str().map_err(|error| {
                transport_error(format!("header is not valid text: {error}"))
            })?
        )
        .map_err(|error| transport_error(format!("request write failed: {error}")))?;
    }
    stream
        .write_all(b"\r\n")
        .and_then(|_| stream.write_all(&request.body))
        .map_err(|error| transport_error(format!("request write failed: {error}")))?;

    read_http_response(BufReader::new(stream))
}

fn read_http_response(
    mut reader: BufReader<BlockingTcpStream>,
) -> Result<HttpResponse, TransportError> {
    let mut interim_responses = 0;
    let (status, headers) = loop {
        let status_line = read_http_line(&mut reader, 8 * 1024)?;
        let mut status_parts = status_line.split_ascii_whitespace();
        let version = status_parts.next().unwrap_or_default();
        let status = status_parts
            .next()
            .ok_or_else(|| transport_error("missing HTTP status"))?
            .parse::<u16>()
            .map_err(|error| transport_error(format!("invalid HTTP status: {error}")))?;
        if version != "HTTP/1.1" && version != "HTTP/1.0" {
            return Err(transport_error("unsupported HTTP version"));
        }
        let mut headers = Vec::new();
        let mut header_bytes = status_line.len();
        loop {
            let line = read_http_line(&mut reader, HTTP_HEADER_LIMIT)?;
            header_bytes = header_bytes
                .checked_add(line.len() + 2)
                .ok_or_else(|| transport_error("HTTP header size overflow"))?;
            if header_bytes > HTTP_HEADER_LIMIT {
                return Err(transport_error("HTTP headers exceed limit"));
            }
            if line.is_empty() {
                break;
            }
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| transport_error("malformed HTTP response header"))?;
            let name = http::header::HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                transport_error(format!("invalid response header name: {error}"))
            })?;
            let value = value.trim_matches([' ', '\t']);
            let value =
                http::header::HeaderValue::from_bytes(value.as_bytes()).map_err(|error| {
                    transport_error(format!("invalid response header value: {error}"))
                })?;
            headers.push((
                name.as_str().to_owned(),
                value
                    .to_str()
                    .map_err(|error| {
                        transport_error(format!("response header is not valid text: {error}"))
                    })?
                    .to_owned(),
            ));
        }
        if status != 100 {
            break (status, headers);
        }
        interim_responses += 1;
        if interim_responses > 8 {
            return Err(transport_error("too many interim HTTP responses"));
        }
    };

    let content_lengths = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.parse::<usize>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| transport_error(format!("invalid Content-Length: {error}")))?;
    if content_lengths.windows(2).any(|pair| pair[0] != pair[1]) {
        return Err(transport_error("conflicting Content-Length headers"));
    }
    let is_chunked = headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked")
    });
    if is_chunked && !content_lengths.is_empty() {
        return Err(transport_error(
            "response has both chunked encoding and Content-Length",
        ));
    }
    if headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding") && !value.eq_ignore_ascii_case("chunked")
    }) {
        return Err(transport_error("unsupported response Transfer-Encoding"));
    }
    let body = if status == 100 || status == 204 || status == 304 {
        Vec::new()
    } else if is_chunked {
        read_chunked_body(&mut reader)?
    } else if let Some(length) = content_lengths.first().copied() {
        if length > HTTP_BODY_LIMIT {
            return Err(transport_error("HTTP response body exceeds limit"));
        }
        let mut body = vec![0; length];
        reader
            .read_exact(&mut body)
            .map_err(|error| transport_error(format!("response body read failed: {error}")))?;
        body
    } else {
        let mut body = Vec::new();
        reader
            .take((HTTP_BODY_LIMIT + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|error| transport_error(format!("response body read failed: {error}")))?;
        if body.len() > HTTP_BODY_LIMIT {
            return Err(transport_error("HTTP response body exceeds limit"));
        }
        body
    };
    Ok(HttpResponse::new(status, headers, body))
}

fn read_chunked_body(reader: &mut BufReader<BlockingTcpStream>) -> Result<Vec<u8>, TransportError> {
    let mut body = Vec::new();
    loop {
        let line = read_http_line(reader, 8 * 1024)?;
        let size_text = line.split(';').next().unwrap_or_default();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|error| transport_error(format!("invalid chunk size: {error}")))?;
        if size > HTTP_BODY_LIMIT.saturating_sub(body.len()) {
            return Err(transport_error("HTTP response body exceeds limit"));
        }
        if size == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = read_http_line(reader, HTTP_HEADER_LIMIT)?;
                trailer_bytes = trailer_bytes
                    .checked_add(trailer.len() + 2)
                    .ok_or_else(|| transport_error("HTTP trailer size overflow"))?;
                if trailer_bytes > HTTP_HEADER_LIMIT {
                    return Err(transport_error("HTTP trailers exceed limit"));
                }
                if trailer.is_empty() {
                    return Ok(body);
                }
            }
        }
        let old_len = body.len();
        body.resize(old_len + size, 0);
        reader
            .read_exact(&mut body[old_len..])
            .map_err(|error| transport_error(format!("chunk read failed: {error}")))?;
        let mut ending = [0; 2];
        reader
            .read_exact(&mut ending)
            .map_err(|error| transport_error(format!("chunk terminator read failed: {error}")))?;
        if ending != *b"\r\n" {
            return Err(transport_error("invalid chunk terminator"));
        }
    }
}

fn read_http_line(
    reader: &mut BufReader<BlockingTcpStream>,
    limit: usize,
) -> Result<String, TransportError> {
    let mut line = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .map_err(|error| transport_error(format!("HTTP header read failed: {error}")))?;
        if available.is_empty() {
            return Err(transport_error("unexpected EOF in HTTP headers"));
        }
        let count = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(count) > limit {
            return Err(transport_error("HTTP line exceeds limit"));
        }
        let complete = available.get(count.saturating_sub(1)) == Some(&b'\n');
        line.extend_from_slice(&available[..count]);
        reader.consume(count);
        if complete {
            if !line.ends_with(b"\r\n") {
                return Err(transport_error("HTTP line does not end in CRLF"));
            }
            line.truncate(line.len() - 2);
            return String::from_utf8(line)
                .map_err(|error| transport_error(format!("HTTP line is not UTF-8: {error}")));
        }
    }
}

fn transport_error(message: impl Into<String>) -> TransportError {
    TransportError::Transport(format!("jack test HTTP transport: {}", message.into()))
}

#[test]
fn loopback_transport_refuses_tls_and_non_loopback_destinations_before_connecting() {
    let request = |url: &str| HttpRequest {
        method: "POST".to_owned(),
        url: url.to_owned(),
        headers: Vec::new(),
        body: Vec::new(),
    };

    assert!(matches!(
        loopback_round_trip(request("https://127.0.0.1:8080/mcp")),
        Err(TransportError::Transport(message)) if message.contains("only plain HTTP is supported")
    ));
    assert!(matches!(
        loopback_round_trip(request("http://example.test:8080/mcp")),
        Err(TransportError::Transport(message)) if message.contains("host must be a literal loopback IP")
    ));
}
