//! HTTP/1.1 accept loop and per-connection handling.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use mcp_jack::encryption::Encryption;
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tower::{service_fn, Layer, ServiceExt};

use super::connection::{serve_connection, write_deadline_channel};
use super::endpoint::{transport_error, EndpointService};
use super::outcome::{mark_outcome, OutcomeGuard};
use super::sdk_adapters::{unix_seconds, KeyState, SdkNonceAdapter, WhoamiOnly};
use crate::admission::{AddressAdmission, AddressRefusal};
use crate::config::{
    JackAuthenticationRefusal, JackEncryption, JackServerConfig, JackServerEvent, JackTimeoutPhase,
};
use crate::dispatch::JackServeDeps;
use crate::nonce::BoundedNonceAdmission;

/// Listener construction or runtime failure.
#[derive(Debug, thiserror::Error)]
pub enum JackServeError {
    /// SDK verifier construction failed.
    #[error("mcp-jack verifier configuration failed")]
    Verifier,
    /// Socket bind address conflicts with configured listener security settings.
    #[error("mcp-jack listener address differs from configuration")]
    AddressMismatch,
    /// Socket error.
    #[error("mcp-jack listener: {0}")]
    Io(#[from] std::io::Error),
}

/// Serves one request per HTTP/1.1 connection until shutdown, then drains active calls.
/// cancel-safe: yes (accepted sockets and permits move into tracked tasks; shutdown drains first).
pub async fn serve(
    listener: TcpListener,
    config: Arc<JackServerConfig>,
    deps: JackServeDeps,
    response_key_seed: [u8; 32],
    shutdown: CancellationToken,
) -> Result<(), JackServeError> {
    serve_at(
        listener,
        config,
        deps,
        response_key_seed,
        shutdown,
        unix_seconds(),
    )
    .await
}

/// Test-only backdated-start entry point, with production listener behavior unchanged.
#[cfg(test)]
pub(crate) async fn serve_at_start(
    listener: TcpListener,
    config: Arc<JackServerConfig>,
    deps: JackServeDeps,
    response_key_seed: [u8; 32],
    shutdown: CancellationToken,
    start: i64,
) -> Result<(), JackServeError> {
    serve_at(listener, config, deps, response_key_seed, shutdown, start).await
}

async fn serve_at(
    listener: TcpListener,
    config: Arc<JackServerConfig>,
    deps: JackServeDeps,
    response_key_seed: [u8; 32],
    shutdown: CancellationToken,
    start: i64,
) -> Result<(), JackServeError> {
    let bound = listener.local_addr()?;
    if bound.ip() != config.addr().ip()
        || (config.addr().port() != 0 && bound.port() != config.addr().port())
        || (config.encryption() == JackEncryption::Optional && !bound.ip().is_loopback())
    {
        return Err(JackServeError::AddressMismatch);
    }

    let JackServeDeps {
        keys,
        dispatcher,
        gate,
    } = deps;
    let bounded = BoundedNonceAdmission::new(
        config.limits().max_nonces_total,
        config.limits().max_nonces_per_key,
    )
    .ok_or(JackServeError::Verifier)?;
    // Optional encryption cannot distinguish plaintext from encrypted requests.
    let nonce_start = if config.encryption() == JackEncryption::Optional {
        start.saturating_add(30)
    } else {
        start
    };
    let nonce_adapter = Arc::new(SdkNonceAdapter {
        bounded: Arc::new(bounded),
        start: nonce_start,
        window: 30,
    });
    let verifier_now = if config.encryption() == JackEncryption::Optional {
        nonce_start
    } else {
        unix_seconds()
    };
    let verifier = mcp_jack::server::verify::VerifierBuilder::new(
        config.audience(),
        Arc::new(KeyState { keys }),
    )
    .window_seconds(30)
    .now(Arc::new(move || verifier_now))
    .nonces(nonce_adapter)
    .native_tools(Some(Arc::new(WhoamiOnly)))
    .try_build()
    .map_err(|_| JackServeError::Verifier)?;
    let signing_key = mcp_jack::user_key::ServerSigningKey::from_seed(&response_key_seed)
        .map_err(|_| JackServeError::Verifier)?;
    let layer = Arc::new(
        mcp_jack::server::http::HandlerBuilder::new(Arc::new(verifier), signing_key)
            .max_body_bytes(config.limits().max_body_bytes)
            .max_response_bytes(config.limits().max_response_bytes)
            .encryption(match config.encryption() {
                JackEncryption::Required => Encryption::Required,
                JackEncryption::Optional => Encryption::Optional,
            })
            .build(),
    );

    let observer = Arc::clone(config.observer());
    let connection_permits = Arc::new(Semaphore::new(config.limits().max_connections));
    let verification_permits = Arc::new(Semaphore::new(config.limits().max_requests));
    let buffer_permits = Arc::new(Semaphore::new(config.limits().max_buffered_bytes));
    let address_admission = Arc::new(AddressAdmission::with_limits(
        config.limits().max_per_address,
        config.limits().max_requests_per_address,
        config.limits().per_address_window,
    ));

    let accept_source = listener;
    let accept_operation = accept_listener;
    let on_accept_error = |_: &std::io::Error| observer.on_event(JackServerEvent::IoError);
    let mut accept_future: AcceptFuture<'_> = Box::pin(accept_with_retry(
        &accept_source,
        &accept_operation,
        &shutdown,
        &on_accept_error,
    ));
    let mut tasks = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tasks.join_next(), if !tasks.is_empty() => continue,
            accepted = &mut accept_future => accepted,
        };
        let Some((socket, peer)) = accepted else {
            break;
        };
        accept_future = Box::pin(accept_with_retry(
            &accept_source,
            &accept_operation,
            &shutdown,
            &on_accept_error,
        ));

        let Some(gate_token) = gate.admit(peer.ip()) else {
            observer.on_event(JackServerEvent::GateRefused);
            continue;
        };
        // The global connection permit precedes per-address admission.
        let Ok(connection_permit) = Arc::clone(&connection_permits).try_acquire_owned() else {
            observer.on_event(JackServerEvent::ConnectionLimit);
            continue;
        };
        let address_token = match address_admission.admit(peer.ip()) {
            Ok(token) => token,
            Err(AddressRefusal::Active) => {
                drop(connection_permit);
                observer.on_event(JackServerEvent::AddressActiveLimit);
                continue;
            }
            Err(AddressRefusal::Rate) => {
                drop(connection_permit);
                observer.on_event(JackServerEvent::AddressRateLimit);
                continue;
            }
        };

        let verification_permits = Arc::clone(&verification_permits);
        let buffer_permits = Arc::clone(&buffer_permits);
        let layer = Arc::clone(&layer);
        let dispatcher = Arc::clone(&dispatcher);
        let config = Arc::clone(&config);
        let connection_shutdown = shutdown.clone();
        let outcome = Arc::new(AtomicU8::new(0));
        let outcome_guard = OutcomeGuard {
            outcome: Arc::clone(&outcome),
            observer: Arc::clone(config.observer()),
        };
        tasks.spawn(async move {
            let _outcome_guard = outcome_guard;
            let _gate_token = gate_token;
            let _address_token = address_token;
            let _connection_permit = connection_permit;
            let limits = *config.limits();
            let service = layer.layer(EndpointService {
                dispatcher,
                dispatch_timeout: limits.dispatch_timeout,
                max_response_bytes: limits.max_response_bytes,
                outcome: Arc::clone(&outcome),
            });
            let (write_deadline_tx, write_deadline_rx) = write_deadline_channel();
            let outcome_for_service = Arc::clone(&outcome);
            let incoming_service = service_fn(move |request: Request<Incoming>| {
                let deadline_tx = write_deadline_tx.clone();
                let service = service.clone();
                let verification_permits = Arc::clone(&verification_permits);
                let buffer_permits = Arc::clone(&buffer_permits);
                let outcome = Arc::clone(&outcome_for_service);
                let body_timeout = limits.body_timeout;
                let write_timeout = limits.write_timeout;
                let dispatch_timeout = limits.dispatch_timeout.saturating_add(Duration::from_secs(1));
                let max_body_bytes = limits.max_body_bytes;
                async move {
                    let (parts, incoming) = request.into_parts();
                    let response = if parts.method != http::Method::POST {
                        mark_outcome(&outcome, JackServerEvent::RequestRefused);
                        transport_error(StatusCode::METHOD_NOT_ALLOWED, -32000, "Only POST is allowed")
                    } else if let Some((_, event, response)) = pre_body_refusal(&parts) {
                        mark_outcome(&outcome, event);
                        response
                    } else {
                        let declared = parts.headers.get(http::header::CONTENT_LENGTH)
                            .and_then(|value| value.to_str().ok())
                            .and_then(|value| value.parse::<u64>().ok());
                        let declared_len = declared.and_then(|length| usize::try_from(length).ok());
                        if declared.is_some() && declared_len.is_none_or(|length| length > max_body_bytes) {
                            mark_outcome(&outcome, JackServerEvent::BodyLimit);
                            transport_error(StatusCode::PAYLOAD_TOO_LARGE, -32000, "Request body too large")
                        } else {
                            let charge = declared_len.unwrap_or(max_body_bytes);
                            let charge = u32::try_from(charge).ok();
                            let reservation = charge.and_then(|charge| {
                                Arc::clone(&buffer_permits).try_acquire_many_owned(charge).ok()
                            });
                            if reservation.is_none() {
                                mark_outcome(&outcome, JackServerEvent::BufferLimit);
                                transport_error(StatusCode::SERVICE_UNAVAILABLE, -32000, "Request buffer capacity reached")
                            } else {
                                // Keep the declared-byte charge until the reply body is built.
                                let _buffer_reservation = reservation;
                                let collected = tokio::time::timeout(
                                    body_timeout,
                                    Limited::new(incoming, max_body_bytes).collect(),
                                ).await;
                                match collected {
                                    Err(_) => {
                                        mark_outcome(&outcome, JackServerEvent::Timeout(JackTimeoutPhase::Body));
                                        transport_error(StatusCode::REQUEST_TIMEOUT, -32000, "Request body timed out")
                                    }
                                    Ok(Err(error)) => {
                                        let event = if error.downcast_ref::<http_body_util::LengthLimitError>().is_some() {
                                            JackServerEvent::BodyLimit
                                        } else {
                                            JackServerEvent::RequestRefused
                                        };
                                        mark_outcome(&outcome, event);
                                        transport_error(StatusCode::PAYLOAD_TOO_LARGE, -32000, "Request body too large or incomplete")
                                    }
                                    Ok(Ok(body)) => match verification_permits.try_acquire_owned() {
                                        Ok(_verification_permit) => {
                                            let request = Request::from_parts(parts, Full::new(body.to_bytes()));
                                            match tokio::time::timeout(dispatch_timeout, service.oneshot(request)).await {
                                                Ok(Ok(response)) => classify_sdk_response(response, &outcome).await,
                                                Ok(Err(never)) => match never {},
                                                Err(_) => {
                                                    mark_outcome(&outcome, JackServerEvent::Timeout(JackTimeoutPhase::Dispatch));
                                                    transport_error(StatusCode::GATEWAY_TIMEOUT, -32000,
                                                        "Request dispatch timed out; outcome unknown and the request may have completed")
                                                }
                                            }
                                        }
                                        Err(_) => {
                                            mark_outcome(&outcome, JackServerEvent::RequestLimit);
                                            transport_error(StatusCode::SERVICE_UNAVAILABLE, -32000, "Verification capacity reached")
                                        }
                                    },
                                }
                            }
                        }
                    };
                    deadline_tx.send_replace(Some(tokio::time::Instant::now() + write_timeout));
                    Ok::<_, Infallible>(response)
                }
            });
            serve_connection(socket, incoming_service, limits, connection_shutdown, outcome, write_deadline_rx).await;
        });
    }

    let drain_deadline = tokio::time::Instant::now() + config.limits().connection_drain_timeout;
    while !tasks.is_empty() {
        if tokio::time::timeout_at(drain_deadline, tasks.join_next())
            .await
            .is_err()
        {
            break;
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    Ok(())
}

type Accepted = (tokio::net::TcpStream, std::net::SocketAddr);
type AcceptFuture<'a> = Pin<Box<dyn Future<Output = Option<Accepted>> + Send + 'a>>;
fn accept_listener(
    listener: &TcpListener,
) -> Pin<Box<dyn Future<Output = std::io::Result<Accepted>> + Send + '_>> {
    Box::pin(listener.accept())
}

