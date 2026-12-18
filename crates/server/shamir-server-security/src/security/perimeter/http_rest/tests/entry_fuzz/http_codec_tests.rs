use std::cell::Cell;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::http::StatusCode;
use bytes::Bytes;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::{
    encode_reply, parse_body_codec_header, sniff_root, BodyCodec,
};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_transport_http::{
    serve, serve_with_ws, BodyBudget, ConnAdmission, Endpoint, EndpointSet, ExecOutcome,
    ExecStatus, GateDecision, HeadOk, HttpLimits, HttpServerConfig, PeerInfo, RequestMetadata,
    RestExecutor, TokenGate, UpgradeHead, UpgradedIo, WsAdmission, WsReject, WsRoute, WsUpgrade,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
struct GateMode {
    early_forbidden: bool,
    revalidation_forbidden: bool,
}

struct Gate(GateMode);

impl TokenGate for Gate {
    type Grant = ();

    async fn authenticate(
        &self,
        _: shamir_transport_http::AuthHeader<'_>,
        _: Endpoint,
        _: PeerInfo,
    ) -> GateDecision<Self::Grant> {
        if self.0.early_forbidden {
            GateDecision::Forbidden(String::from("early_denial"))
        } else {
            GateDecision::Allow(())
        }
    }

    fn still_valid(&self, _: &Self::Grant) -> bool {
        true
    }

    fn revalidate(&self, _: &Self::Grant) -> GateDecision<()> {
        if self.0.revalidation_forbidden {
            GateDecision::Forbidden(String::from("late_denial"))
        } else {
            GateDecision::Allow(())
        }
    }
}

struct Executor {
    force_internal_error: bool,
}

impl Executor {
    fn execute_request(&self, body: Bytes, metadata: RequestMetadata) -> ExecOutcome {
        if self.force_internal_error {
            return ExecOutcome {
                status: ExecStatus::InternalServerError,
                body: Bytes::from_static(b"must-not-escape"),
                retry_after_secs: None,
                hold: None,
            };
        }
        let codec = if metadata.bodyless {
            match parse_body_codec_header(metadata.body_codec_values.iter().map(Vec::as_slice)) {
                Ok(Some(codec)) => codec,
                Ok(None) => BodyCodec::Numeric,
                Err(_) => {
                    return ExecOutcome {
                        status: ExecStatus::BadRequest,
                        body: Bytes::new(),
                        retry_after_secs: None,
                        hold: None,
                    }
                }
            }
        } else {
            sniff_root(&body).unwrap_or(BodyCodec::Named)
        };
        let decoded = match wire_decode::<DbRequest>(&body) {
            Ok(decoded) => decoded,
            Err(_) => {
                let body = encode_reply(&wire_error("invalid_request"), BodyCodec::Numeric)
                    .map(Bytes::from)
                    .unwrap_or_else(|_| Bytes::new());
                let status = if body.is_empty() {
                    ExecStatus::InternalServerError
                } else {
                    ExecStatus::BadRequest
                };
                return ExecOutcome {
                    status,
                    body,
                    retry_after_secs: None,
                    hold: None,
                };
            }
        };
        let _ = decoded;
        match encode_reply(&DbResponse::Pong, codec) {
            Ok(body) => ExecOutcome {
                status: ExecStatus::Ok,
                body: Bytes::from(body),
                retry_after_secs: None,
                hold: None,
            },
            Err(_) => ExecOutcome {
                status: ExecStatus::InternalServerError,
                body: Bytes::new(),
                retry_after_secs: None,
                hold: None,
            },
        }
    }
}

impl RestExecutor<()> for Executor {
    async fn execute(&self, _: &(), body: Bytes) -> ExecOutcome {
        self.execute_request(body, RequestMetadata::default())
    }

    async fn execute_with_metadata(
        &self,
        _: &(),
        body: Bytes,
        metadata: RequestMetadata,
    ) -> ExecOutcome {
        self.execute_request(body, metadata)
    }
}

struct Admission;

impl ConnAdmission for Admission {
    fn admit(&self, _: &SocketAddr) -> Option<Box<dyn Send + Sync>> {
        Some(Box::new(()))
    }
}

/// Minimal upgrade hook: the head is always valid and admission is never
/// reached in this suite, because the gate's typed Forbidden refusal fires
/// after `check_head` and before `admit` in the native WS route.
struct NeverAdmitWs;

impl WsUpgrade<()> for NeverAdmitWs {
    type HeadState = ();
    type Session = ();

    fn check_head(
        &self,
        _: WsRoute,
        _: UpgradeHead<'_>,
        _: PeerInfo,
    ) -> Result<HeadOk<Self::HeadState>, WsReject> {
        Ok(HeadOk { state: () })
    }

    fn admit(
        &self,
        _: WsRoute,
        _: HeadOk<Self::HeadState>,
        _: Option<()>,
        _: PeerInfo,
    ) -> Result<WsAdmission<Self::Session>, WsReject> {
        unreachable!("gate Forbidden refusal must precede admission")
    }

    async fn run(&self, _: Self::Session, _: UpgradedIo, _: CancellationToken) {
        unreachable!("gate Forbidden refusal must prevent any session")
    }
}

/// Drives one native WebSocket-upgrade request through `serve_with_ws` and
/// returns the raw HTTP response, mirroring `exchange` but with the WS hook.
async fn exchange_ws(request: &[u8]) -> HttpResponse {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let address = listener.local_addr().expect("listener address");
    let config = Arc::new(HttpServerConfig {
        limits: HttpLimits::new(4096, Arc::new(BodyBudget::new(8192))),
        endpoints: EndpointSet {
            rest: true,
            ws: true,
        },
        tls: None,
        hsts: false,
        forbidden_body: Arc::new(|code: &str, metadata| {
            let codec = if let Some(body) = metadata.request_body.as_deref() {
                sniff_root(body).unwrap_or(BodyCodec::Numeric)
            } else if metadata.selector_eligible {
                match parse_body_codec_header(metadata.body_codec_values.iter().map(Vec::as_slice))
                {
                    Ok(Some(codec)) => codec,
                    Ok(None) | Err(_) => BodyCodec::Numeric,
                }
            } else {
                BodyCodec::Numeric
            };
            let response = wire_error(code);
            encode_reply(&response, codec)
                .map(|body| shamir_transport_http::GateDenialResponse {
                    status: StatusCode::FORBIDDEN,
                    body: Bytes::from(body),
                })
                .unwrap_or_else(|_| shamir_transport_http::GateDenialResponse {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    body: Bytes::new(),
                })
        }),
        ping_body: Bytes::from(wire_encode(&DbRequest::Ping).expect("encode numeric Ping")),
    });
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(serve_with_ws(
        listener,
        config,
        Arc::new(Gate(GateMode {
            early_forbidden: true,
            revalidation_forbidden: false,
        })),
        Arc::new(Executor {
            force_internal_error: false,
        }),
        Arc::new(Admission),
        shutdown.clone(),
        Arc::new(NeverAdmitWs),
    ));
    let mut stream = TcpStream::connect(address).await.expect("connect listener");
    stream.write_all(request).await.expect("write HTTP request");
    stream.shutdown().await.expect("finish request write");
    let mut response = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        stream.read_to_end(&mut response),
    )
    .await
    .expect("HTTP response deadline")
    .expect("read HTTP response");
    shutdown.cancel();
    server.await.expect("server task").expect("server shutdown");
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("HTTP response separator");
    HttpResponse {
        head: String::from_utf8(response[..split].to_vec()).expect("HTTP response head"),
        body: response[split + 4..].to_vec(),
    }
}

