//! Hostile-input properties for the WS upgrade paths: upgrade requests are
//! emitted by the crate's tungstenite client encoder and truncated at every
//! byte boundary; every case asserts a typed accept or a typed refusal.

use shamir_transport_ws::browser::BrowserOriginPolicy;
use shamir_transport_ws::server::{
    accept_browser_ws, accept_native_ws, WsAcceptError, BROWSER_WS_PATH, NATIVE_WS_PATH,
    WS_SUBPROTOCOL,
};
use shamir_transport_ws::OriginRejected;
use tokio::io::{duplex, AsyncWriteExt};
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::http::header::{ORIGIN, SEC_WEBSOCKET_PROTOCOL};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::Error as WsError;

use super::cases::{diag, run_case};
use super::peer::{log_snapshot, Tee, PEER_BUF};

/// Build an upgrade request with tungstenite's real client encoder
/// (`IntoClientRequest` fills key/version/connection/upgrade/host).
fn upgrade_request(path: &str, subprotocol: bool, origin: Option<&str>) -> Request {
    let uri = format!("ws://localhost{path}");
    let mut request = uri.as_str().into_client_request().expect("client request");
    let headers = request.headers_mut();
    if subprotocol {
        headers.insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(WS_SUBPROTOCOL),
        );
    }
    if let Some(origin) = origin {
        headers.insert(
            ORIGIN,
            HeaderValue::from_str(origin).expect("origin header"),
        );
    }
    request
}

/// Capture the real encoder bytes of `request` through the tee during an
/// ACTUAL concurrent client/server exchange (both ends alive, existing
/// watchdog); returns the recorded request bytes.
async fn capture_request_bytes(name: &str, request: Request) -> Vec<u8> {
    let (a, b) = duplex(PEER_BUF);
    let (tee, log) = Tee::new(b);
    let policy = BrowserOriginPolicy::empty();
    let d = diag(name, 0, 0, &[]);
    let (accepted, client) = run_case(d.clone(), async move {
        tokio::join!(accept_native_ws(a, NATIVE_WS_PATH, &policy), async {
            client_async(request, tee).await
        })
    })
    .await;
    let server = accepted.unwrap_or_else(|e| panic!("{d}: capture accept failed: {e:?}"));
    drop(server);
    let (_client_ws, response) =
        client.unwrap_or_else(|e| panic!("{d}: capture handshake failed: {e:?}"));
    assert_eq!(
        response.status(),
        StatusCode::SWITCHING_PROTOCOLS,
        "{d}: capture exchange must complete"
    );
    let bytes = log_snapshot(&log);
    assert!(!bytes.is_empty(), "{d}: encoder produced bytes");
    bytes
}

/// Truncate a real encoded request at `cut` and feed it to the accept path;
/// the server must end in a typed error, never `Ok`.
async fn truncated_accept(cut: usize, request_bytes: &[u8]) -> Result<(), WsAcceptError> {
    let (a, mut b) = duplex(PEER_BUF);
    b.write_all(&request_bytes[..cut])
        .await
        .expect("prefix write");
    b.shutdown().await.expect("prefix eof");
    let policy = BrowserOriginPolicy::empty();
    accept_native_ws(a, NATIVE_WS_PATH, &policy)
        .await
        .map(|_| ())
}

/// The native endpoint accepts a real tungstenite upgrade request, echoes
/// the mandatory subprotocol, and the recorded request bytes are canonical.
#[tokio::test]
async fn native_upgrade_accepts_and_echoes_subprotocol() {
    let request = upgrade_request(NATIVE_WS_PATH, true, None);
    let d = diag("hs-native-ok", 0, 0, &[]);
    let (a, b) = duplex(PEER_BUF);
    let (tee, log) = Tee::new(b);
    let policy = BrowserOriginPolicy::empty();

    let (accepted, client) = run_case(d.clone(), async move {
        tokio::join!(accept_native_ws(a, NATIVE_WS_PATH, &policy), async {
            client_async(request, tee).await
        })
    })
    .await;
    let server = accepted.unwrap_or_else(|e| panic!("{d}: native upgrade refused: {e:?}"));
    drop(server);
    let (_client_ws, response) =
        client.unwrap_or_else(|e| panic!("{d}: client handshake failed: {e:?}"));
    assert_eq!(
        response.status(),
        StatusCode::SWITCHING_PROTOCOLS,
        "{d}: upgrade must switch protocols"
    );
    assert_eq!(
        response
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .and_then(|v| v.to_str().ok()),
        Some(WS_SUBPROTOCOL),
        "{d}: subprotocol must be echoed"
    );
    let recorded = log_snapshot(&log);
    let head: Vec<u8> = recorded.iter().take(4).copied().collect();
    assert_eq!(&head[..], b"GET ", "{d}: request head");
    let text = String::from_utf8_lossy(&recorded);
    assert!(
        text.contains(NATIVE_WS_PATH) && text.contains("Sec-WebSocket-Key"),
        "{d}: recorded request must be the encoder output with key header"
    );
}

