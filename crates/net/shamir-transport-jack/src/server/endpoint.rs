//! JSON-RPC endpoint and transport error construction.

use std::convert::Infallible;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use mcp_jack::server::identity::VerifiedIdentity;
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::sync::mpsc;
use tower::Service;

use super::outcome::mark_outcome;
use crate::admission::KeyAdmission;
use crate::config::{JackServerEvent, JackTimeoutPhase};
use crate::dispatch::{JackDispatchError, JackDispatcher, JackReceipt, JackReply};

/// The protocol versions this endpoint speaks, newest first. Older ones have no
/// `structuredContent`, which carries every reply.
const PROTOCOL_VERSIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];

/// Longest accepted request id, so that every fixed reply fits the smallest
/// allowed response limit.
const MAX_ID_BYTES: usize = 128;

const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const BUSY: i64 = -32000;
const UNSUPPORTED_VERSION: i64 = -32022;

pub(super) type EndpointFuture =
    Pin<Box<dyn Future<Output = Result<Response<Full<Bytes>>, Infallible>> + Send + 'static>>;

#[derive(Clone)]
pub(super) struct EndpointService {
    pub(super) dispatcher: Arc<dyn JackDispatcher>,
    pub(super) peer: IpAddr,
    /// Takes the receipt of the reply to the end of the connection.
    pub(super) receipts: mpsc::Sender<Box<dyn JackReceipt>>,
    pub(super) active_keys: Arc<KeyAdmission>,
    pub(super) dispatch_timeout: Duration,
    pub(super) max_response_bytes: usize,
    pub(super) outcome: Arc<AtomicU8>,
}

impl Service<Request<Full<Bytes>>> for EndpointService {
    type Response = Response<Full<Bytes>>;
    type Error = Infallible;
    type Future = EndpointFuture;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Full<Bytes>>) -> Self::Future {
        let endpoint = self.clone();
        Box::pin(async move { Ok(endpoint.answer(request).await) })
    }
}

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Option<Box<RawValue>>,
    method: String,
    #[serde(default)]
    params: Option<RpcParams>,
}
#[derive(Default, Deserialize)]
struct RpcParams {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<Box<RawValue>>,
    #[serde(default, rename = "protocolVersion")]
    protocol_version: Option<String>,
}

impl EndpointService {
    async fn answer(&self, request: Request<Full<Bytes>>) -> Response<Full<Bytes>> {
        let (parts, body) = request.into_parts();
        let body = match body.collect().await {
            Ok(body) => body.to_bytes(),
            Err(never) => match never {},
        };
        let Ok(rpc) = serde_json::from_slice::<RpcRequest>(&body) else {
            return self.refuse(None, INVALID_REQUEST, "Invalid Request");
        };
        // A `null` id counts as a missing one.
        let id = rpc.id.as_deref().map(RawValue::get);
        if id.is_some_and(|id| id.len() > MAX_ID_BYTES) {
            return self.refuse(None, INVALID_REQUEST, "Request id is too long");
        }
        // `initialize` negotiates the version in its body.
        if rpc.method != "initialize" && names_unsupported_version(&parts.headers) {
            mark_outcome(&self.outcome, JackServerEvent::RequestRefused);
            return unsupported_version(id);
        }
        let Some(id) = id else {
            // 202 promises no answer, so only a notification may get it.
            if rpc.method.starts_with("notifications/") {
                let mut response = Response::new(Full::new(Bytes::new()));
                *response.status_mut() = StatusCode::ACCEPTED;
                return response;
            }
            return self.refuse(None, INVALID_REQUEST, "Invalid Request");
        };
        let params = rpc.params.unwrap_or_default();
        match rpc.method.as_str() {
            "initialize" => initialize(id, params.protocol_version.as_deref()),
            "ping" => json_rpc_response(id, "{}"),
            "tools/list" => json_rpc_response(id, "{\"tools\":[{\"name\":\"request\",\"description\":\"Execute one named ShamirDB request.\",\"inputSchema\":{\"type\":\"object\"}}]}"),
            "tools/call" => {
                let identity = parts.extensions.get::<VerifiedIdentity>();
                self.call_tool(id, &params, identity).await
            }
            _ => self.refuse(Some(id), METHOD_NOT_FOUND, "Method not found"),
        }
    }

