//! Hostile handshake tests (task 304 / #2168): path traversal variants
//! and long comma/whitespace/duplicate subprotocol offers, driven through
//! the same duplex + tungstenite request pattern as
//! `src/tests/server_tests.rs`. Ordinary origin rejection, wrong paths
//! and basic subprotocol negotiation are already covered there and are
//! NOT re-tested. The client handshake and the server-side accept task
//! are awaited under ONE shared 30 s watchdog per handshake; typed server
//! outcomes (`WsAcceptError::WrongPath`, `OriginRejected`,
//! `Handshake(Http(400))`) are observable from the server task even when
//! the client only sees a plain HTTP error status.
use std::time::Duration;

use tokio::io::duplex;
use tokio_tungstenite::tungstenite::handshake::client::{generate_key, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::WebSocketStream;

use crate::browser::BrowserOriginPolicy;
use crate::server::{
    accept_browser_ws, accept_native_ws, WsAcceptError, BROWSER_WS_PATH, NATIVE_WS_PATH,
    WS_SUBPROTOCOL,
};

const HANDSHAKE_WATCHDOG: Duration = Duration::from_secs(30);

/// Server stream type produced by the accept fns over a duplex.
type WsStream = WebSocketStream<tokio::io::DuplexStream>;

/// Shared hex context: first <=128 input bytes.
fn hex_head(bytes: &[u8]) -> String {
    let n = bytes.len().min(128);
    bytes[..n]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

/// Shared failure context: case, endpoint, path, byte offset / byte where
/// applicable (else n/a) and the first <=128 input bytes as hex.
fn ctx(
    case: &str,
    browser: bool,
    path: &str,
    offset: Option<usize>,
    byte: Option<u8>,
    input: &[u8],
) -> String {
    let endpoint = if browser { "browser" } else { "native" };
    let offset = offset.map_or_else(|| "n/a".to_string(), |o| o.to_string());
    let byte = byte.map_or_else(|| "n/a".to_string(), |b| format!("0x{b:02x}"));
    format!(
        "case {case} endpoint={endpoint} path={path} offset={offset} byte={byte} hex={}",
        hex_head(input)
    )
}

/// Build a WS upgrade request with an explicit raw path and one raw
/// `Sec-WebSocket-Protocol` value (browsers send it comma-separated).
fn ws_request_raw(path: &str, protocols: Option<&str>) -> Request {
    let mut builder = Request::builder()
        .uri(format!("ws://localhost{path}"))
        .header("Host", "localhost")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", generate_key());
    if let Some(p) = protocols {
        builder = builder.header("Sec-WebSocket-Protocol", p);
    }
    builder.body(()).expect("valid request")
}

/// Drive `accept_*_ws` against the request over an in-memory duplex
/// stream. ONE 30 s watchdog covers the full client+server handshake
/// (client future and server accept task joined on the same deadline;
/// the watchdog cannot preempt a CPU loop that never awaits, only
/// detect it). Returns both outcomes so the typed server-side error is
/// asserted even when the client only sees an HTTP status.
async fn drive(
    case: &str,
    browser: bool,
    path: &'static str,
    req: Request,
    input: &[u8],
    policy: BrowserOriginPolicy,
) -> (Result<Response, Error>, Result<WsStream, WsAcceptError>) {
    let context = ctx(case, browser, path, None, None, input);
    let (server_io, client_io) = duplex(64 * 1024);
    let server = if browser {
        tokio::spawn(async move { accept_browser_ws(server_io, path, &policy).await })
    } else {
        tokio::spawn(async move { accept_native_ws(server_io, path, &policy).await })
    };
    let client = tokio_tungstenite::client_async(req, client_io);
    let joined = tokio::time::timeout(HANDSHAKE_WATCHDOG, async move {
        let (client_out, server_out) =
            tokio::join!(async { client.await.map(|(_, resp)| resp) }, async {
                server.await.expect("server task join")
            },);
        (client_out, server_out)
    })
    .await;
    match joined {
        Err(_) => panic!(
            "watchdog expired (30s) on full client+server handshake: {context}; \
             a CPU loop that never awaits cannot be preempted"
        ),
        Ok(out) => out,
    }
}

/// Path traversal variants against BOTH endpoints must be typed 404
/// rejections on the client AND a typed
/// `WsAcceptError::WrongPath { expected, actual }` on the server task;
/// dot segments and percent-encoded dot segments are never normalized
/// away by the accept path (exact path comparison, `server.rs:134` and
/// `server.rs:222`).
#[tokio::test]
async fn hostile_path_traversal_variants_rejected_404() {
    let policy = BrowserOriginPolicy::empty();
    let native_cases: [&str; 5] = [
        "/shamir/v1/../v1",
        "/shamir/v1/%2e%2e/v1",
        "/shamir//v1",
        "/shamir/v1/x/../v1",
        "/%2e%2e/shamir/v1",
    ];
    for path in native_cases {
        let req = ws_request_raw(path, Some(WS_SUBPROTOCOL));
        let (client, server) = drive(
            "native-traversal",
            false,
            NATIVE_WS_PATH,
            req,
            path.as_bytes(),
            policy.clone(),
        )
        .await;
        match client {
            Err(Error::Http(resp)) => {
                assert_eq!(
                    resp.status(),
                    StatusCode::NOT_FOUND,
                    "{}",
                    ctx(
                        "native-traversal",
                        false,
                        NATIVE_WS_PATH,
                        None,
                        None,
                        path.as_bytes()
                    )
                );
            }
            other => panic!(
                "{}",
                ctx(
                    "native-traversal",
                    false,
                    NATIVE_WS_PATH,
                    None,
                    None,
                    path.as_bytes()
                ) + &format!(": expected client Http error, got {other:?}")
            ),
        }
        match server {
            Err(WsAcceptError::WrongPath { expected, actual }) => {
                assert_eq!(
                    expected,
                    NATIVE_WS_PATH,
                    "{}",
                    ctx(
                        "native-traversal",
                        false,
                        NATIVE_WS_PATH,
                        None,
                        None,
                        path.as_bytes()
                    )
                );
                assert_eq!(
                    actual,
                    path,
                    "{}",
                    ctx(
                        "native-traversal",
                        false,
                        NATIVE_WS_PATH,
                        None,
                        None,
                        path.as_bytes()
                    )
                );
            }
            other => panic!(
                "{}",
                ctx(
                    "native-traversal",
                    false,
                    NATIVE_WS_PATH,
                    None,
                    None,
                    path.as_bytes()
                ) + &format!(": expected server WrongPath, got {other:?}")
            ),
        }
    }
    let browser_cases: [&str; 3] = [
        "/shamir/v1/browser/../browser",
        "/shamir/v1/%2e%2e/browser",
        "/shamir/v1/browser/",
    ];
    for path in browser_cases {
        let req = ws_request_raw(path, Some(WS_SUBPROTOCOL));
        let (client, server) = drive(
            "browser-traversal",
            true,
            BROWSER_WS_PATH,
            req,
            path.as_bytes(),
            policy.clone(),
        )
        .await;
        match client {
            Err(Error::Http(resp)) => {
                assert_eq!(
                    resp.status(),
                    StatusCode::NOT_FOUND,
                    "{}",
                    ctx(
                        "browser-traversal",
                        true,
                        BROWSER_WS_PATH,
                        None,
                        None,
                        path.as_bytes()
                    )
                );
            }
            other => panic!(
                "{}",
                ctx(
                    "browser-traversal",
                    true,
                    BROWSER_WS_PATH,
                    None,
                    None,
                    path.as_bytes()
                ) + &format!(": expected client Http error, got {other:?}")
            ),
        }
        match server {
            Err(WsAcceptError::WrongPath { expected, actual }) => {
                assert_eq!(
                    expected,
                    BROWSER_WS_PATH,
                    "{}",
                    ctx(
                        "browser-traversal",
                        true,
                        BROWSER_WS_PATH,
                        None,
                        None,
                        path.as_bytes()
                    )
                );
                assert_eq!(
                    actual,
                    path,
                    "{}",
                    ctx(
                        "browser-traversal",
                        true,
                        BROWSER_WS_PATH,
                        None,
                        None,
                        path.as_bytes()
                    )
                );
            }
            other => panic!(
                "{}",
                ctx(
                    "browser-traversal",
                    true,
                    BROWSER_WS_PATH,
                    None,
                    None,
                    path.as_bytes()
                ) + &format!(": expected server WrongPath, got {other:?}")
            ),
        }
    }
}

/// A long offer (~4 KB) of comma-separated protocols with whitespace
/// padding and duplicates, containing `shamir-v1`, must still negotiate
/// it (split + trim, `server.rs:46`) and select it in the 101 response.
#[tokio::test]
async fn hostile_long_offer_with_duplicates_still_selects_shamir_v1() {
    let policy = BrowserOriginPolicy::empty();
    let mut parts: Vec<String> = (0..499).map(|i| format!(" proto-{i:04} ")).collect();
    parts.insert(250, WS_SUBPROTOCOL.to_string());
    parts.push(WS_SUBPROTOCOL.to_string());
    let offer = parts.join(",");
    assert!(
        offer.len() > 4000,
        "case long-offer-dup offset=250 byte=n/a hex={}: offer must be long ({} bytes)",
        hex_head(offer.as_bytes()),
        offer.len()
    );
    let req = ws_request_raw(NATIVE_WS_PATH, Some(&offer));
    let (client, server) = drive(
        "long-offer-dup",
        false,
        NATIVE_WS_PATH,
        req,
        offer.as_bytes(),
        policy,
    )
    .await;
    let resp = client.unwrap_or_else(|_| {
        panic!(
            "{}",
            ctx(
                "long-offer-dup",
                false,
                NATIVE_WS_PATH,
                Some(250),
                None,
                offer.as_bytes()
            ) + ": handshake must succeed"
        )
    });
    server.unwrap_or_else(|e| {
        panic!(
            "{}",
            ctx(
                "long-offer-dup",
                false,
                NATIVE_WS_PATH,
                Some(250),
                None,
                offer.as_bytes()
            ) + &format!(": server accept must succeed, got {e:?}")
        )
    });
    assert_eq!(
        resp.status(),
        StatusCode::SWITCHING_PROTOCOLS,
        "{}",
        ctx(
            "long-offer-dup",
            false,
            NATIVE_WS_PATH,
            Some(250),
            None,
            offer.as_bytes()
        )
    );
    let selected = resp
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        selected,
        Some(WS_SUBPROTOCOL),
        "{}",
        ctx(
            "long-offer-dup",
            false,
            NATIVE_WS_PATH,
            Some(250),
            None,
            offer.as_bytes()
        )
    );
}

/// The same long offer shape WITHOUT `shamir-v1` anywhere is a 400
/// refusal: the client sees `Error::Http(400)` and the server task a
/// typed `WsAcceptError::Handshake(Error::Http(400))` (there is no
/// dedicated enum variant for the subprotocol 400, `server.rs:186`);
/// whitespace/duplicate noise must not smuggle a match.
#[tokio::test]
async fn hostile_long_offer_without_shamir_v1_rejected_400() {
    let policy = BrowserOriginPolicy::empty();
    // i == 1 would produce the exact token `shamir-v1`; skip it so every
    // parsed token differs from `WS_SUBPROTOCOL`.
    let parts: Vec<String> = (0..2000)
        .filter(|&i| i != 1)
        .map(|i| format!("\tshamir-v{i} "))
        .collect();
    let offer = parts.join(",");
    let tokens: Vec<&str> = offer.split(',').map(|t| t.trim()).collect();
    assert!(
        tokens.iter().any(|t| t.starts_with("shamir-v")),
        "case long-offer-miss offset=n/a byte=n/a hex={}: fixture must contain the near-miss prefix",
        hex_head(offer.as_bytes())
    );
    assert!(
        tokens.iter().all(|t| *t != WS_SUBPROTOCOL),
        "case long-offer-miss offset=n/a byte=n/a hex={}: fixture must NOT offer shamir-v1 as an exact token",
        hex_head(offer.as_bytes())
    );
    let req = ws_request_raw(NATIVE_WS_PATH, Some(&offer));
    let (client, server) = drive(
        "long-offer-miss",
        false,
        NATIVE_WS_PATH,
        req,
        offer.as_bytes(),
        policy,
    )
    .await;
    let context = ctx(
        "long-offer-miss",
        false,
        NATIVE_WS_PATH,
        None,
        None,
        offer.as_bytes(),
    );
    match client {
        Err(Error::Http(resp)) => {
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{context}");
        }
        other => panic!("{context}: expected client Http error, got {other:?}"),
    }
    match server {
        Err(WsAcceptError::Handshake(Error::Http(resp))) => {
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{context}");
        }
        other => panic!("{context}: expected server Handshake(Http(400)), got {other:?}"),
    }
}

/// Tab/space-padded and duplicated `shamir-v1` entries still negotiate
/// (trim semantics), selecting exactly the mandated subprotocol.
#[tokio::test]
async fn whitespace_padded_duplicate_offer_selects_shamir_v1() {
    let policy = BrowserOriginPolicy::empty();
    let offer = " ,\tshamir-v1\t, x ,shamir-v1, , ";
    let req = ws_request_raw(NATIVE_WS_PATH, Some(offer));
    let (client, server) = drive(
        "ws-dup-offer",
        false,
        NATIVE_WS_PATH,
        req,
        offer.as_bytes(),
        policy,
    )
    .await;
    let context = ctx(
        "ws-dup-offer",
        false,
        NATIVE_WS_PATH,
        None,
        None,
        offer.as_bytes(),
    );
    let resp = client.unwrap_or_else(|_| panic!("{context}: handshake must succeed"));
    server.unwrap_or_else(|e| panic!("{context}: server accept must succeed, got {e:?}"));
    let selected = resp
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok());
    assert_eq!(selected, Some(WS_SUBPROTOCOL), "{context}");
}