/// A real request for the wrong path is refused with the typed
/// `WrongPath` carrying both paths.
#[tokio::test]
async fn native_upgrade_wrong_path_is_typed() {
    let request = upgrade_request("/shamir/v9", true, None);
    let d = diag("hs-native-wrong-path", 0, 0, &[]);
    let (a, b) = duplex(PEER_BUF);
    let policy = BrowserOriginPolicy::empty();
    let (accepted, client) = run_case(d.clone(), async move {
        tokio::join!(accept_native_ws(a, NATIVE_WS_PATH, &policy), async {
            client_async(request, b).await
        })
    })
    .await;
    let actual = "/shamir/v9";
    assert!(
        matches!(&accepted, Err(WsAcceptError::WrongPath { expected, actual: got })
            if expected == NATIVE_WS_PATH && got == actual),
        "{d}: expected WrongPath, got {:?}",
        accepted
    );
    assert!(
        client.is_err(),
        "{d}: refused handshake fails on the client too"
    );
}

/// A real request without the mandatory subprotocol is refused with a
/// 400-typed handshake error.
#[tokio::test]
async fn native_upgrade_missing_subprotocol_is_refused() {
    let request = upgrade_request(NATIVE_WS_PATH, false, None);
    let d = diag("hs-native-no-subproto", 0, 0, &[]);
    let (a, b) = duplex(PEER_BUF);
    let policy = BrowserOriginPolicy::empty();
    let (accepted, client) = run_case(d.clone(), async move {
        tokio::join!(accept_native_ws(a, NATIVE_WS_PATH, &policy), async {
            client_async(request, b).await
        })
    })
    .await;
    assert!(
        matches!(
            &accepted,
            Err(WsAcceptError::Handshake(
                WsError::Http(ref response)
            )) if response.status() == StatusCode::BAD_REQUEST
        ),
        "{d}: expected 400 handshake refusal, got {:?}",
        accepted
    );
    assert!(client.is_err(), "{d}: client handshake must fail too");
}

/// The browser endpoint refuses a request without Origin with the typed
/// `OriginRejected::Missing` (spec §9).
#[tokio::test]
async fn browser_upgrade_missing_origin_is_typed() {
    let request = upgrade_request(BROWSER_WS_PATH, true, None);
    let d = diag("hs-browser-no-origin", 0, 0, &[]);
    let (a, b) = duplex(PEER_BUF);
    let policy = BrowserOriginPolicy::empty();
    let (accepted, client) = run_case(d.clone(), async move {
        tokio::join!(accept_browser_ws(a, BROWSER_WS_PATH, &policy), async {
            client_async(request, b).await
        })
    })
    .await;
    assert!(
        matches!(
            &accepted,
            Err(WsAcceptError::OriginRejected(OriginRejected::Missing))
        ),
        "{d}: expected OriginRejected::Missing, got {:?}",
        accepted
    );
    assert!(client.is_err(), "{d}: client handshake must fail too");
}

/// The browser endpoint refuses a disallowed Origin with the typed
/// `OriginRejected::NotAllowed`.
#[tokio::test]
async fn browser_upgrade_bad_origin_is_typed() {
    let request = upgrade_request(BROWSER_WS_PATH, true, Some("https://evil.example"));
    let d = diag("hs-browser-bad-origin", 0, 0, &[]);
    let (a, b) = duplex(PEER_BUF);
    let policy = BrowserOriginPolicy::allow(["https://good.example"]);
    let (accepted, client) = run_case(d.clone(), async move {
        tokio::join!(accept_browser_ws(a, BROWSER_WS_PATH, &policy), async {
            client_async(request, b).await
        })
    })
    .await;
    assert!(
        matches!(
            &accepted,
            Err(WsAcceptError::OriginRejected(OriginRejected::NotAllowed(_)))
        ),
        "{d}: expected OriginRejected::NotAllowed, got {:?}",
        accepted
    );
    assert!(client.is_err(), "{d}: client handshake must fail too");
}

/// A real encoded upgrade request truncated at EVERY byte boundary ends in
/// a typed error under the watchdog — never `Ok`, never a hang. The bytes
/// are captured from an actual concurrent client/server exchange.
#[tokio::test]
async fn truncated_upgrade_at_every_byte_boundary_is_typed() {
    let request = upgrade_request(NATIVE_WS_PATH, true, None);
    let request_bytes = capture_request_bytes("hs-capture", request).await;

    for cut in 0..request_bytes.len() {
        let prefix = request_bytes[..cut].to_vec();
        let bytes: &[u8] = &prefix;
        let d = diag("hs-truncation", cut, request_bytes[cut], bytes);
        let result = run_case(d.clone(), async move { truncated_accept(cut, bytes).await }).await;
        assert!(
            result.is_err(),
            "{d}: truncated upgrade must be a typed refusal, got {result:?}"
        );
    }
}