    async fn call_tool(
        &self,
        id: &str,
        params: &RpcParams,
        identity: Option<&VerifiedIdentity>,
    ) -> Response<Full<Bytes>> {
        if params.name.as_deref() != Some("request") {
            return self.refuse(Some(id), INVALID_PARAMS, "Unknown tool");
        }
        let Some(arguments) = params.arguments.as_deref().map(RawValue::get) else {
            return self.refuse(Some(id), INVALID_PARAMS, "Missing arguments");
        };
        if !is_object(arguments) {
            return self.refuse(Some(id), INVALID_PARAMS, "Arguments must be an object");
        }
        let Some(identity) = identity else {
            return self.refuse(Some(id), INVALID_REQUEST, "Unauthenticated");
        };
        let Some(_key_slot) = self.active_keys.admit(identity.kid()) else {
            mark_outcome(&self.outcome, JackServerEvent::KeyRequestLimit);
            return rpc_error(
                Some(id),
                BUSY,
                "Too many requests of this key in progress; request was not executed",
            );
        };
        mark_outcome(&self.outcome, JackServerEvent::DispatchCut);
        let dispatch = self
            .dispatcher
            .dispatch(identity.kid(), self.peer, arguments.as_bytes());
        match tokio::time::timeout(self.dispatch_timeout, dispatch).await {
            Ok(Ok(reply)) => self.wrap(id, reply),
            Ok(Err(JackDispatchError::Forbidden)) => {
                mark_outcome(&self.outcome, JackServerEvent::RequestRefused);
                json_rpc_response(id, "{\"content\":[{\"type\":\"text\",\"text\":\"operation is not permitted\"}],\"isError\":true}")
            }
            Ok(Err(JackDispatchError::Internal)) => self.fail(
                id,
                JackServerEvent::DispatchFailed,
                "Request failed; outcome unknown",
            ),
            Err(_) => self.fail(
                id,
                JackServerEvent::Timeout(JackTimeoutPhase::Dispatch),
                "Request timed out; outcome unknown and the request may have completed",
            ),
        }
    }

    /// Wraps the reply of an executed request; one that cannot be returned says so, and its
    /// receipt is dropped.
    fn wrap(&self, id: &str, reply: JackReply) -> Response<Full<Bytes>> {
        let JackReply { json, receipt } = reply;
        // `structuredContent` must be an object.
        let reply = String::from_utf8(json)
            .ok()
            .and_then(|json| RawValue::from_string(json).ok())
            .filter(|json| is_object(json.get()));
        let Some(reply) = reply else {
            return self.fail(
                id,
                JackServerEvent::InvalidDispatcherReply,
                "Invalid dispatcher reply; request was executed",
            );
        };
        let result = format!("{{\"content\":[],\"structuredContent\":{}}}", reply.get());
        let body = json_rpc_body(id, &result);
        if body.len() > self.max_response_bytes {
            return self.fail(
                id,
                JackServerEvent::ReplyLimit,
                "Reply limit exceeded; request was executed",
            );
        }
        if let Some(receipt) = receipt {
            // There is room: a connection has one request.
            let _ = self.receipts.try_send(receipt);
        }
        json_response(body)
    }

    /// The error of a request that was not dispatched.
    fn refuse(&self, id: Option<&str>, code: i64, message: &str) -> Response<Full<Bytes>> {
        mark_outcome(&self.outcome, JackServerEvent::RequestRefused);
        rpc_error(id, code, message)
    }

    /// The error of a request that was dispatched.
    fn fail(&self, id: &str, event: JackServerEvent, message: &str) -> Response<Full<Bytes>> {
        mark_outcome(&self.outcome, event);
        rpc_error(Some(id), INTERNAL_ERROR, message)
    }
}

/// Whether valid JSON text is an object.
fn is_object(json: &str) -> bool {
    json.trim_start().starts_with('{')
}

/// Agrees on the version the client asks for when it is supported, else on the newest.
fn initialize(id: &str, asked: Option<&str>) -> Response<Full<Bytes>> {
    let version = PROTOCOL_VERSIONS
        .into_iter()
        .find(|version| Some(*version) == asked)
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    let result = format!(
        "{{\"protocolVersion\":\"{version}\",\"capabilities\":{{\"tools\":{{\"listChanged\":false}}}},\"serverInfo\":{{\"name\":\"shamir-db\",\"version\":\"{}\"}}}}",
        env!("CARGO_PKG_VERSION")
    );
    json_rpc_response(id, &result)
}

/// Whether the request names a protocol version this endpoint does not speak. A request without
/// the header comes from a client that made no handshake and is served.
fn names_unsupported_version(headers: &HeaderMap) -> bool {
    headers
        .get_all("MCP-Protocol-Version")
        .iter()
        .any(|named| !PROTOCOL_VERSIONS.iter().any(|version| *named == **version))
}

/// The 400 that leads a client of a newer protocol to `initialize`.
fn unsupported_version(id: Option<&str>) -> Response<Full<Bytes>> {
    let id = id.unwrap_or("null");
    let supported = PROTOCOL_VERSIONS.join("\",\"");
    let mut response = json_response(format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":{UNSUPPORTED_VERSION},\"message\":\"Unsupported protocol version\",\"data\":{{\"supported\":[\"{supported}\"]}}}}}}"
    ));
    *response.status_mut() = StatusCode::BAD_REQUEST;
    response
}

fn json_rpc_response(id: &str, result: &str) -> Response<Full<Bytes>> {
    json_response(json_rpc_body(id, result))
}

fn json_rpc_body(id: &str, result: &str) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{result}}}")
}

fn json_response(body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}

fn rpc_error(id: Option<&str>, code: i64, message: &str) -> Response<Full<Bytes>> {
    let id = id.unwrap_or("null");
    let message = serde_json::to_string(message).unwrap_or_else(|_| "\"error\"".to_owned());
    let body = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":{code},\"message\":{message}}}}}"
    );
    json_response(body)
}

/// Builds an unsigned JSON-RPC transport error with a null id.
pub(super) fn transport_error(
    status: StatusCode,
    code: i64,
    message: &str,
) -> Response<Full<Bytes>> {
    let mut response = rpc_error(None, code, message);
    *response.status_mut() = status;
    response
}
