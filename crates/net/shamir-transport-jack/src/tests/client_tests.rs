//! What the real client of the SDK sees: calls, typed refusals, JSON-RPC answers and deadlines.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mcp_jack::client::{
    ClientEra, ClientError, HttpRequest, HttpResponse, Transport, TransportError,
};
use mcp_jack::encryption::Encryption;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use super::integration_support::*;
use super::loopback_transport::LoopbackHttpTransport;
use crate::{
    JackAuthenticationRefusal, JackDispatchError, JackEncryption, JackServerEvent, JackTimeoutPhase,
};

fn recording() -> (
    Arc<StatusRecordingTransport>,
    Arc<std::sync::Mutex<Vec<u16>>>,
) {
    let statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
    (
        Arc::new(StatusRecordingTransport {
            statuses: Arc::clone(&statuses),
        }),
        statuses,
    )
}

#[tokio::test]
async fn successful_call_preserves_large_integer() {
    let server = start_default([31; 32], JackEncryption::Required).await;
    let client = make_own_client(&server, Encryption::Required).await;
    let result = call_tool(client, "request", Some("{\"n\":9007199254740993}"))
        .await
        .unwrap();
    assert_eq!(result, serde_json::json!({"n": 9007199254740993u64}));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn foreign_and_wrong_audience_keep_raw_status_and_observer_reasons() {
    let server = start_default([34; 32], JackEncryption::Optional).await;
    let (transport, statuses) = recording();
    let foreign = make_client_with_transport(
        &server,
        Arc::new(mcp_jack::client::InMemorySigner::from_seed(&[35; 32]).unwrap()),
        AUDIENCE,
        Encryption::Off,
        transport,
    )
    .await;
    let _ = call_tool(foreign, "request", Some("{}")).await.unwrap_err();
    assert_eq!(statuses.lock().unwrap().last(), Some(&401));
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::UnknownKey,
        ))
        .await;

    let (transport, statuses) = recording();
    let wrong = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        "https://wrong.test/mcp",
        Encryption::Off,
        transport,
    )
    .await;
    let _ = call_tool(wrong, "request", Some("{}")).await.unwrap_err();
    assert_eq!(statuses.lock().unwrap().last(), Some(&401));
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Signature,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn replay_and_capacity_preserve_raw_statuses() {
    let server = start_default([36; 32], JackEncryption::Optional).await;
    let (transport, statuses) = recording();
    let replay_client = make_client_with_transport_and_nonce(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
        transport,
        Arc::new(|| Ok(vec![0x61; 16])),
    )
    .await;
    call_tool(Arc::clone(&replay_client), "request", Some("{}"))
        .await
        .unwrap();
    let replay_error = call_tool(replay_client, "request", Some("{}"))
        .await
        .unwrap_err();
    assert!(matches!(
        replay_error,
        ClientError::Unauthenticated(ref error) if error.status == 401
    ));
    assert_eq!(*statuses.lock().unwrap(), vec![200, 401]);
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Replay,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;

    let mut limits = required_limits();
    limits.max_nonces_total = 1;
    let server = start_server([47; 32], limits, JackEncryption::Optional, None, None).await;
    let counter = Arc::new(AtomicUsize::new(0));
    let nonce = Arc::clone(&counter);
    let (transport, statuses) = recording();
    let client = make_client_with_transport_and_nonce(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
        transport,
        Arc::new(move || Ok(vec![nonce.fetch_add(1, Ordering::SeqCst) as u8; 16])),
    )
    .await;
    call_tool(Arc::clone(&client), "request", Some("{}"))
        .await
        .unwrap();
    let capacity_error = call_tool(client, "request", Some("{}")).await.unwrap_err();
    assert!(matches!(
        capacity_error,
        ClientError::Protocol(ref error)
            if error.code == "missing_auth" && error.http_status == 0
    ));
    assert_eq!(statuses.lock().unwrap().last(), Some(&503));
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Unavailable,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn plaintext_required_encryption_refusal_is_403() {
    let server = start_default([38; 32], JackEncryption::Required).await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
        transport,
    )
    .await;
    let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Http(ref http)
            if http.status == 403 && http.code == "encryption_required"),
        "{error}"
    );
    assert_eq!(statuses.lock().unwrap().last(), Some(&403));
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::EncryptionRequired,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn reply_limit_is_a_signed_error_of_an_executed_request() {
    let mut limits = required_limits();
    limits.max_response_bytes = 1024;
    let response = format!("{{\"data\":\"{}\"}}", "b".repeat(1024)).into_bytes();
    for (index, encryption, client_encryption) in [
        (0, JackEncryption::Optional, Encryption::Off),
        (1, JackEncryption::Optional, Encryption::Required),
    ] {
        let server = start_server(
            [40 + index; 32],
            limits,
            encryption,
            Some(response.clone()),
            None,
        )
        .await;
        let (transport, statuses) = recording();
        let client = make_client_with_transport(
            &server,
            Arc::clone(&server.signer),
            AUDIENCE,
            client_encryption,
            transport,
        )
        .await;
        let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
        assert!(
            matches!(error, ClientError::Rpc(ref rpc)
                if rpc.code == -32603
                    && rpc.message == "Reply limit exceeded; request was executed"),
            "unexpected reply-limit error: {error}"
        );
        assert_eq!(statuses.lock().unwrap().last(), Some(&200));
        server.wait_for_event(JackServerEvent::ReplyLimit).await;
        assert_eq!(server.calls.load(Ordering::SeqCst), 1);
        server.stop().await;
    }
}