/// Drive the handshake and return the client HTTP outcome together with
/// the typed server-side accept error (the only place `WsAcceptError` is
/// observable); ONE 30 s watchdog covers the full client+server
/// handshake via [`drive`].
async fn accept_error(
    case: &str,
    browser: bool,
    req: Request,
    input: &[u8],
    policy: BrowserOriginPolicy,
) -> (Result<Response, Error>, WsAcceptError) {
    let path = if browser {
        BROWSER_WS_PATH
    } else {
        NATIVE_WS_PATH
    };
    let (client, server) = drive(case, browser, path, req, input, policy).await;
    let context = ctx(case, browser, path, None, None, input);
    let err = match server {
        Err(e) => e,
        Ok(_) => panic!("{context}: accept must be refused"),
    };
    (client, err)
}

/// Obs-text (0x80/0xff) Origin byte replacements: `validate_origin`
/// takes `&str`, so these non-UTF-8 mutations can only reach the policy
/// as raw `HeaderValue` bytes over the real upgrade. Every offset of an
/// accepted seed origin, on BOTH endpoints, must end in a typed
/// `WsAcceptError::OriginRejected` on the server task and an HTTP 403
/// on the client, with case + offset + byte + hex (<=128 B) context on
/// every failure.
#[tokio::test]
async fn hostile_obstext_origin_bytes_rejected_typed_on_both_endpoints() {
    let seed = "https://app.example.com";
    for byte_at in 0..seed.len() {
        for r in [0x80u8, 0xffu8] {
            let mut bytes = seed.as_bytes().to_vec();
            bytes[byte_at] = r;
            let value = tokio_tungstenite::tungstenite::http::HeaderValue::from_bytes(&bytes)
                .unwrap_or_else(|_| {
                    panic!(
                        "{}",
                        ctx(
                            "obstext-header",
                            false,
                            NATIVE_WS_PATH,
                            Some(byte_at),
                            Some(r),
                            &bytes
                        ) + ": HeaderValue accepts obs-text"
                    )
                });
            let case = format!("obstext-0x{r:02x}-offset-{byte_at}");
            for browser in [false, true] {
                // Per-endpoint request: native URI even when browser=true
                // would self-inflict a WrongPath instead of the origin
                // check under test.
                let path = if browser {
                    BROWSER_WS_PATH
                } else {
                    NATIVE_WS_PATH
                };
                let mut req = ws_request_raw(path, Some(WS_SUBPROTOCOL));
                {
                    let (mut parts, body) = req.into_parts();
                    parts.headers.insert("Origin", value.clone());
                    req = Request::from_parts(parts, body);
                }
                let (client, err) = accept_error(
                    &case,
                    browser,
                    req,
                    &bytes,
                    BrowserOriginPolicy::allow([seed]),
                )
                .await;
                let context = ctx(&case, browser, path, Some(byte_at), Some(r), &bytes);
                match err {
                    WsAcceptError::OriginRejected(_) => {}
                    other => panic!("{context}: expected OriginRejected, got {other:?}"),
                }
                match client {
                    Err(Error::Http(resp)) => {
                        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{context}");
                    }
                    other => panic!("{context}: expected client Http error, got {other:?}"),
                }
            }
        }
    }
}