/// Retries accept errors with short capped backoff.
/// cancel-safe: yes (accepted results are returned intact; retry starts only after an error).
pub(crate) async fn accept_with_retry<S, F, T>(
    source: &S,
    accept: &F,
    shutdown: &CancellationToken,
    on_error: &(dyn Fn(&std::io::Error) + Send + Sync),
) -> Option<T>
where
    F: for<'a> Fn(&'a S) -> Pin<Box<dyn Future<Output = std::io::Result<T>> + Send + 'a>>
        + Send
        + Sync,
{
    let mut failures = 0u32;
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return None,
            result = accept(source) => match result {
                Ok(value) => return Some(value),
                Err(error) => {
                    on_error(&error);
                    if shutdown.is_cancelled() { return None; }
                    failures = failures.saturating_add(1);
                    let millis = u64::from(failures.min(5)) * 10;
                    tokio::select! {
                        _ = shutdown.cancelled() => return None,
                        _ = tokio::time::sleep(Duration::from_millis(millis)) => {}
                    }
                }
            }
        }
    }
}

/// Checks the required method and auth header before any request body polling.
fn pre_body_refusal(
    parts: &http::request::Parts,
) -> Option<(StatusCode, JackServerEvent, Response<Full<Bytes>>)> {
    let values = parts
        .headers
        .get_all("Jack-Auth")
        .iter()
        .map(|value| value.to_str())
        .collect::<Result<Vec<_>, _>>();
    match values {
        Err(_) => Some(auth_refusal(
            JackAuthenticationRefusal::Malformed,
            "malformed_auth",
            "Jack-Auth header is not valid UTF-8",
        )),
        Ok(values) => match mcp_jack::auth_header::parse_request_auth(&values) {
            Ok(_) => None,
            Err(error) => {
                let refusal = match error.code.as_str() {
                    "missing_auth" => JackAuthenticationRefusal::Missing,
                    "malformed_auth" => JackAuthenticationRefusal::Malformed,
                    "unsupported_version" => JackAuthenticationRefusal::UnsupportedVersion,
                    _ => JackAuthenticationRefusal::Other,
                };
                Some(auth_refusal(refusal, &error.code, "Jack-Auth refused"))
            }
        },
    }
}