#[tokio::test]
async fn gate_head_body_deadlines_are_observed() {
    let server = start_server_options(
        [41; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Control {
            admit: false,
            ..Control::default()
        },
    )
    .await;
    let client = make_own_client(&server, Encryption::Off).await;
    let _ = call_tool(client, "request", Some("{}")).await.unwrap_err();
    server.wait_for_event(JackServerEvent::GateRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;

    let mut limits = required_limits();
    limits.head_timeout = Duration::from_millis(80);
    let server = start_server([42; 32], limits, JackEncryption::Optional, None, None).await;
    let mut socket = TcpStream::connect(server.addr).await.unwrap();
    wait_for_notify(&server.attempted).await;
    socket
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    let _ = tokio::time::timeout(PATIENCE, socket.read_to_end(&mut response))
        .await
        .unwrap();
    assert!(response.is_empty(), "{response:?}");
    server
        .wait_for_event(JackServerEvent::Timeout(JackTimeoutPhase::Head))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;

    let mut limits = required_limits();
    limits.body_timeout = Duration::from_millis(80);
    let server = start_server([45; 32], limits, JackEncryption::Optional, None, None).await;
    let mut socket = TcpStream::connect(server.addr).await.unwrap();
    wait_for_notify(&server.attempted).await;
    socket
        .write_all(
            (request_head(
                "POST",
                &format!("{}Content-Length: 100\r\n", unproven_auth(&*server.signer)),
            ) + "{")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(PATIENCE, socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with(b"HTTP/1.1 408"), "{response:?}");
    server
        .wait_for_event(JackServerEvent::Timeout(JackTimeoutPhase::Body))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn verification_capacity_is_503_and_refuses_second_dispatch() {
    let mut limits = required_limits();
    limits.max_requests = 1;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [43; 32],
        limits,
        JackEncryption::Optional,
        None,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            ..Control::default()
        },
    )
    .await;
    let counter = Arc::new(AtomicUsize::new(0));
    let nonce = Arc::clone(&counter);
    let (transport, statuses) = recording();
    let client = make_client_with_transport_and_nonce(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
        transport,
        Arc::new(move || Ok(vec![nonce.fetch_add(1, Ordering::SeqCst) as u8; 16])),
    )
    .await;
    let first_client = Arc::clone(&client);
    let first =
        tokio::task::spawn_blocking(move || first_client.call_tool_raw_str("request", Some("{}")));
    wait_for_notify(&entered).await;
    let _ = call_tool(client, "request", Some("{}")).await.unwrap_err();
    assert_eq!(statuses.lock().unwrap().last(), Some(&503));
    server.wait_for_event(JackServerEvent::RequestLimit).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    release.notify_one();
    assert_eq!(first.await.unwrap().unwrap(), serde_json::json!({}));
    server.stop().await;
}

#[tokio::test]
async fn protocol_version_unknown_method_and_notifications_are_supported() {
    let server = start_default([44; 32], JackEncryption::Optional).await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
        transport,
    )
    .await;
    assert_eq!(
        call_rpc(Arc::clone(&client), "initialize", None)
            .await
            .unwrap()["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        call_rpc(Arc::clone(&client), "ping", None).await.unwrap(),
        serde_json::json!({})
    );
    let tools = call_rpc(Arc::clone(&client), "tools/list", None)
        .await
        .unwrap();
    assert_eq!(tools["tools"].as_array().unwrap().len(), 1);
    assert_eq!(tools["tools"][0]["name"], "request");
    let error = call_rpc(Arc::clone(&client), "made/up", None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("-32601"), "{error}");
    assert_eq!(statuses.lock().unwrap().last(), Some(&200));

    let notification = signed_post(
        &server,
        &[],
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    assert_eq!(notification.status, 202);
    assert!(notification.body.is_empty());
    // Three served calls came before it, and each connection reports once.
    server.wait_for_events(JackServerEvent::Served, 4).await;
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn admin_status_and_nonadmin_whoami_are_preserved() {
    let server = start_default([48; 32], JackEncryption::Optional).await;
    let admin_statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
    let admin_transport = Arc::new(StatusRecordingTransport {
        statuses: Arc::clone(&admin_statuses),
    });
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
        admin_transport,
    )
    .await;
    let whoami = tokio::task::spawn_blocking({
        let client = Arc::clone(&client);
        move || client.whoami()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(whoami.name, "alice");
    assert!(!whoami.admin);
    let error = call_tool(client, "jack.admin.user.list", None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ClientError::Http(ref http)
            if http.status == 403 && http.code == "operation_denied"),
        "{error}"
    );
    assert_eq!(admin_statuses.lock().unwrap().last(), Some(&403));
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn signed_dispatch_timeout_returns_rpc_unknown_outcome() {
    let mut limits = required_limits();
    limits.dispatch_timeout = Duration::from_millis(80);
    let server = start_server_options(
        [49; 32],
        limits,
        JackEncryption::Required,
        None,
        Control {
            // Never notified, so no stall of the runner can let the call come to its end.
            release: Some(Arc::new(Notify::new())),
            ..Control::default()
        },
    )
    .await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Required,
        transport,
    )
    .await;
    let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Rpc(ref rpc) if rpc.code == -32603 && rpc.message.contains("outcome unknown"))
    );
    assert_eq!(statuses.lock().unwrap().last(), Some(&200));
    server
        .wait_for_event(JackServerEvent::Timeout(JackTimeoutPhase::Dispatch))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn in_flight_success_survives_shutdown_drain() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [50; 32],
        required_limits(),
        JackEncryption::Required,
        None,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            ..Control::default()
        },
    )
    .await;
    let client = make_own_client(&server, Encryption::Required).await;
    let request =
        tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some("{}")));
    wait_for_notify(&entered).await;
    server.shutdown.cancel();
    release.notify_one();
    assert_eq!(request.await.unwrap().unwrap(), serde_json::json!({}));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.task.await.unwrap().unwrap();
}

