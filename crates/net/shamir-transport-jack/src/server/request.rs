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
use mcp_jack::ed25519::verify;
use mcp_jack::encoding::decode_b64url_fixed;
use mcp_jack::error::{codes, JackError};
use mcp_jack::server::http::JackLayer;
use mcp_jack::signing::request_signing_string;
use serde::Deserialize;
use tokio::sync::{mpsc, Semaphore, SemaphorePermit};
use tokio::time::timeout;
use tower::{Layer, ServiceExt};

use super::endpoint::{transport_error, EndpointService};
use super::outcome::mark_outcome;
use super::sdk_adapters::{unix_seconds, with_lookup_audit, KeyState, WINDOW_SECONDS};
use crate::admission::{AddressToken, KeyAdmission};
use crate::config::{JackAuthenticationRefusal, JackLimits, JackServerEvent, JackTimeoutPhase};
use crate::dispatch::{JackDispatcher, JackReceipt};

/// How much later than the endpoint the whole verification and dispatch ends. The signed
/// "outcome unknown" of the endpoint must win even when verifying a large body took long.
pub(super) const SIGNING_MARGIN: Duration = Duration::from_secs(10);

/// Room for a body before its first bytes arrive.
const FIRST_BODY_ROOM: usize = 64 * 1024;
/// The listener-wide budget shared by rejected request bodies.
const REJECTED_BODY_BYTES: usize = 4 * 1024 * 1024;
/// RFC 8032 test vector public key; a valid key used only for unknown-key verification.
const UNKNOWN_DUMMY_PUBLIC_KEY: [u8; 32] = [
    0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a,
    0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
];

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

    fn unknown_key() -> Self {
        Self::unauthenticated(&JackError::new(401, codes::UNKNOWN_KEY, "unknown key"))
    }
}

/// The key captured when a head is classified active, so the SDK can audit a key revoked while
/// its body was being read without a second lookup or an extra body hash on active success.
struct ActiveKey {
    auth: RequestAuth,
    public_key: [u8; 32],
    user_name: String,
}

/// The key material, if present, captured when a head is rejected as inactive. Unknown keys keep
/// the parsed auth so they follow the same body hashing and signature-verification path.
enum HeadAdmission {
    Active(ActiveKey),
    Rejected {
        auth: RequestAuth,
        inactive: Option<InactiveKey>,
    },
}

impl HeadAdmission {
    fn is_rejected(&self) -> bool {
        matches!(self, Self::Rejected { .. })
    }
}

/// The key material captured for a registered key rejected at the head or revoked while its body
/// was read.
struct InactiveKey {
    public_key: [u8; 32],
    user_name: String,
}

/// The bytes of one body, taken from the share of its host and from the budget of the listener,
/// and given back on drop.
struct BodyCharge<'a> {
    peer: &'a AddressToken,
    budget: &'a Semaphore,
    bytes: usize,
    permit: Option<SemaphorePermit<'a>>,
    rejected_budget: Option<&'a Semaphore>,
    rejected_permit: Option<SemaphorePermit<'a>>,
    rejected_slot: bool,
    prepaid: usize,
}

impl BodyCharge<'_> {
    fn add(&mut self, bytes: usize) -> Result<(), Refusal> {
        let prepaid = bytes.min(self.prepaid);
        self.prepaid -= prepaid;
        self.add_unpaid(bytes - prepaid)
    }

    fn add_capacity(&mut self, bytes: usize) -> Result<(), Refusal> {
        self.add_unpaid(bytes)
    }

    fn add_unpaid(&mut self, bytes: usize) -> Result<(), Refusal> {
        if bytes == 0 {
            return Ok(());
        }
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
        let rejected = self
            .rejected_budget
            .map(|budget| {
                u32::try_from(bytes)
                    .ok()
                    .and_then(|bytes| budget.try_acquire_many(bytes).ok())
                    .ok_or_else(Refusal::unknown_key)
            })
            .transpose()?;
        match &mut self.permit {
            Some(held) => held.merge(permit),
            None => self.permit = Some(permit),
        }
        if let Some(rejected) = rejected {
            match &mut self.rejected_permit {
                Some(held) => held.merge(rejected),
                None => self.rejected_permit = Some(rejected),
            }
        }
        Ok(())
    }

    /// Charges a declared rejected body buffer before its allocation. `bytes` is capacity, except
    /// that an exact empty body reserves one byte so it still participates in the quota.
    fn reserve_rejected(&mut self, bytes: usize) -> Result<(), Refusal> {
        if !self.rejected_slot {
            return Ok(());
        }
        if bytes > REJECTED_BODY_BYTES {
            return Err(Refusal::unknown_key());
        }
        let address_fits = self.peer.take_body_bytes(bytes);
        if !address_fits {
            return Err(Refusal::unknown_key());
        }
        self.bytes += bytes;
        let total = u32::try_from(bytes)
            .ok()
            .and_then(|bytes| self.budget.try_acquire_many(bytes).ok())
            .ok_or_else(Refusal::unknown_key)?;
        let rejected = u32::try_from(bytes)
            .ok()
            .and_then(|bytes| self.rejected_budget?.try_acquire_many(bytes).ok())
            .ok_or_else(Refusal::unknown_key)?;
        self.permit = Some(total);
        self.rejected_permit = Some(rejected);
        self.prepaid = bytes;
        Ok(())
    }
}

