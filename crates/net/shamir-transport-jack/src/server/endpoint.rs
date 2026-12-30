//! JSON-RPC endpoint and transport error construction.

use std::convert::Infallible;
use std::sync::atomic::AtomicU8;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use mcp_jack::server::identity::VerifiedIdentity;
use serde::Deserialize;
use serde_json::value::RawValue;
use tower::Service;

use super::outcome::mark_outcome;
use crate::config::{JackServerEvent, JackTimeoutPhase};
use crate::dispatch::{JackDispatchError, JackDispatcher};

pub(super) type EndpointFuture = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<Response<Full<Bytes>>, Infallible>>
            + Send
            + 'static,
    >,
>;

#[derive(Clone)]
pub(super) struct EndpointService {
    pub(super) dispatcher: Arc<dyn JackDispatcher>,
    pub(super) dispatch_timeout: Duration,
    pub(super) max_response_bytes: usize,
    pub(super) outcome: Arc<AtomicU8>,
}
impl Service<Request<Full<Bytes>>> for EndpointService {
    type Response = Response<Full<Bytes>>;
    type Error = Infallible;
    type Future = EndpointFuture;

    fn poll_ready(
        &mut self,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Full<Bytes>>) -> Self::Future {
        let dispatcher = Arc::clone(&self.dispatcher);
        let dispatch_timeout = self.dispatch_timeout;
        let max_response_bytes = self.max_response_bytes;
        let outcome = Arc::clone(&self.outcome);
        Box::pin(endpoint(
            request,
            dispatcher,
            dispatch_timeout,
            max_response_bytes,
            outcome,
        ))
    }
}

/// Longest accepted request id, so that every fixed reply fits the smallest
/// allowed response limit.
const MAX_ID_BYTES: usize = 128;

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Option<Box<RawValue>>,
    method: String,
    #[serde(default)]
    params: Option<RpcParams>,
}
#[derive(Deserialize)]
struct RpcParams {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<Box<RawValue>>,
}

async fn endpoint(
    request: Request<Full<Bytes>>,
    dispatcher: Arc<dyn JackDispatcher>,
    dispatch_timeout: Duration,
    max_response_bytes: usize,
    outcome: Arc<AtomicU8>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let identity = request.extensions().get::<VerifiedIdentity>().cloned();
    let body = request
        .into_body()
        .collect()
        .await
        .map(|body| body.to_bytes())
        .unwrap_or_default();
    let Ok(rpc) = serde_json::from_slice::<RpcRequest>(&body) else {
        mark_outcome(&outcome, JackServerEvent::RequestRefused);
        return Ok(rpc_error(None, -32600, "Invalid Request"));
    };
    let Some(id) = rpc.id else {
        let mut response = Response::new(Full::new(Bytes::new()));
        *response.status_mut() = StatusCode::ACCEPTED;
        return Ok(response);
    };
    if id.get().len() > MAX_ID_BYTES {
        mark_outcome(&outcome, JackServerEvent::RequestRefused);
        return Ok(rpc_error(None, -32600, "Request id is too long"));
    }
    match rpc.method.as_str() {
        "initialize" => {
            let result = format!(
                "{{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{{\"tools\":{{\"listChanged\":false}}}},\"serverInfo\":{{\"name\":\"shamir-db\",\"version\":\"{}\"}}}}",
                env!("CARGO_PKG_VERSION")
            );
            Ok(json_rpc_response(id.get(), &result))
        }
        "ping" => Ok(json_rpc_response(id.get(), "{}")),
        "tools/list" => Ok(json_rpc_response(id.get(), "{\"tools\":[{\"name\":\"request\",\"description\":\"Execute one named ShamirDB request.\",\"inputSchema\":{\"type\":\"object\"}}]}")),
        "tools/call" => {
            match tokio::time::timeout(dispatch_timeout, async {
                let name = rpc.params.as_ref().and_then(|p| p.name.as_deref());
                if name != Some("request") {
                    mark_outcome(&outcome, JackServerEvent::RequestRefused);
                    return Ok(rpc_error(Some(id.get()), -32602, "Unknown tool"));
                }
                let Some(arguments) = rpc.params.as_ref().and_then(|p| p.arguments.as_ref()) else {
                    mark_outcome(&outcome, JackServerEvent::RequestRefused);
                    return Ok(rpc_error(Some(id.get()), -32602, "Missing arguments"));
                };
                if !arguments.get().trim_start().starts_with('{') {
                    mark_outcome(&outcome, JackServerEvent::RequestRefused);
                    return Ok(rpc_error(Some(id.get()), -32602, "Arguments must be an object"));
                }
                let Some(identity) = identity else {
                    mark_outcome(&outcome, JackServerEvent::RequestRefused);
                    return Ok(rpc_error(Some(id.get()), -32600, "Unauthenticated"));
                };
                match dispatcher.dispatch(identity.kid(), arguments.get().as_bytes()).await {
                    Ok(reply) => {
                        let raw = std::str::from_utf8(&reply.json)
                            .ok()
                            .and_then(|s| RawValue::from_string(s.to_owned()).ok());
                        let Some(raw) = raw else {
                            mark_outcome(&outcome, JackServerEvent::RequestRefused);
                            return Ok(rpc_error(Some(id.get()), -32603, "Invalid dispatcher reply"));
                        };
                        let result = format!("{{\"content\":[],\"structuredContent\":{}}}", raw.get());
                        let body = json_rpc_body(id.get(), &result);
                        if body.len() > max_response_bytes {
                            mark_outcome(&outcome, JackServerEvent::ReplyLimit);
                            return Ok(rpc_error(
                                Some(id.get()),
                                -32603,
                                "Reply limit exceeded; request was executed",
                            ));
                        }
                        Ok(json_response(body))
                    }
                    Err(JackDispatchError::Forbidden) => {
                        mark_outcome(&outcome, JackServerEvent::RequestRefused);
                        Ok(json_rpc_response(id.get(), "{\"content\":[{\"type\":\"text\",\"text\":\"operation is not permitted\"}],\"isError\":true}"))
                    }
                    Err(JackDispatchError::Internal) => {
                        mark_outcome(&outcome, JackServerEvent::RequestRefused);
                        Ok(rpc_error(Some(id.get()), -32603, "Request failed"))
                    }
                }
            })
            .await
            {
                Ok(response) => response,
                Err(_) => {
                    mark_outcome(&outcome, JackServerEvent::Timeout(JackTimeoutPhase::Dispatch));
                    Ok(rpc_error(
                        Some(id.get()),
                        -32603,
                        "Request timed out; outcome unknown and the request may have completed",
                    ))
                }
            }
        }
        _ => {
            mark_outcome(&outcome, JackServerEvent::RequestRefused);
            Ok(rpc_error(Some(id.get()), -32601, "Method not found"))
        }
    }
}

pub(super) fn json_rpc_response(id: &str, result: &str) -> Response<Full<Bytes>> {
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

pub(super) fn rpc_error(id: Option<&str>, code: i64, message: &str) -> Response<Full<Bytes>> {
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