/// Records the wire status and, of plain requests, the JSON-RPC method.
#[derive(Default)]
struct MethodRecordingTransport {
    exchanges: std::sync::Mutex<Vec<(String, u16)>>,
}

impl Transport for MethodRecordingTransport {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let method = serde_json::from_slice::<serde_json::Value>(&request.body)
            .ok()
            .and_then(|body| body["method"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "encrypted".to_owned());
        let response = LoopbackHttpTransport.round_trip(request)?;
        self.exchanges
            .lock()
            .unwrap()
            .push((method, response.status));
        Ok(response)
    }
}

/// `ClientEra::Auto` probes with a newer protocol and then runs the handshake of the SDK, which
/// accepts only the versions the SDK implements.
#[tokio::test]
async fn the_handshake_of_the_sdk_agrees_on_a_version() {
    let plain: &[(&str, u16)] = &[
        ("server/discover", 400),
        ("initialize", 200),
        ("notifications/initialized", 202),
        ("tools/call", 200),
        ("tools/call", 200),
    ];
    let encrypted: &[(&str, u16)] = &[
        // The opening of the session.
        ("tools/call", 200),
        ("encrypted", 400),
        ("encrypted", 200),
        ("encrypted", 202),
        ("encrypted", 200),
        ("encrypted", 200),
    ];
    for (mode, client_mode, expected) in [
        (JackEncryption::Optional, Encryption::Off, plain),
        (JackEncryption::Required, Encryption::Required, encrypted),
    ] {
        let server = start_server([70; 32], required_limits(), mode, None, None).await;
        let transport = Arc::new(MethodRecordingTransport::default());
        let client = make_client_of_era(
            &server,
            Arc::clone(&server.signer),
            AUDIENCE,
            client_mode,
            Arc::clone(&transport) as Arc<dyn Transport>,
            ClientEra::Auto,
        )
        .await;
        for _ in 0..2 {
            assert_eq!(
                call_tool(Arc::clone(&client), "request", Some("{\"n\":1}"))
                    .await
                    .unwrap(),
                serde_json::json!({"n": 1})
            );
        }
        let exchanges = transport.exchanges.lock().unwrap().clone();
        let exchanges: Vec<_> = exchanges
            .iter()
            .map(|(method, status)| (method.as_str(), *status))
            .collect();
        assert_eq!(exchanges, expected);
        assert_eq!(server.calls.load(Ordering::SeqCst), 2);
        server.stop().await;
    }
}