fn auth_refusal(
    refusal: JackAuthenticationRefusal,
    code: &str,
    message: &str,
) -> (StatusCode, JackServerEvent, Response<Full<Bytes>>) {
    let status = StatusCode::UNAUTHORIZED;
    let body = serde_json::to_vec(&serde_json::json!({"error":{"code":code,"message":message}}))
        .unwrap_or_default();
    let response = Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .unwrap_or_else(|_| transport_error(status, -32000, "Authentication refused"));
    (
        status,
        JackServerEvent::AuthenticationRefused(refusal),
        response,
    )
}

async fn classify_sdk_response(
    response: Response<Full<Bytes>>,
    outcome: &AtomicU8,
) -> Response<Full<Bytes>> {
    let (parts, body) = response.into_parts();
    let bytes = match body.collect().await {
        Ok(body) => body.to_bytes(),
        Err(never) => match never {},
    };
    if let Some(event) = response_event(parts.status, &bytes) {
        mark_outcome(outcome, event);
    }
    Response::from_parts(parts, Full::new(bytes))
}

fn response_event(status: StatusCode, body: &[u8]) -> Option<JackServerEvent> {
    if status.is_success() {
        return None;
    }
    let code = response_error_code(body);
    if code.as_deref() == Some("response_too_large") {
        Some(JackServerEvent::ReplyLimit)
    } else if status == StatusCode::PAYLOAD_TOO_LARGE && code.as_deref() == Some("invalid_request")
    {
        Some(JackServerEvent::BodyLimit)
    } else if let Some(refusal) = sdk_auth_refusal(code.as_deref()) {
        Some(JackServerEvent::AuthenticationRefused(refusal))
    } else if status.is_client_error() || status.is_server_error() {
        Some(JackServerEvent::RequestRefused)
    } else {
        None
    }
}