struct HttpResponse {
    head: String,
    body: Vec<u8>,
}

async fn exchange(gate_mode: GateMode, request: &[u8], force_internal_error: bool) -> HttpResponse {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let address = listener.local_addr().expect("listener address");
    let config = Arc::new(HttpServerConfig {
        limits: HttpLimits::new(4096, Arc::new(BodyBudget::new(8192))),
        endpoints: EndpointSet {
            rest: true,
            ws: false,
        },
        tls: None,
        hsts: false,
        forbidden_body: Arc::new(|code: &str, metadata| {
            // Mirror the production rollout policy: the selector applies only
            // to selector-eligible requests without a complete body.
            let codec = if let Some(body) = metadata.request_body.as_deref() {
                sniff_root(body).unwrap_or(BodyCodec::Numeric)
            } else if metadata.selector_eligible {
                match parse_body_codec_header(metadata.body_codec_values.iter().map(Vec::as_slice))
                {
                    Ok(Some(codec)) => codec,
                    Ok(None) => BodyCodec::Numeric,
                    Err(_) => {
                        return shamir_transport_http::GateDenialResponse {
                            status: StatusCode::BAD_REQUEST,
                            body: Bytes::new(),
                        };
                    }
                }
            } else {
                BodyCodec::Numeric
            };
            let response = wire_error(code);
            match encode_reply(&response, codec) {
                Ok(body) => shamir_transport_http::GateDenialResponse {
                    status: StatusCode::FORBIDDEN,
                    body: Bytes::from(body),
                },
                Err(_) => shamir_transport_http::GateDenialResponse {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    body: Bytes::new(),
                },
            }
        }),
        ping_body: Bytes::from(wire_encode(&DbRequest::Ping).expect("encode numeric Ping")),
    });
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(serve(
        listener,
        config,
        Arc::new(Gate(gate_mode)),
        Arc::new(Executor {
            force_internal_error,
        }),
        Arc::new(Admission),
        shutdown.clone(),
    ));
    let mut stream = TcpStream::connect(address).await.expect("connect listener");
    stream.write_all(request).await.expect("write HTTP request");
    stream.shutdown().await.expect("finish request write");
    let mut response = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        stream.read_to_end(&mut response),
    )
    .await
    .expect("HTTP response deadline")
    .expect("read HTTP response");
    shutdown.cancel();
    server.await.expect("server task").expect("server shutdown");
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("HTTP response separator");
    HttpResponse {
        head: String::from_utf8(response[..split].to_vec()).expect("HTTP response head"),
        body: response[split + 4..].to_vec(),
    }
}