impl Drop for BodyCharge<'_> {
    fn drop(&mut self) {
        self.peer.give_body_bytes(self.bytes);
        if self.rejected_slot {
            self.peer.give_rejected_body();
        }
    }
}

/// Copies a body of at most `limit` bytes into one buffer.
///
/// Every part is a slice of an 8 KiB read buffer and keeps all of it alive, however small the
/// slice is, so no part is kept until the next one is read. Ordinary reads charge each part before
/// it is copied. Capacity-tracked reads start with an upfront quota reservation and charge each
/// capacity increase before growing the buffer. `silence` bounds the wait for each.
#[cfg(test)]
pub(crate) async fn collect_body<B>(
    body: B,
    limit: usize,
    silence: Duration,
    charge: impl FnMut(usize) -> Result<(), Refusal>,
) -> Result<Bytes, Refusal>
where
    B: Body<Data = Bytes> + Unpin,
{
    collect_body_inner(body, limit, silence, false, charge).await
}

async fn collect_body_inner<B>(
    mut body: B,
    limit: usize,
    silence: Duration,
    capacity_charged: bool,
    mut charge_capacity: impl FnMut(usize) -> Result<(), Refusal>,
) -> Result<Bytes, Refusal>
where
    B: Body<Data = Bytes> + Unpin,
{
    let expected = body
        .size_hint()
        .exact()
        .and_then(|length| usize::try_from(length).ok())
        .map_or(limit, |length| length.min(limit));
    let initial_capacity = expected.min(FIRST_BODY_ROOM);
    let mut collected = Vec::with_capacity(initial_capacity);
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
        if !capacity_charged {
            charge_capacity(data.len())?;
        }
        if data.len() > collected.capacity() - collected.len() {
            // Doubles, but never beyond the longest body that can still come.
            let growth = collected
                .len()
                .min(expected.saturating_sub(collected.len()));
            let additional = growth.max(data.len());
            let desired_capacity = collected.len().saturating_add(additional);
            if capacity_charged {
                charge_capacity(desired_capacity.saturating_sub(collected.capacity()))?;
            }
            collected.reserve_exact(additional);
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
    audience: String,
    dispatcher: Arc<dyn JackDispatcher>,
    limits: JackLimits,
    verifications: Semaphore,
    body_budget: Semaphore,
    rejected_body_budget: Semaphore,
    active_keys: Arc<KeyAdmission>,
    #[cfg(test)]
    rejected_verification_checks: Arc<std::sync::atomic::AtomicUsize>,
}

impl RequestHandler {
    pub(super) fn new(
        layer: JackLayer,
        keys: Arc<KeyState>,
        dispatcher: Arc<dyn JackDispatcher>,
        limits: JackLimits,
        audience: String,
    ) -> Self {
        Self {
            layer,
            keys,
            audience,
            dispatcher,
            limits,
            verifications: Semaphore::new(limits.max_requests),
            body_budget: Semaphore::new(limits.max_buffered_bytes),
            rejected_body_budget: Semaphore::new(REJECTED_BODY_BYTES),
            active_keys: Arc::new(KeyAdmission::new(limits.requests_per_key())),
            #[cfg(test)]
            rejected_verification_checks: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub(super) fn limits(&self) -> &JackLimits {
        &self.limits
    }

    #[cfg(test)]
    pub(crate) fn rejected_verification_checks(&self) -> usize {
        self.rejected_verification_checks.load(Ordering::SeqCst)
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
        let declared_length = body.size_hint().exact();
        let admission = self.admit_head(&parts, body.size_hint().lower())?;
        // Held until the reply is built: the body lives as long as its dispatch.
        let mut charge = BodyCharge {
            peer,
            budget: &self.body_budget,
            bytes: 0,
            permit: None,
            rejected_budget: admission
                .is_rejected()
                .then_some(&self.rejected_body_budget),
            rejected_permit: None,
            rejected_slot: false,
            prepaid: 0,
        };
        let limits = &self.limits;
        if admission.is_rejected() {
            if !peer.take_rejected_body() {
                return Err(Refusal::unknown_key());
            }
            charge.rejected_slot = true;
            match declared_length {
                Some(length) if length > REJECTED_BODY_BYTES as u64 => {
                    return Err(Refusal::unknown_key());
                }
                Some(length) => {
                    charge.reserve_rejected((length as usize).max(1))?;
                }
                None => {
                    let initial_capacity = limits
                        .max_body_bytes
                        .min(REJECTED_BODY_BYTES)
                        .min(FIRST_BODY_ROOM);
                    charge.reserve_rejected(initial_capacity.max(1))?;
                }
            }
        }
        let capacity_charged = admission.is_rejected() && declared_length.is_none();
        let body = collect_body_inner(
            body,
            limits.max_body_bytes,
            limits.head_timeout,
            capacity_charged,
            |bytes| {
                if capacity_charged {
                    charge.add_capacity(bytes)
                } else {
                    charge.add(bytes)
                }
            },
        );
        let body = match timeout(limits.body_timeout, body).await {
            Ok(Ok(body)) => body,
            Ok(Err(_)) if admission.is_rejected() => return Err(Refusal::unknown_key()),
            Ok(Err(refusal)) => return Err(refusal),
            Err(_) if admission.is_rejected() => return Err(Refusal::unknown_key()),
            Err(_) => return Err(Refusal::body_timed_out()),
        };
        exchange.unread.store(false, Ordering::Release);
        if let HeadAdmission::Rejected { auth, inactive } = admission {
            self.refuse_verified_rejected(&parts, &body, peer.address(), &auth, inactive);
            return Err(Refusal::unknown_key());
        }
        let HeadAdmission::Active(active) = admission else {
            unreachable!("rejected admissions returned above");
        };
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
        let request = Request::from_parts(parts, Full::new(body.clone()));
        let keys = Arc::clone(&self.keys);
        let audience = self.audience.clone();
        let method = request.method().as_str().to_owned();
        let target = if request.uri().scheme().is_none() && request.uri().authority().is_none() {
            request
                .uri()
                .path_and_query()
                .map(|value| value.as_str().to_owned())
        } else {
            None
        };
        let peer_address = peer.address();
        #[cfg(test)]
        let audit_checks = Arc::clone(&self.rejected_verification_checks);
        let future = service.oneshot(request);
        match timeout(
            deadline,
            with_lookup_audit(
                move |kid| {
                    if kid == active.auth.kid {
                        verify_and_report_rejected(RejectedVerification {
                            keys: &keys,
                            audience: &audience,
                            method: &method,
                            target: target.as_deref(),
                            body: &body,
                            peer: peer_address,
                            auth: &active.auth,
                            inactive: Some(InactiveKey {
                                public_key: active.public_key,
                                user_name: active.user_name.clone(),
                            }),
                            report: true,
                            #[cfg(test)]
                            checks: &audit_checks,
                        });
                    }
                },
                future,
            ),
        )
        .await
        {
            Ok(Ok(response)) => Ok(classify_sdk_response(response, &exchange.outcome).await),
            Ok(Err(never)) => match never {},
            Err(_) => Err(Refusal::new(
                JackServerEvent::Timeout(JackTimeoutPhase::Dispatch),
                StatusCode::GATEWAY_TIMEOUT,
                "Request dispatch timed out; outcome unknown and the request may have completed",
            )),
        }
    }

    fn refuse_verified_rejected(
        &self,
        parts: &Parts,
        body: &[u8],
        peer: std::net::IpAddr,
        auth: &RequestAuth,
        inactive: Option<InactiveKey>,
    ) {
        let target = if parts.uri.scheme().is_none() && parts.uri.authority().is_none() {
            parts.uri.path_and_query().map(|value| value.as_str())
        } else {
            None
        };
        verify_and_report_rejected(RejectedVerification {
            keys: &self.keys,
            audience: &self.audience,
            method: parts.method.as_str(),
            target,
            body,
            peer,
            auth,
            inactive,
            report: true,
            #[cfg(test)]
            checks: &self.rejected_verification_checks,
        });
    }

    /// Decides what needs no body, before a byte of it is read. `length` is the declared length
    /// of the body, 0 when it is sent in chunks.
    fn admit_head(&self, parts: &Parts, length: u64) -> Result<HeadAdmission, Refusal> {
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
        let admission = self
            .recognize(&parts.headers)
            .map_err(|error| Refusal::unauthenticated(&error))?;
        if u64::try_from(self.limits.max_body_bytes).is_ok_and(|limit| length > limit) {
            return Err(if admission.is_rejected() {
                Refusal::unknown_key()
            } else {
                Refusal::body_too_large()
            });
        }
        if admission.is_rejected() && length > REJECTED_BODY_BYTES as u64 {
            return Err(Refusal::unknown_key());
        }
        Ok(admission)
    }

    /// Classifies the head. Rejected keys share the body path; only inactive registered keys keep
    /// verification material through body collection for audit reporting.
    fn recognize(&self, headers: &HeaderMap) -> Result<HeadAdmission, JackError> {
        let refused = |code: &str, message: &str| JackError::new(401, code, message);
        let mut values = Vec::new();
        for value in headers.get_all(JACK_AUTH) {
            values.push(value.to_str().map_err(|_| {
                refused(codes::MALFORMED_AUTH, "Jack-Auth header is not valid UTF-8")
            })?);
        }
        let auth = parse_request_auth(&values)?;
        let Some((public_key, user_name)) = self.keys.lookup_registered_key(&auth.kid) else {
            return Ok(HeadAdmission::Rejected {
                auth,
                inactive: None,
            });
        };
        if self.keys.is_active(&auth.kid) {
            if unix_seconds().abs_diff(auth.ts) > WINDOW_SECONDS.unsigned_abs() {
                return Err(refused(
                    codes::TIMESTAMP_OUT_OF_WINDOW,
                    "timestamp is outside the acceptance window",
                ));
            }
            return Ok(HeadAdmission::Active(ActiveKey {
                auth,
                public_key,
                user_name,
            }));
        }
        Ok(HeadAdmission::Rejected {
            auth,
            inactive: Some(InactiveKey {
                public_key,
                user_name,
            }),
        })
    }
}

struct RejectedVerification<'a> {
    keys: &'a KeyState,
    audience: &'a str,
    method: &'a str,
    target: Option<&'a str>,
    body: &'a [u8],
    peer: std::net::IpAddr,
    auth: &'a RequestAuth,
    inactive: Option<InactiveKey>,
    report: bool,
    #[cfg(test)]
    checks: &'a std::sync::atomic::AtomicUsize,
}

/// Runs the same signature/audit work for every fully received rejected request. Unknown keys
/// verify against a fixed, valid Ed25519 public key; that result is deliberately discarded.
fn verify_and_report_rejected(context: RejectedVerification<'_>) {
    let RejectedVerification {
        keys,
        audience,
        method,
        target,
        body,
        peer,
        auth,
        inactive,
        report,
        #[cfg(test)]
        checks,
    } = context;
    let target_valid = target.is_some_and(|target| {
        target.starts_with('/') && target.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    });
    let timestamp_valid = unix_seconds().abs_diff(auth.ts) <= WINDOW_SECONDS.unsigned_abs();
    let Ok(signature) = decode_b64url_fixed(&auth.sig, 64) else {
        return;
    };
    let signing = request_signing_string(
        method,
        target.filter(|_| target_valid).unwrap_or(""),
        audience,
        &auth.kid,
        auth.ts,
        &auth.nonce,
        body,
    );
    let (public_key, audit_identity) = match inactive.as_ref() {
        Some(inactive) => (&inactive.public_key, Some(inactive.user_name.as_str())),
        None => (&UNKNOWN_DUMMY_PUBLIC_KEY, None),
    };
    let valid = verify(public_key, signing.as_bytes(), &signature);
    #[cfg(test)]
    checks.fetch_add(1, Ordering::SeqCst);
    if let Some(user_name) = audit_identity {
        if valid && target_valid && timestamp_valid && report {
            keys.inactive_key_verified(&auth.kid, user_name, peer);
        }
    } else {
        std::hint::black_box(valid);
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
