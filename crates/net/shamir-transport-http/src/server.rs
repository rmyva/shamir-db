//! TLS 1.3 HTTPS REST server: accept loop, connection handling and routing.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::crypto::sha256;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::rest_nonce::layout::{
    decode_authorization_header, decode_rest_proof_header, parse_request_id_header,
    HEADER_AUTHORIZATION, HEADER_SHAMIR_PROOF, HEADER_SHAMIR_REQUEST_ID, HEADER_SHAMIR_REST_NONCE,
    REST_CONTENT_TYPE,
};
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::config::RestServerConfig;
use crate::dispatch::{
    RestConnectionGate, RestDispatchError, RestDispatcher, RestHeld, RestRequestHead,
    RestSessionVerifier, RestVerifyError,
};
use crate::framing::{read_body, read_head, BodyReadError, HeadReadError, RequestHead};
use crate::route::{resolve_route, Route, RouteError};

/// #2617 reservation-lifetime regressions: driven through the REAL
/// `process_request` over a duplex pipe, child of this module so the
/// private request/response types stay test-visible without widening any
/// production visibility.
#[cfg(test)]
#[path = "tests/session_tests.rs"]
mod reservation_lifetime;

/// How long to keep reading (discarding) after the response so an
/// still-uploading client can receive it.
const LINGER_TIMEOUT: Duration = Duration::from_millis(500);

/// Upper bound on bytes discarded during the linger phase.
const LINGER_DISCARD_LIMIT: usize = 64 * 1024;

/// Server-level failure reasons.
#[derive(Debug, Error)]
pub enum RestServeError {
    /// The TLS configuration could not be built.
    #[error("TLS configuration: {0}")]
    Tls(#[from] rustls::Error),
}

/// Build a TLS 1.3-only, `http/1.1`-ALPN, no-0-RTT server config from
/// `base` (reusing its crypto provider and certificate resolver).
pub fn tls13_http_config(
    base: &rustls::ServerConfig,
) -> Result<Arc<rustls::ServerConfig>, rustls::Error> {
    let builder = rustls::ServerConfig::builder_with_provider(base.crypto_provider().clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let mut tls = builder
        .with_no_client_auth()
        .with_cert_resolver(base.cert_resolver.clone());
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    tls.max_early_data_size = 0;
    Ok(Arc::new(tls))
}

/// HTTP response status codes used by this server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestStatus {
    /// `200 OK`.
    Ok,
    /// `400 Bad Request`.
    BadRequest,
    /// `401 Unauthorized`.
    Unauthorized,
    /// `403 Forbidden`.
    Forbidden,
    /// `404 Not Found`.
    NotFound,
    /// `405 Method Not Allowed`.
    MethodNotAllowed,
    /// `408 Request Timeout`.
    RequestTimeout,
    /// `411 Length Required`.
    LengthRequired,
    /// `413 Payload Too Large`.
    PayloadTooLarge,
    /// `415 Unsupported Media Type`.
    UnsupportedMediaType,
    /// `429 Too Many Requests`.
    TooManyRequests,
    /// `431 Request Header Fields Too Large`.
    RequestHeaderFieldsTooLarge,
    /// `500 Internal Server Error`.
    InternalServerError,
    /// `503 Service Unavailable`.
    ServiceUnavailable,
}

impl RestStatus {
    /// Numeric HTTP status code.
    pub(crate) const fn code(self) -> u16 {
        match self {
            Self::Ok => 200,
            Self::BadRequest => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::RequestTimeout => 408,
            Self::LengthRequired => 411,
            Self::PayloadTooLarge => 413,
            Self::UnsupportedMediaType => 415,
            Self::TooManyRequests => 429,
            Self::RequestHeaderFieldsTooLarge => 431,
            Self::InternalServerError => 500,
            Self::ServiceUnavailable => 503,
        }
    }