fn response_error_code(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct ErrorDetail {
        code: String,
    }
    #[derive(Deserialize)]
    struct ErrorEnvelope {
        error: ErrorDetail,
    }
    serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .map(|envelope| envelope.error.code)
}

fn sdk_auth_refusal(code: Option<&str>) -> Option<JackAuthenticationRefusal> {
    match code {
        Some("missing_auth") => Some(JackAuthenticationRefusal::Missing),
        Some("malformed_auth") => Some(JackAuthenticationRefusal::Malformed),
        Some("unsupported_version") => Some(JackAuthenticationRefusal::UnsupportedVersion),
        Some("unknown_key") => Some(JackAuthenticationRefusal::UnknownKey),
        Some("key_inactive") => Some(JackAuthenticationRefusal::InactiveKey),
        Some("timestamp_out_of_window") => Some(JackAuthenticationRefusal::Timestamp),
        Some("bad_signature") => Some(JackAuthenticationRefusal::Signature),
        Some("replayed_nonce") => Some(JackAuthenticationRefusal::Replay),
        Some("durability_unavailable") => Some(JackAuthenticationRefusal::Unavailable),
        Some("encryption_required") => Some(JackAuthenticationRefusal::EncryptionRequired),
        Some("encryption_session_unknown") => Some(JackAuthenticationRefusal::EncryptionSession),
        Some("decryption_failed") => Some(JackAuthenticationRefusal::Decryption),
        Some("session_limit_exceeded") => Some(JackAuthenticationRefusal::SessionLimit),
        _ => None,
    }
}