async fn start_plain_server() -> TestServer {
    start_default([71; 32], JackEncryption::Optional).await
}

fn json_body(response: &HttpResponse) -> serde_json::Value {
    serde_json::from_slice(&response.body).unwrap()
}

#[tokio::test]
async fn initialize_answers_the_asked_version_or_the_newest() {
    let server = start_plain_server().await;
    let client = make_own_client(&server, Encryption::Off).await;
    for (asked, answered) in [
        (Some("2025-11-25"), "2025-11-25"),
        (Some("2025-06-18"), "2025-06-18"),
        // It has no `structuredContent`.
        (Some("2025-03-26"), "2025-11-25"),
        (Some("2099-01-01"), "2025-11-25"),
        (None, "2025-11-25"),
    ] {
        let params = asked.map(|version| serde_json::json!({"protocolVersion": version}));
        let result = call_rpc(Arc::clone(&client), "initialize", params)
            .await
            .unwrap();
        assert_eq!(result["protocolVersion"], answered, "asked {asked:?}");
    }
    server.stop().await;
}

#[tokio::test]
async fn a_call_in_an_unsupported_protocol_version_is_not_run() {
    let server = start_plain_server().await;
    let call = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"request","arguments":{}}}"#;
    let refused = signed_post(&server, &[("MCP-Protocol-Version", "2025-03-26")], call).await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        json_body(&refused),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "error": {
                "code": -32022,
                "message": "Unsupported protocol version",
                "data": {"supported": ["2025-11-25", "2025-06-18"]}
            }
        })
    );
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    for version in ["2025-11-25", "2025-06-18"] {
        let served = signed_post(&server, &[("MCP-Protocol-Version", version)], call).await;
        assert_eq!(served.status, 200, "{version}");
        assert_eq!(
            json_body(&served)["result"]["structuredContent"],
            serde_json::json!({}),
            "{version}"
        );
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
    server.stop().await;
}