#[tokio::test]
async fn bodyless_ping_codec_status_and_body_matrix() {
    let cases = [
        (
            Some("numeric"),
            wire_encode(&DbResponse::Pong).expect("numeric Pong"),
        ),
        (
            None,
            wire_encode(&DbResponse::Pong).expect("default numeric Pong"),
        ),
    ];
    for (selector, expected_body) in cases {
        let header = selector.map_or(String::new(), |value| {
            format!("X-Shamir-Body-Codec: {value}\r\n")
        });
        let request = format!(
            "GET /shamir/v1/ping HTTP/1.1\r\nHost: localhost\r\n{header}Connection: close\r\n\r\n"
        );
        let response = exchange(
            GateMode {
                early_forbidden: false,
                revalidation_forbidden: false,
            },
            request.as_bytes(),
            false,
        )
        .await;
        assert!(
            response.head.starts_with("HTTP/1.1 200"),
            "{}",
            response.head
        );
        assert_eq!(response.body, expected_body);
    }
}

#[tokio::test]
async fn bodyless_invalid_and_duplicate_selectors_are_status_only_400() {
    for headers in [
        "X-Shamir-Body-Codec: other\r\n",
        "X-Shamir-Body-Codec: named\r\nX-Shamir-Body-Codec: numeric\r\n",
    ] {
        let request = format!(
            "GET /shamir/v1/ping HTTP/1.1\r\nHost: localhost\r\n{headers}Connection: close\r\n\r\n"
        );
        let response = exchange(
            GateMode {
                early_forbidden: false,
                revalidation_forbidden: false,
            },
            request.as_bytes(),
            false,
        )
        .await;
        assert!(
            response.head.starts_with("HTTP/1.1 400"),
            "{}",
            response.head
        );
        assert!(wire_decode::<DbResponse>(&response.body).is_err());
        assert!(response
            .head
            .to_ascii_lowercase()
            .contains("content-length: 0"));
    }
}