    /// Canonical HTTP reason phrase.
    fn reason(&self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::BadRequest => "Bad Request",
            Self::Unauthorized => "Unauthorized",
            Self::Forbidden => "Forbidden",
            Self::NotFound => "Not Found",
            Self::MethodNotAllowed => "Method Not Allowed",
            Self::RequestTimeout => "Request Timeout",
            Self::LengthRequired => "Length Required",
            Self::PayloadTooLarge => "Payload Too Large",
            Self::UnsupportedMediaType => "Unsupported Media Type",
            Self::TooManyRequests => "Too Many Requests",
            Self::RequestHeaderFieldsTooLarge => "Request Header Fields Too Large",
            Self::InternalServerError => "Internal Server Error",
            Self::ServiceUnavailable => "Service Unavailable",
        }
    }
}

/// A complete HTTP response (status, optional `Allow`, fixed body).
struct RestResponse {
    status: RestStatus,
    allow: Option<&'static str>,
    body: Vec<u8>,
    /// Released after the response is written.
    retain: Vec<RestHeld>,
}

impl RestResponse {
    /// A response with an empty body and no `Allow` header.
    fn empty(status: RestStatus) -> Self {
        Self {
            status,
            allow: None,
            body: Vec::new(),
            retain: Vec::new(),
        }
    }
}

/// Accept TLS connections and serve REST requests until `shutdown` fires.
///
/// Every connection passes `gate` before its TLS handshake. On shutdown,
/// connections still receiving a request are closed; requests already
/// dispatched are drained (up to the configured connection drain timeout).
/// Every connection task is joined before this returns.
pub async fn serve(
    listener: TcpListener,
    base_tls_config: Arc<rustls::ServerConfig>,
    config: Arc<RestServerConfig>,
    verifier: Arc<dyn RestSessionVerifier>,
    dispatcher: Arc<dyn RestDispatcher>,
    gate: Arc<dyn RestConnectionGate>,
    shutdown: CancellationToken,
) -> Result<(), RestServeError> {
    let tls_config = tls13_http_config(&base_tls_config)?;
    let acceptor = TlsAcceptor::from(tls_config);
    let mut backoff = Duration::from_millis(10);
    let mut tasks: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            joined = tasks.join_next(), if !tasks.is_empty() => {
                let _ = joined;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((tcp, peer)) => {
                        backoff = Duration::from_millis(10);
                        // A refused socket is closed before any TLS work.
                        let Some(slot) = gate.admit(peer.ip()) else {
                            continue;
                        };
                        let acceptor = acceptor.clone();
                        let config = Arc::clone(&config);
                        let verifier = Arc::clone(&verifier);
                        let dispatcher = Arc::clone(&dispatcher);
                        let shutdown = shutdown.clone();
                        tasks.spawn(async move {
                            let _slot = slot;
                            let handshake = tokio::select! {
                                _ = shutdown.cancelled() => return,
                                handshake = tokio::time::timeout(
                                    config.limits().tls_handshake_timeout,
                                    acceptor.accept(tcp),
                                ) => handshake,
                            };
                            let Ok(Ok(stream)) = handshake else {
                                return;
                            };
                            handle_connection(
                                stream,
                                &config,
                                verifier.as_ref(),
                                dispatcher.as_ref(),
                                &shutdown,
                            )
                            .await;
                        });
                    }
                    Err(error) => {
                        if !accept_retry(&error, &mut backoff, &shutdown).await {
                            break;
                        }
                    }
                }
            }
        }
    }

    drain_tasks(&mut tasks, config.limits().connection_drain_timeout).await;
    Ok(())
}

/// Handle an accept error: continue immediately on transient resets, else
/// back off (cap 1s) while respecting shutdown. Returns false to stop.
async fn accept_retry(
    error: &std::io::Error,
    backoff: &mut Duration,
    shutdown: &CancellationToken,
) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
    ) {
        return true;
    }
    tokio::select! {
        _ = shutdown.cancelled() => false,
        _ = tokio::time::sleep(*backoff) => {
            *backoff = (*backoff * 2).min(Duration::from_secs(1));
            true
        }
    }
}