/// 202 says "accepted", so a call that gets it without being run is lost silently.
#[tokio::test]
async fn only_notifications_are_accepted_without_an_id() {
    let server = start_plain_server().await;
    for (count, body) in [
        r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"request","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"tools/call","params":{"name":"request","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","method":"ping"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let refused = signed_post(&server, &[], body).await;
        assert_eq!(refused.status, 200, "{body}");
        assert_eq!(
            json_body(&refused),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32600, "message": "Invalid Request"}
            }),
            "{body}"
        );
        server
            .wait_for_events(JackServerEvent::RequestRefused, count + 1)
            .await;
    }
    for (count, body) in [
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"notifications/initialized"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let accepted = signed_post(&server, &[], body).await;
        assert_eq!(accepted.status, 202, "{body}");
        assert!(accepted.body.is_empty(), "{body}");
        server
            .wait_for_events(JackServerEvent::Served, count + 1)
            .await;
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn a_body_that_is_no_json_rpc_object_is_a_signed_400() {
    let server = start_plain_server().await;
    let refused = signed_post(&server, &[], "[]").await;
    assert_eq!(refused.status, 400);
    assert_eq!(json_body(&refused)["error"]["code"], "invalid_request");
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

/// 128 bytes of JSON text are the longest id whose fixed replies fit the smallest reply limit.
#[tokio::test]
async fn request_ids_are_echoed_up_to_128_bytes() {
    let mut limits = required_limits();
    limits.max_response_bytes = 1024;
    let server = start_server([72; 32], limits, JackEncryption::Optional, None, None).await;
    let call = |id_bytes: usize, method: &str| {
        // The quotes are part of the id.
        let id = "i".repeat(id_bytes - 2);
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":"{id}","method":"{method}","params":{{"name":"request","arguments":{{}}}}}}"#
        );
        (id, body)
    };
    for method in ["tools/call", "initialize", "tools/list"] {
        let (id, body) = call(128, method);
        let served = signed_post(&server, &[], body).await;
        assert_eq!(served.status, 200, "{method}");
        let reply = json_body(&served);
        assert_eq!(reply["id"], id, "{method}");
        assert!(reply["result"].is_object(), "{method}: {reply}");
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);

    let (_, body) = call(129, "tools/call");
    let refused = signed_post(&server, &[], body).await;
    assert_eq!(refused.status, 200);
    assert_eq!(
        json_body(&refused),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {"code": -32600, "message": "Request id is too long"}
        })
    );
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn calls_that_name_no_request_are_invalid_params() {
    let server = start_plain_server().await;
    for (count, (params, message)) in [
        (r#"{"name":"other","arguments":{}}"#, "Unknown tool"),
        (r#"{"name":"request"}"#, "Missing arguments"),
        (
            r#"{"name":"request","arguments":[1]}"#,
            "Arguments must be an object",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{params}}}"#);
        let refused = signed_post(&server, &[], body).await;
        assert_eq!(refused.status, 200, "{params}");
        assert_eq!(
            json_body(&refused)["error"],
            serde_json::json!({"code": -32602, "message": message}),
            "{params}"
        );
        server
            .wait_for_events(JackServerEvent::RequestRefused, count + 1)
            .await;
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

/// `structuredContent` must be an object, and the caller must learn that the request ran.
#[tokio::test]
async fn a_reply_that_is_no_json_object_says_that_the_request_ran() {
    for reply in [
        b"[]".as_slice(),
        b"7",
        b"null",
        b"{\"a\":",
        b"{\"a\":\"\xff\"}",
        b"",
    ] {
        let server = start_server(
            [73; 32],
            required_limits(),
            JackEncryption::Required,
            Some(reply.to_vec()),
            None,
        )
        .await;
        let client = make_own_client(&server, Encryption::Required).await;
        let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
        assert!(
            matches!(error, ClientError::Rpc(ref rpc) if rpc.code == -32603
                && rpc.message == "Invalid dispatcher reply; request was executed"),
            "{reply:?}: {error}"
        );
        server
            .wait_for_event(JackServerEvent::InvalidDispatcherReply)
            .await;
        assert_eq!(server.calls.load(Ordering::SeqCst), 1);
        server.stop().await;
    }
}

#[tokio::test]
async fn a_failed_dispatch_says_whether_the_request_may_have_run() {
    for (failure, event) in [
        (JackDispatchError::Internal, JackServerEvent::DispatchFailed),
        (
            JackDispatchError::Forbidden,
            JackServerEvent::RequestRefused,
        ),
    ] {
        let server = start_server_options(
            [74; 32],
            required_limits(),
            JackEncryption::Required,
            None,
            Control {
                failure: Some(failure),
                ..Control::default()
            },
        )
        .await;
        let client = make_own_client(&server, Encryption::Required).await;
        let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
        let told = match (failure, &error) {
            (JackDispatchError::Internal, ClientError::Rpc(rpc)) => {
                rpc.code == -32603 && rpc.message == "Request failed; outcome unknown"
            }
            (JackDispatchError::Forbidden, ClientError::Tool(tool)) => {
                tool.message == "operation is not permitted"
            }
            _ => false,
        };
        assert!(told, "{failure:?}: {error}");
        server.wait_for_event(event).await;
        assert_eq!(server.calls.load(Ordering::SeqCst), 1);
        server.stop().await;
    }
}

#[tokio::test]
async fn one_key_leaves_dispatch_slots_to_the_others() {
    let mut limits = required_limits();
    limits.max_requests_per_key = Some(1);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [75; 32],
        limits,
        JackEncryption::Required,
        None,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            ..Control::default()
        },
    )
    .await;
    let alice = make_own_client(&server, Encryption::Required).await;
    let bob = make_client(&server, bob(), AUDIENCE, Encryption::Required).await;
    let first = tokio::spawn(call_tool(Arc::clone(&alice), "request", Some("{}")));
    wait_for_notify(&entered).await;

    let error = call_tool(Arc::clone(&alice), "request", Some("{}"))
        .await
        .unwrap_err();
    assert!(
        matches!(error, ClientError::Rpc(ref rpc) if rpc.code == -32000
            && rpc.message
                == "Too many requests of this key in progress; request was not executed"),
        "{error}"
    );
    server
        .wait_for_event(JackServerEvent::KeyRequestLimit)
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);

    let other = tokio::spawn(call_tool(bob, "request", Some("{}")));
    wait_for_notify(&entered).await;
    release.notify_waiters();
    first.await.unwrap().unwrap();
    other.await.unwrap().unwrap();
    // The slot is free again.
    release.notify_one();
    call_tool(alice, "request", Some("{}")).await.unwrap();
    assert_eq!(server.calls.load(Ordering::SeqCst), 3);
    server.stop().await;
}