#[tokio::test]
async fn early_and_revalidation_denials_use_header_then_complete_post_bytes() {
    let early = exchange(
        GateMode {
            early_forbidden: true,
            revalidation_forbidden: false,
        },
        b"GET /shamir/v1/ping HTTP/1.1\r\nHost: localhost\r\nX-Shamir-Body-Codec: numeric\r\nConnection: close\r\n\r\n",
        false,
    )
    .await;
    assert!(early.head.starts_with("HTTP/1.1 403"), "{}", early.head);
    assert_eq!(
        early.body,
        wire_encode(&wire_error("early_denial")).expect("numeric early denial")
    );

    let numeric_ping = wire_encode(&DbRequest::Ping).expect("numeric Ping");
    let late_request = format!(
        "POST /shamir/v1/request HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/msgpack\r\nX-Shamir-Body-Codec: named\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        numeric_ping.len()
    );
    let mut late_wire = late_request.into_bytes();
    late_wire.extend_from_slice(&numeric_ping);
    let late = exchange(
        GateMode {
            early_forbidden: false,
            revalidation_forbidden: true,
        },
        &late_wire,
        false,
    )
    .await;
    assert!(late.head.starts_with("HTTP/1.1 403"), "{}", late.head);
    assert_eq!(
        late.body,
        wire_encode(&wire_error("late_denial")).expect("numeric late denial")
    );
}

#[tokio::test]
async fn early_denial_on_unknown_ping_like_path_stays_named_despite_numeric_selector() {
    // An unknown path that merely ends in `/ping` is NOT the synthetic ping
    // route: the transport must not mark it selector-eligible, so the early
    // gate refusal stays in the named encoding (and an invalid selector can
    // never turn it into a status-only 400) even with a numeric selector.
    let response = exchange(
        GateMode {
            early_forbidden: true,
            revalidation_forbidden: false,
        },
        b"GET /other/ping HTTP/1.1\r\nHost: localhost\r\nX-Shamir-Body-Codec: numeric\r\nConnection: close\r\n\r\n",
        false,
    )
    .await;
    assert!(
        response.head.starts_with("HTTP/1.1 403"),
        "{}",
        response.head
    );
    let expected = wire_error("early_denial");
    let legacy_body = rmp_serde::to_vec_named(&expected).expect("legacy named denial specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert_eq!(
        response.body,
        wire_encode(&expected).expect("numeric ineligible-route denial")
    );
}

#[tokio::test]
async fn complete_post_bytes_override_a_contradictory_codec_selector() {
    let numeric_ping = wire_encode(&DbRequest::Ping).expect("numeric Ping");
    let request = format!(
        "POST /shamir/v1/request HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/msgpack\r\nX-Shamir-Body-Codec: named\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        numeric_ping.len()
    );
    let mut request = request.into_bytes();
    request.extend_from_slice(&numeric_ping);
    let response = exchange(
        GateMode {
            early_forbidden: false,
            revalidation_forbidden: false,
        },
        &request,
        false,
    )
    .await;
    assert!(
        response.head.starts_with("HTTP/1.1 200"),
        "{}",
        response.head
    );
    assert_eq!(
        response.body,
        wire_encode(&DbResponse::Pong).expect("numeric Pong")
    );
}

