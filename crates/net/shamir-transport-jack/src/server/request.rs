//! One request of a connection: what its head decides, its body, verification and dispatch.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{ALLOW, CONTENT_TYPE, WWW_AUTHENTICATE};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Incoming};
use mcp_jack::auth_header::{parse_request_auth, RequestAuth};
use mcp_jack::error::{codes, JackError};
use mcp_jack::server::http::JackLayer;
use mcp_jack::server::state::StateStore;
use serde::Deserialize;
use tokio::sync::{mpsc, Semaphore, SemaphorePermit};
use tokio::time::timeout;
use tower::{Layer, ServiceExt};

use super::endpoint::{transport_error, EndpointService};
use super::outcome::mark_outcome;
use super::sdk_adapters::{unix_seconds, KeyState, WINDOW_SECONDS};
use crate::admission::{AddressToken, KeyAdmission};
use crate::config::{JackAuthenticationRefusal, JackLimits, JackServerEvent, JackTimeoutPhase};
use crate::dispatch::{JackDispatcher, JackReceipt};

/// How much later than the endpoint the whole verification and dispatch ends. The signed
/// "outcome unknown" of the endpoint must win even when verifying a large body took long.
pub(super) const SIGNING_MARGIN: Duration = Duration::from_secs(10);

/// Room for a body before its first bytes arrive.
const FIRST_BODY_ROOM: usize = 64 * 1024;

const JACK_AUTH: &str = "Jack-Auth";

/// An unsigned answer with the event it is reported as.
pub(crate) struct Refusal {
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

    /// The same 401 that the SDK gives after it has read the body.
    fn unauthenticated(error: &JackError) -> Self {
        let body = serde_json::json!({
            "error": {"code": error.code, "message": error.message}
        });
        let mut response = Response::new(Full::new(Bytes::from(body.to_string())));
        *response.status_mut() = StatusCode::UNAUTHORIZED;
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(WWW_AUTHENTICATE, HeaderValue::from_static(JACK_AUTH));
        let refusal =
            sdk_auth_refusal(Some(&error.code)).unwrap_or(JackAuthenticationRefusal::Other);
        Self {
            event: JackServerEvent::AuthenticationRefused(refusal),
            response: Box::new(response),
        }
    }

    fn body_too_large() -> Self {
        Self::new(
            JackServerEvent::BodyLimit,
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
        )
    }

    fn body_timed_out() -> Self {
        Self::new(
            JackServerEvent::Timeout(JackTimeoutPhase::Body),
            StatusCode::REQUEST_TIMEOUT,
            "Request body timed out",
        )
    }
}

/// The bytes of one body, taken from the share of its host and from the budget of the listener,
/// and given back on drop.
struct BodyCharge<'a> {
    peer: &'a AddressToken,
    budget: &'a Semaphore,
    bytes: usize,
    permit: Option<SemaphorePermit<'a>>,
}

impl BodyCharge<'_> {
    fn add(&mut self, bytes: usize) -> Result<(), Refusal> {
        if !self.peer.take_body_bytes(bytes) {
            return Err(Refusal::new(
                JackServerEvent::AddressBufferLimit,
                StatusCode::SERVICE_UNAVAILABLE,
                "Request buffer share of this address is in use",
            ));
        }
        self.bytes += bytes;
        let permit = u32::try_from(bytes)
            .ok()
            .and_then(|bytes| self.budget.try_acquire_many(bytes).ok())
            .ok_or_else(|| {
                Refusal::new(
                    JackServerEvent::BufferLimit,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Request buffer capacity reached",
                )
            })?;
        match &mut self.permit {
            Some(held) => held.merge(permit),
            None => self.permit = Some(permit),
        }
        Ok(())
    }
}

impl Drop for BodyCharge<'_> {
    fn drop(&mut self) {
        self.peer.give_body_bytes(self.bytes);
    }
}

/// Copies a body of at most `limit` bytes into one buffer.
///
/// Every part is a slice of an 8 KiB read buffer and keeps all of it alive, however small the
/// slice is, so no part is kept until the next one is read. `charge` is asked for every part
/// before it is copied; `silence` bounds the wait for each.
pub(crate) async fn collect_body<B>(
    mut body: B,
    limit: usize,
    silence: Duration,
    mut charge: impl FnMut(usize) -> Result<(), Refusal>,
) -> Result<Bytes, Refusal>
where
    B: Body<Data = Bytes> + Unpin,
{
    let expected = body
        .size_hint()
        .exact()
        .and_then(|length| usize::try_from(length).ok())
        .map_or(limit, |length| length.min(limit));
    let mut collected = Vec::with_capacity(expected.min(FIRST_BODY_ROOM));
    while let Some(part) = timeout(silence, body.frame())
        .await
        .map_err(|_| Refusal::body_timed_out())?
    {
        let part = part.map_err(|_| {
            Refusal::new(
                JackServerEvent::RequestRefused,
                StatusCode::BAD_REQUEST,
                "Request body is incomplete or malformed",
            )
        })?;
        // Trailers are ignored.
        let Ok(data) = part.into_data() else {
            continue;
        };
        if data.len() > limit - collected.len() {
            return Err(Refusal::body_too_large());
        }
        charge(data.len())?;
        if data.len() > collected.capacity() - collected.len() {
            // Doubles, but never beyond the longest body that can still come.
            let growth = collected
                .len()
                .min(expected.saturating_sub(collected.len()));
            collected.reserve_exact(growth.max(data.len()));
        }
        collected.extend_from_slice(&data);
    }
    Ok(Bytes::from(collected))
}