/// Drain spawned connection tasks until `duration` elapses, then abort the
/// rest and wait for them.
async fn drain_tasks(tasks: &mut JoinSet<()>, duration: Duration) {
    let deadline = tokio::time::Instant::now() + duration;
    while !tasks.is_empty() {
        match tokio::time::timeout_at(deadline, tasks.join_next()).await {
            Ok(joined) => {
                let _ = joined;
            }
            Err(_) => break,
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

/// Process exactly one request on `stream` and write the response.
async fn handle_connection<S>(
    mut stream: S,
    config: &RestServerConfig,
    verifier: &dyn RestSessionVerifier,
    dispatcher: &dyn RestDispatcher,
    shutdown: &CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if let Some(response) =
        process_request(&mut stream, config, verifier, dispatcher, shutdown).await
    {
        write_response(&mut stream, config, response).await;
    }
}

/// Read, route and dispatch a single request; `None` means no response is
/// sent (I/O failure, or shutdown before the request was complete).
async fn process_request<S>(
    stream: &mut S,
    config: &RestServerConfig,
    verifier: &dyn RestSessionVerifier,
    dispatcher: &dyn RestDispatcher,
    shutdown: &CancellationToken,
) -> Option<RestResponse>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let limits = config.limits();
    let read = tokio::select! {
        _ = shutdown.cancelled() => return None,
        read = read_head(
            stream,
            limits.max_head_bytes,
            limits.max_headers,
            limits.head_timeout,
        ) => read,
    };
    let head = match read {
        Ok(read) => read,
        Err(HeadReadError::Io) => return None,
        Err(HeadReadError::Timeout) => {
            return Some(RestResponse::empty(RestStatus::RequestTimeout))
        }
        Err(HeadReadError::TooLarge | HeadReadError::TooManyHeaders) => {
            return Some(RestResponse::empty(RestStatus::RequestHeaderFieldsTooLarge));
        }
        Err(HeadReadError::Malformed | HeadReadError::Incomplete) => {
            return Some(RestResponse::empty(RestStatus::BadRequest));
        }
    };
    let (head, leftover) = (head.head, head.leftover);

    if head
        .single_header("host")
        .is_none_or(|value| value.is_empty())
    {
        return Some(RestResponse::empty(RestStatus::BadRequest));
    }

    let route = match resolve_route(head.method(), head.target()) {
        Ok(route) => route,
        Err(RouteError::MalformedTarget) => {
            return Some(RestResponse::empty(RestStatus::BadRequest))
        }
        Err(RouteError::NotFound) => return Some(RestResponse::empty(RestStatus::NotFound)),
        Err(RouteError::MethodNotAllowed { allow }) => {
            let mut response = RestResponse::empty(RestStatus::MethodNotAllowed);
            response.allow = Some(allow);
            return Some(response);
        }
    };

    match route {
        Route::Ping => {
            if head.content_length().is_some_and(|len| len > 0) || head.has_header("expect") {
                return Some(RestResponse::empty(RestStatus::BadRequest));
            }
            Some(RestResponse::empty(RestStatus::Ok))
        }
        Route::Request => {
            let request = (head, leftover);
            handle_request(stream, config, verifier, dispatcher, shutdown, request).await
        }
    }
}

/// Handle the authenticated stateless request route.
async fn handle_request<S>(
    stream: &mut S,
    config: &RestServerConfig,
    verifier: &dyn RestSessionVerifier,
    dispatcher: &dyn RestDispatcher,
    shutdown: &CancellationToken,
    (head, leftover): (RequestHead, Vec<u8>),
) -> Option<RestResponse>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let limits = config.limits();
    let bad_request = || Some(RestResponse::empty(RestStatus::BadRequest));

    let declared = match head.content_length() {
        Some(len) => len,
        None => return Some(RestResponse::empty(RestStatus::LengthRequired)),
    };
    let body_len = match usize::try_from(declared) {
        Ok(len) if len <= limits.max_body_bytes => len,
        _ => return Some(RestResponse::empty(RestStatus::PayloadTooLarge)),
    };

    match head.single_header("content-type") {
        Some(value) if header_str(value) == Some(REST_CONTENT_TYPE) => {}
        _ => return Some(RestResponse::empty(RestStatus::UnsupportedMediaType)),
    }
    if head.has_header("content-encoding") {
        return Some(RestResponse::empty(RestStatus::UnsupportedMediaType));
    }
    if head.has_header("expect") {
        return bad_request();
    }

    let authorization = match header_value(&head, HEADER_AUTHORIZATION) {
        Ok(value) => value,
        Err(response) => return Some(response),
    };
    let nonce_header = match header_value(&head, HEADER_SHAMIR_REST_NONCE) {
        Ok(value) => value,
        Err(response) => return Some(response),
    };
    let proof_header = match header_value(&head, HEADER_SHAMIR_PROOF) {
        Ok(value) => value,
        Err(response) => return Some(response),
    };
    let request_id_header = match header_value(&head, HEADER_SHAMIR_REQUEST_ID) {
        Ok(value) => value,
        Err(response) => return Some(response),
    };

    let handle = match decode_authorization_header(&authorization) {
        Ok(handle) => handle,
        Err(_) => return bad_request(),
    };
    let nonce = match RestNonce::parse_wire(&nonce_header) {
        Ok(nonce) => nonce,
        Err(_) => return bad_request(),
    };
    let proof = match decode_rest_proof_header(&proof_header) {
        Ok(proof) => proof,
        Err(_) => return bad_request(),
    };
    let request_id = match parse_request_id_header(&request_id_header) {
        Ok(id) => id,
        Err(_) => return bad_request(),
    };

    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => return Some(RestResponse::empty(RestStatus::InternalServerError)),
    };
    let request = RestRequestHead {
        handle,
        nonce,
        proof,
        request_id,
        method: head.method().to_owned(),
        path: head.target().to_owned(),
        authority: config.authority().to_owned(),
        audience: config.audience().to_owned(),
        content_type: REST_CONTENT_TYPE.to_owned(),
        body_len,
    };
    let pending = match verifier.admit(request, now_ns) {
        Ok(pending) => pending,
        Err(error) => return Some(refusal(error)),
    };
    // The body's bytes are charged against the account's share of the shared
    // ingress budget BEFORE the body is read (CR #2597); a refused charge
    // answers 503 instead of reading an unbounded queue of bodies. A body
    // past the size cap is not charged: the read below answers 413 for it.
    let body_reservation = if body_len <= limits.max_body_bytes {
        match verifier.admit_body(&handle, body_len) {
            Some(reservation) => Some(reservation),
            None => return Some(RestResponse::empty(RestStatus::ServiceUnavailable)),
        }
    } else {
        None
    };

    let read = tokio::select! {
        _ = shutdown.cancelled() => return None,
        read = read_body(
            stream,
            leftover,
            body_len,
            limits.max_body_bytes,
            limits.body_timeout,
        ) => read,
    };
    let body = match read {
        Ok(body) => body,
        Err(BodyReadError::Io) => return None,
        Err(BodyReadError::Incomplete) => return bad_request(),
        Err(BodyReadError::Timeout) => {
            return Some(RestResponse::empty(RestStatus::RequestTimeout));
        }
        Err(BodyReadError::TooLarge) => {
            return Some(RestResponse::empty(RestStatus::PayloadTooLarge));
        }
    };

    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => return Some(RestResponse::empty(RestStatus::InternalServerError)),
    };
    let session = match pending.verify(sha256(&body), now_ns) {
        Ok(session) => session,
        Err(error) => return Some(refusal(error)),
    };

    let mut response = match dispatcher.dispatch(&session, request_id, &body).await {
        Ok(reply) => RestResponse {
            status: RestStatus::Ok,
            allow: None,
            body: reply.body,
            retain: reply.retain.into_iter().collect(),
        },
        Err(RestDispatchError::Unsupported(_)) => RestResponse::empty(RestStatus::Forbidden),
        Err(RestDispatchError::InvalidRequest) => RestResponse::empty(RestStatus::BadRequest),
        Err(RestDispatchError::Internal) => RestResponse::empty(RestStatus::InternalServerError),
    };
    // The in-flight slot is the request's until the response is written.
    // The body reservation is already spent: the body is fully read and
    // dispatched, so it is released HERE, not held on the write path.
    response.retain.push(Box::new(session));
    drop(body_reservation);
    Some(response)
}