#[tokio::test]
async fn malformed_numeric_request_refuses_with_numeric_bytes_and_no_named_fallback() {
    // uint8(0) marker (numeric root sniff) followed by a trailing byte, so
    // the classified numeric decode fails with a typed decode error.
    let malformed_numeric = [0xcc_u8, 0x00, 0x2a];
    let request = format!(
        "POST /shamir/v1/request HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/msgpack\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        malformed_numeric.len()
    );
    let mut wire = request.into_bytes();
    wire.extend_from_slice(&malformed_numeric);
    let response = exchange(
        GateMode {
            early_forbidden: false,
            revalidation_forbidden: false,
        },
        &wire,
        false,
    )
    .await;
    assert!(
        response.head.starts_with("HTTP/1.1 400"),
        "{}",
        response.head
    );
    let expected = wire_error("invalid_request");
    // The classified error mirrors the NUMERIC request codec; it is never
    // re-encoded (no fallback) under the named encoding.
    assert_eq!(
        response.body,
        wire_encode(&expected).expect("numeric invalid_request")
    );
    let legacy_body = rmp_serde::to_vec_named(&expected).expect("legacy named refusal specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
}

#[tokio::test]
async fn internal_encode_failure_is_explicit_500_with_no_fallback_body() {
    let request = "GET /shamir/v1/ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let response = exchange(
        GateMode {
            early_forbidden: false,
            revalidation_forbidden: false,
        },
        request.as_bytes(),
        true,
    )
    .await;
    assert!(
        response.head.starts_with("HTTP/1.1 500"),
        "{}",
        response.head
    );
    assert!(response.body.is_empty());
    assert!(response
        .head
        .to_ascii_lowercase()
        .contains("content-length: 0"));
}

#[tokio::test]
async fn ws_upgrade_refusal_with_numeric_selector_is_numeric_403() {
    let request = "GET /shamir/v1/ws HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer anything\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nX-Shamir-Body-Codec: numeric\r\n\r\n";
    let response = exchange_ws(request.as_bytes()).await;
    assert!(
        response.head.starts_with("HTTP/1.1 403"),
        "{}",
        response.head
    );
    let expected = wire_error("early_denial");
    let legacy_body = rmp_serde::to_vec_named(&expected).expect("legacy named WS refusal specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert_eq!(
        response.body,
        wire_encode(&expected).expect("numeric WS refusal")
    );
}

#[test]
fn failed_reply_encoding_is_not_retried_under_another_codec() {
    let attempts = Cell::new(0u32);
    struct FailedReply<'a>(&'a Cell<u32>);
    impl serde::Serialize for FailedReply<'_> {
        fn serialize<S>(&self, _: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            self.0.set(self.0.get() + 1);
            Err(serde::ser::Error::custom("deliberate encode failure"))
        }
    }

    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        attempts.set(0);
        let result = encode_reply(&FailedReply(&attempts), codec);
        assert!(result.is_err());
        if codec == BodyCodec::Named {
            // Named is refused WITHOUT ever serializing the body (design:
            // no named reply channel, no fallback to another codec).
            assert_eq!(
                attempts.get(),
                0,
                "Named must refuse before invoking Serialize"
            );
        } else {
            assert_eq!(
                attempts.get(),
                1,
                "Serialize must be invoked exactly once under Numeric: a \
                 second attempt would increment the counter again"
            );
        }
    }
}

/// Legacy string classification -> numeric fault code (FK1 §15). Unknown
/// classifications use the fixed safe code `InvalidRequest`.
fn wire_fault_code(code: &str) -> WireFaultCode {
    match code {
        "access_denied"
        | "permission_denied"
        | "token_read_only"
        | "token_database_denied"
        | "token_request_denied" => WireFaultCode::AccessDenied,
        "validation" => WireFaultCode::Validation,
        "internal_error" => WireFaultCode::Internal,
        "early_denial" | "late_denial" => WireFaultCode::InvalidRequest,
        _ => WireFaultCode::InvalidRequest,
    }
}

/// Build the flat `WireFault` error response from the legacy string
/// classification (the fault carries no free-text message on the wire).
fn wire_error(code: &str) -> DbResponse {
    DbResponse::Error {
        fault: Box::new(WireFault::code(wire_fault_code(code))),
    }
}