/// What one connection shares with its request.
pub(super) struct Exchange {
    /// Whether input of the request may be left.
    pub(super) unread: Arc<AtomicBool>,
    pub(super) outcome: Arc<AtomicU8>,
    pub(super) receipts: mpsc::Sender<Box<dyn JackReceipt>>,
}

/// The request path that all connections of a listener share, with its global limits.
pub(crate) struct RequestHandler {
    layer: JackLayer,
    keys: Arc<KeyState>,
    dispatcher: Arc<dyn JackDispatcher>,
    limits: JackLimits,
    verifications: Semaphore,
    body_budget: Semaphore,
    active_keys: Arc<KeyAdmission>,
}

impl RequestHandler {
    pub(super) fn new(
        layer: JackLayer,
        keys: Arc<KeyState>,
        dispatcher: Arc<dyn JackDispatcher>,
        limits: JackLimits,
    ) -> Self {
        Self {
            layer,
            keys,
            dispatcher,
            limits,
            verifications: Semaphore::new(limits.max_requests),
            body_budget: Semaphore::new(limits.max_buffered_bytes),
            active_keys: Arc::new(KeyAdmission::new(limits.requests_per_key())),
        }
    }

    pub(super) fn limits(&self) -> &JackLimits {
        &self.limits
    }

    /// Answers one request of the host of `peer`; marks its outcome when it is not simply
    /// served, and clears `unread` when no input of the request is left.
    /// cancel-safe: NO — a dispatched request may have been executed.
    pub(super) async fn answer(
        &self,
        request: Request<Incoming>,
        peer: &AddressToken,
        exchange: &Exchange,
    ) -> Response<Full<Bytes>> {
        match self.process(request, peer, exchange).await {
            Ok(response) => response,
            Err(refusal) => {
                mark_outcome(&exchange.outcome, refusal.event);
                *refusal.response
            }
        }
    }

    async fn process(
        &self,
        request: Request<Incoming>,
        peer: &AddressToken,
        exchange: &Exchange,
    ) -> Result<Response<Full<Bytes>>, Refusal> {
        let (parts, body) = request.into_parts();
        self.admit_head(&parts, body.size_hint().lower())?;
        // Held until the reply is built: the body lives as long as its dispatch.
        let mut charge = BodyCharge {
            peer,
            budget: &self.body_budget,
            bytes: 0,
            permit: None,
        };
        let limits = &self.limits;
        let body = collect_body(body, limits.max_body_bytes, limits.head_timeout, |bytes| {
            charge.add(bytes)
        });
        let body = timeout(limits.body_timeout, body)
            .await
            .unwrap_or_else(|_| Err(Refusal::body_timed_out()))?;
        exchange.unread.store(false, Ordering::Release);
        let _verification = self.verifications.try_acquire().map_err(|_| {
            Refusal::new(
                JackServerEvent::RequestLimit,
                StatusCode::SERVICE_UNAVAILABLE,
                "Verification capacity reached",
            )
        })?;
        let service = self.layer.layer(EndpointService {
            dispatcher: Arc::clone(&self.dispatcher),
            peer: peer.address(),
            receipts: exchange.receipts.clone(),
            active_keys: Arc::clone(&self.active_keys),
            dispatch_timeout: limits.dispatch_timeout,
            max_response_bytes: limits.max_response_bytes,
            outcome: Arc::clone(&exchange.outcome),
        });
        let deadline = limits.dispatch_timeout.saturating_add(SIGNING_MARGIN);
        let request = Request::from_parts(parts, Full::new(body));
        match timeout(deadline, service.oneshot(request)).await {
            Ok(Ok(response)) => Ok(classify_sdk_response(response, &exchange.outcome).await),
            Ok(Err(never)) => match never {},
            Err(_) => Err(Refusal::new(
                JackServerEvent::Timeout(JackTimeoutPhase::Dispatch),
                StatusCode::GATEWAY_TIMEOUT,
                "Request dispatch timed out; outcome unknown and the request may have completed",
            )),
        }
    }

    /// Decides what needs no body, before a byte of it is read. `length` is the declared length
    /// of the body, 0 when it is sent in chunks.
    fn admit_head(&self, parts: &Parts, length: u64) -> Result<(), Refusal> {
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
        self.recognize(&parts.headers)
            .map_err(|error| Refusal::unauthenticated(&error))?;
        if u64::try_from(self.limits.max_body_bytes).is_ok_and(|limit| length > limit) {
            return Err(Refusal::body_too_large());
        }
        Ok(())
    }

    /// Whether the head names a registered key and a current time, by the rules and in the words
    /// of the SDK. It proves nothing yet: the signature covers the body and is checked with it.
    fn recognize(&self, headers: &HeaderMap) -> Result<(), JackError> {
        let refused = |code: &str, message: &str| JackError::new(401, code, message);
        let mut values = Vec::new();
        for value in headers.get_all(JACK_AUTH) {
            values.push(value.to_str().map_err(|_| {
                refused(codes::MALFORMED_AUTH, "Jack-Auth header is not valid UTF-8")
            })?);
        }
        let RequestAuth { kid, ts, .. } = parse_request_auth(&values)?;
        if self.keys.lookup(&kid).is_none() {
            return Err(refused(codes::UNKNOWN_KEY, "unknown key"));
        }
        if unix_seconds().abs_diff(ts) > WINDOW_SECONDS.unsigned_abs() {
            return Err(refused(
                codes::TIMESTAMP_OUT_OF_WINDOW,
                "timestamp is outside the acceptance window",
            ));
        }
        Ok(())
    }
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
