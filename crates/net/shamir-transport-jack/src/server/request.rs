//! One request of a connection: what its head decides, its body, verification and dispatch.

use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{ALLOW, CONTENT_TYPE, WWW_AUTHENTICATE};
use http::request::Parts;
use http::{HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Body, Incoming};
use mcp_jack::error::codes;
use mcp_jack::server::http::JackLayer;
use serde::Deserialize;
use tokio::sync::{Semaphore, SemaphorePermit};
use tower::{Layer, ServiceExt};

use super::endpoint::{transport_error, EndpointService};
use super::outcome::mark_outcome;
use crate::config::{JackAuthenticationRefusal, JackLimits, JackServerEvent, JackTimeoutPhase};
use crate::dispatch::JackDispatcher;

const JACK_AUTH: &str = "Jack-Auth";

/// An unsigned answer with the event it is reported as.
struct Refusal {
    event: JackServerEvent,
    response: Box<Response<Full<Bytes>>>,
}

impl Refusal {
    fn new(event: JackServerEvent, status: StatusCode, message: &str) -> Self {
        Self {
            event,
            response: Box::new(transport_error(status, -32000, message)),
        }
    }

    /// The 401 of the SDK for a missing or repeated `Jack-Auth` header.
    fn unauthenticated(refusal: JackAuthenticationRefusal, code: &str, message: &str) -> Self {
        let body = serde_json::json!({"error": {"code": code, "message": message}}).to_string();
        let mut response = Response::new(Full::new(Bytes::from(body)));
        *response.status_mut() = StatusCode::UNAUTHORIZED;
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(WWW_AUTHENTICATE, HeaderValue::from_static(JACK_AUTH));
        Self {
            event: JackServerEvent::AuthenticationRefused(refusal),
            response: Box::new(response),
        }
    }
}

/// The request path that all connections of a listener share, with its global limits.
pub(crate) struct RequestHandler {
    layer: JackLayer,
    dispatcher: Arc<dyn JackDispatcher>,
    limits: JackLimits,
    verifications: Semaphore,
    body_budget: Semaphore,
}

impl RequestHandler {
    pub(super) fn new(
        layer: JackLayer,
        dispatcher: Arc<dyn JackDispatcher>,
        limits: JackLimits,
    ) -> Self {
        Self {
            layer,
            dispatcher,
            limits,
            verifications: Semaphore::new(limits.max_requests),
            body_budget: Semaphore::new(limits.max_buffered_bytes),
        }
    }

    pub(super) fn limits(&self) -> &JackLimits {
        &self.limits
    }

    /// Answers one request; marks its outcome when it is not simply served.
    /// cancel-safe: NO — a dispatched request may have been executed.
    pub(super) async fn answer(
        &self,
        request: Request<Incoming>,
        outcome: &Arc<AtomicU8>,
    ) -> Response<Full<Bytes>> {
        match self.process(request, outcome).await {
            Ok(response) => response,
            Err(refusal) => {
                mark_outcome(outcome, refusal.event);
                *refusal.response
            }
        }
    }

    async fn process(
        &self,
        request: Request<Incoming>,
        outcome: &Arc<AtomicU8>,
    ) -> Result<Response<Full<Bytes>>, Refusal> {
        let (parts, body) = request.into_parts();
        // Held until the reply is built: the body lives as long as its dispatch.
        let _charge = self.admit_head(&parts, body.size_hint().exact())?;
        let body = self.read_body(body).await?;
        let _verification = self.verifications.try_acquire().map_err(|_| {
            Refusal::new(
                JackServerEvent::RequestLimit,
                StatusCode::SERVICE_UNAVAILABLE,
                "Verification capacity reached",
            )
        })?;
        let service = self.layer.layer(EndpointService {
            dispatcher: Arc::clone(&self.dispatcher),
            dispatch_timeout: self.limits.dispatch_timeout,
            max_response_bytes: self.limits.max_response_bytes,
            outcome: Arc::clone(outcome),
        });
        // Later than the deadline of the endpoint, whose signed answer is the better one.
        let deadline = self
            .limits
            .dispatch_timeout
            .saturating_add(Duration::from_secs(1));
        let request = Request::from_parts(parts, Full::new(body));
        match tokio::time::timeout(deadline, service.oneshot(request)).await {
            Ok(Ok(response)) => Ok(classify_sdk_response(response, outcome).await),
            Ok(Err(never)) => match never {},
            Err(_) => Err(Refusal::new(
                JackServerEvent::Timeout(JackTimeoutPhase::Dispatch),
                StatusCode::GATEWAY_TIMEOUT,
                "Request dispatch timed out; outcome unknown and the request may have completed",
            )),
        }
    }

    /// Decides what needs no body and charges the body before a byte of it is read.
    /// `declared` is the length of the body, `None` when it is sent in chunks.
    fn admit_head(
        &self,
        parts: &Parts,
        declared: Option<u64>,
    ) -> Result<SemaphorePermit<'_>, Refusal> {
        if parts.method != Method::POST {
            let mut refusal = Refusal::new(
                JackServerEvent::RequestRefused,
                StatusCode::METHOD_NOT_ALLOWED,
                "Only POST is allowed",
            );
            let headers = refusal.response.headers_mut();
            headers.insert(ALLOW, HeaderValue::from_static("POST"));
            return Err(refusal);
        }
        match parts.headers.get_all(JACK_AUTH).iter().count() {
            0 => {
                return Err(Refusal::unauthenticated(
                    JackAuthenticationRefusal::Missing,
                    codes::MISSING_AUTH,
                    "missing Jack-Auth header",
                ))
            }
            1 => {}
            _ => {
                return Err(Refusal::unauthenticated(
                    JackAuthenticationRefusal::Malformed,
                    codes::MALFORMED_AUTH,
                    "Jack-Auth header present more than once",
                ))
            }
        }
        let length = match declared {
            Some(length) => usize::try_from(length).unwrap_or(usize::MAX),
            None => self.limits.max_body_bytes,
        };
        if length > self.limits.max_body_bytes {
            return Err(body_too_large());
        }
        // The configuration keeps `max_body_bytes` within `u32`.
        u32::try_from(length)
            .ok()
            .and_then(|charge| self.body_budget.try_acquire_many(charge).ok())
            .ok_or_else(|| {
                Refusal::new(
                    JackServerEvent::BufferLimit,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Request buffer capacity reached",
                )
            })
    }

    async fn read_body(&self, body: Incoming) -> Result<Bytes, Refusal> {
        let body = Limited::new(body, self.limits.max_body_bytes).collect();
        match tokio::time::timeout(self.limits.body_timeout, body).await {
            Ok(Ok(body)) => Ok(body.to_bytes()),
            Ok(Err(error)) if error.is::<LengthLimitError>() => Err(body_too_large()),
            Ok(Err(_)) => Err(Refusal::new(
                JackServerEvent::RequestRefused,
                StatusCode::BAD_REQUEST,
                "Request body is incomplete or malformed",
            )),
            Err(_) => Err(Refusal::new(
                JackServerEvent::Timeout(JackTimeoutPhase::Body),
                StatusCode::REQUEST_TIMEOUT,
                "Request body timed out",
            )),
        }
    }
}

fn body_too_large() -> Refusal {
    Refusal::new(
        JackServerEvent::BodyLimit,
        StatusCode::PAYLOAD_TOO_LARGE,
        "Request body too large",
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