/// The response of a refused verification.
fn refusal(error: RestVerifyError) -> RestResponse {
    RestResponse::empty(match error {
        RestVerifyError::Unauthorized => RestStatus::Unauthorized,
        RestVerifyError::RateLimited => RestStatus::TooManyRequests,
        RestVerifyError::Capacity | RestVerifyError::Unavailable => RestStatus::ServiceUnavailable,
    })
}

/// Fetch a header as UTF-8; missing yields 401, malformed yields 400.
fn header_value(head: &RequestHead, name: &str) -> Result<String, RestResponse> {
    match head.single_header(name) {
        None => Err(RestResponse::empty(RestStatus::Unauthorized)),
        Some(value) => match header_str(value) {
            Some(text) => Ok(text.to_owned()),
            None => Err(RestResponse::empty(RestStatus::BadRequest)),
        },
    }
}

/// Decode a header value as UTF-8.
fn header_str(value: &[u8]) -> Option<&str> {
    std::str::from_utf8(value).ok()
}

/// Serialize and write the response, then linger briefly discarding input.
async fn write_response<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    config: &RestServerConfig,
    response: RestResponse,
) {
    let RestResponse {
        status,
        allow,
        body,
        retain,
    } = response;
    let code = status.code();
    let reason = status.reason();
    let len = body.len();
    let mut bytes = Vec::with_capacity(256 + len);
    bytes.extend_from_slice(format!("HTTP/1.1 {code} {reason}\r\n").as_bytes());
    bytes.extend_from_slice(b"Content-Type: application/msgpack\r\n");
    bytes.extend_from_slice(format!("Content-Length: {len}\r\n").as_bytes());
    bytes.extend_from_slice(b"Cache-Control: no-store\r\n");
    bytes.extend_from_slice(b"X-Content-Type-Options: nosniff\r\n");
    bytes.extend_from_slice(b"Strict-Transport-Security: max-age=31536000\r\n");
    bytes.extend_from_slice(b"Connection: close\r\n");
    if let Some(allow) = allow {
        bytes.extend_from_slice(format!("Allow: {allow}\r\n").as_bytes());
    }
    bytes.extend_from_slice(b"\r\n");
    bytes.extend_from_slice(&body);

    let write = async {
        stream.write_all(&bytes).await?;
        stream.flush().await?;
        stream.shutdown().await
    };
    let written = tokio::time::timeout(config.limits().write_timeout, write).await;
    drop(retain);
    if !matches!(written, Ok(Ok(()))) {
        return;
    }
    let _ = tokio::time::timeout(LINGER_TIMEOUT, drain_bounded(stream, LINGER_DISCARD_LIMIT)).await;
}

/// Read and discard up to `limit` bytes from `stream` until EOF or error.
async fn drain_bounded<S: AsyncRead + Unpin>(stream: &mut S, limit: usize) {
    let mut discarded = 0usize;
    let mut buf = [0u8; 1024];
    while discarded < limit {
        // Clamp to the remaining budget (§C4): a short read followed by
        // full-buffer reads would otherwise overshoot `limit`.
        let n = buf.len().min(limit - discarded);
        let read = match stream.read(&mut buf[..n]).await {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        discarded += read;
    }
}

#[cfg(test)]
#[path = "../tests/server/drain_bounded_tests.rs"]
mod drain_bounded_tests;