#[tokio::test]
async fn session_limits_are_those_of_the_configuration() {
    let mut limits = required_limits();
    limits.max_sessions_per_user = 1;
    limits.max_sessions_total = 1;
    let server = start_server([76; 32], limits, JackEncryption::Required, None, None).await;
    let first = make_own_client(&server, Encryption::Required).await;
    call_tool(first, "request", Some("{}")).await.unwrap();
    // The second session of one user ends the first.
    let second = make_own_client(&server, Encryption::Required).await;
    call_tool(second, "request", Some("{}")).await.unwrap();
    // One of another user is over the total.
    let bob = make_client(&server, bob(), AUDIENCE, Encryption::Required).await;
    let error = call_tool(bob, "request", Some("{}")).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Protocol(ref protocol)
            if protocol.code == "session_limit_exceeded" && protocol.http_status == 429),
        "{error}"
    );
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::SessionLimit,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
    server.stop().await;
}

/// Keeps the last body it has sent.
#[derive(Default)]
struct CapturingTransport {
    body: std::sync::Mutex<Vec<u8>>,
}

impl Transport for CapturingTransport {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.body.lock().unwrap().clone_from(&request.body);
        LoopbackHttpTransport.round_trip(request)
    }
}

#[tokio::test]
async fn refused_envelopes_and_openings_are_signed_400_answers() {
    let server = start_default([77; 32], JackEncryption::Required).await;
    let transport = Arc::new(CapturingTransport::default());
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Required,
        Arc::clone(&transport) as Arc<dyn Transport>,
    )
    .await;
    call_tool(client, "request", Some("{}")).await.unwrap();

    // An envelope of a live session, changed and signed again by the owner of the key.
    let mut envelope = transport.body.lock().unwrap().clone();
    *envelope.last_mut().unwrap() ^= 1;
    let refused = signed_post(&server, &[], envelope).await;
    assert_eq!(refused.status, 400);
    assert_eq!(json_body(&refused)["error"]["code"], "decryption_failed");
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Decryption,
        ))
        .await;

    let opening = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"jack.session.open","arguments":{}}}"#;
    let refused = signed_post(&server, &[], opening).await;
    assert_eq!(refused.status, 400);
    assert_eq!(json_body(&refused)["error"]["code"], "invalid_params");
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}
