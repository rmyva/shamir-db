use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mcp_jack::client::{HttpRequest, SigningTransport, Transport, TransportError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use super::integration_support::*;
use super::loopback_transport::LoopbackHttpTransport;
use crate::{JackAuthenticationRefusal, JackEncryption, JackServerEvent, JackTimeoutPhase};

const AUDIENCE: &str = "https://jack.test/mcp";
const NOTIFICATION: &[u8] = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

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
    let server = start_server(
        [31; 32],
        required_limits(),
        JackEncryption::Required,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let client = make_client(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Required,
    )
    .await;
    let result = call_tool(client, "request", Some("{\"n\":9007199254740993}"))
        .await
        .unwrap();
    assert_eq!(result, serde_json::json!({"n": 9007199254740993u64}));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn foreign_and_wrong_audience_keep_raw_status_and_observer_reasons() {
    let server = start_server(
        [34; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let (transport, statuses) = recording();
    let foreign = make_client_with_transport(
        &server,
        Arc::new(mcp_jack::client::InMemorySigner::from_seed(&[35; 32]).unwrap()),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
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
        mcp_jack::encryption::Encryption::Off,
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
async fn replay_capacity_and_prestart_preserve_raw_statuses() {
    let server = start_server(
        [36; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let (transport, statuses) = recording();
    let replay_client = make_client_with_transport_and_nonce(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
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
        mcp_jack::client::ClientError::Unauthenticated(ref error) if error.status == 401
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
    let server = start_server(
        [47; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let counter = Arc::new(AtomicUsize::new(0));
    let nonce = Arc::clone(&counter);
    let (transport, statuses) = recording();
    let client = make_client_with_transport_and_nonce(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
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
        mcp_jack::client::ClientError::Protocol(ref error)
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

    let server = start_server(
        [37; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let before_start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 2;
    let (transport, statuses) = recording();
    let old =
        make_client_with_clock_transport(&server, Arc::new(move || before_start), transport).await;
    let prestart_error = call_tool(old, "request", Some("{}")).await.unwrap_err();
    assert!(matches!(
        prestart_error,
        mcp_jack::client::ClientError::Protocol(ref error)
            if error.code == "missing_auth" && error.http_status == 0
    ));
    assert_eq!(statuses.lock().unwrap().last(), Some(&503));
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Unavailable,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn plaintext_required_encryption_refusal_is_403() {
    let server = start_server(
        [38; 32],
        required_limits(),
        JackEncryption::Required,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
        transport,
    )
    .await;
    let _ = call_tool(client, "request", Some("{}")).await.unwrap_err();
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
async fn body_reply_limits_preserve_raw_status_and_dispatch_count() {
    let mut limits = required_limits();
    limits.max_body_bytes = 256;
    let server = start_server(
        [39; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
        transport,
    )
    .await;
    let body = format!("{{\"data\":\"{}\"}}", "a".repeat(1024));
    let _ = tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some(&body)))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(statuses.lock().unwrap().last(), Some(&413));
    server.wait_for_event(JackServerEvent::BodyLimit).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;

    let mut limits = required_limits();
    limits.max_response_bytes = 1024;
    let response = format!("{{\"data\":\"{}\"}}", "b".repeat(1024)).into_bytes();
    for (index, encryption, client_encryption) in [
        (
            0,
            JackEncryption::Optional,
            mcp_jack::encryption::Encryption::Off,
        ),
        (
            1,
            JackEncryption::Optional,
            mcp_jack::encryption::Encryption::Required,
        ),
    ] {
        let server = start_server(
            [40 + index; 32],
            limits,
            encryption,
            Some(response.clone()),
            Duration::ZERO,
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
            matches!(error, mcp_jack::client::ClientError::Rpc(ref rpc)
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

struct HeadLimitRecordingTransport {
    statuses: Arc<std::sync::Mutex<Vec<u16>>>,
}

impl Transport for HeadLimitRecordingTransport {
    fn round_trip(
        &self,
        mut request: HttpRequest,
    ) -> Result<mcp_jack::client::HttpResponse, TransportError> {
        request
            .headers
            .push(("X-Oversized".to_owned(), "h".repeat(9 * 1024)));
        let response = LoopbackHttpTransport.round_trip(request)?;
        self.statuses.lock().unwrap().push(response.status);
        Ok(response)
    }
}

#[tokio::test]
async fn oversized_http_head_reports_head_limit_without_dispatch() {
    let mut limits = required_limits();
    limits.max_head_bytes = 8 * 1024;
    let server = start_server(
        [52; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
        Arc::new(HeadLimitRecordingTransport {
            statuses: Arc::clone(&statuses),
        }),
    )
    .await;
    let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
    assert!(matches!(
        error,
        mcp_jack::client::ClientError::Protocol(ref protocol)
            if protocol.code == "missing_auth" && protocol.http_status == 0
    ));
    assert_eq!(statuses.lock().unwrap().last(), Some(&431));
    server.wait_for_event(JackServerEvent::HeadLimit).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn gate_head_body_deadlines_are_observed() {
    let server = start_server_options(
        [41; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        Control {
            entered: None,
            release: None,
            admit: false,
        },
    )
    .await;
    let client = make_client(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
    )
    .await;
    let _ = call_tool(client, "request", Some("{}")).await.unwrap_err();
    server.wait_for_event(JackServerEvent::GateRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;

    let mut limits = required_limits();
    limits.head_timeout = Duration::from_millis(80);
    let server = start_server(
        [42; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let mut socket = TcpStream::connect(server.addr).await.unwrap();
    wait_for_notify(&server.attempted).await;
    socket
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut response))
        .await
        .unwrap();
    server
        .wait_for_event(JackServerEvent::Timeout(JackTimeoutPhase::Head))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;

    let mut limits = required_limits();
    limits.body_timeout = Duration::from_millis(80);
    let server = start_server(
        [45; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let mut socket = TcpStream::connect(server.addr).await.unwrap();
    wait_for_notify(&server.attempted).await;
    socket
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\n{")
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut response))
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
        Duration::ZERO,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            admit: true,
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
        mcp_jack::encryption::Encryption::Off,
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
    let server = start_server(
        [44; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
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

    let notification_signer = Arc::clone(&server.signer);
    let notification_addr = server.addr;
    let notification_key = server.public_key;
    let notification = tokio::task::spawn_blocking(move || {
        SigningTransport::new(
            LoopbackHttpTransport,
            AUDIENCE,
            Arc::clone(&notification_signer),
            notification_key,
        )
        .round_trip_as(
            &*notification_signer,
            None,
            HttpRequest {
                method: "POST".into(),
                url: format!("http://{notification_addr}/mcp"),
                headers: Vec::new(),
                body: NOTIFICATION.to_vec(),
            },
        )
    })
    .await
    .unwrap();
    assert_eq!(notification.unwrap().status, 202);
    server.wait_for_event(JackServerEvent::Served).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn admin_status_and_nonadmin_whoami_are_preserved() {
    let server = start_server(
        [48; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let admin_statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
    let admin_transport = Arc::new(StatusRecordingTransport {
        statuses: Arc::clone(&admin_statuses),
    });
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Off,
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
    let _ = call_tool(client, "jack.admin.user.list", None)
        .await
        .unwrap_err();
    assert_eq!(admin_statuses.lock().unwrap().last(), Some(&403));
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn signed_dispatch_timeout_returns_rpc_unknown_outcome() {
    let mut limits = required_limits();
    limits.dispatch_timeout = Duration::from_millis(80);
    let server = start_server(
        [49; 32],
        limits,
        JackEncryption::Required,
        None,
        Duration::from_millis(500),
        None,
    )
    .await;
    let (transport, statuses) = recording();
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Required,
        transport,
    )
    .await;
    let error = call_tool(client, "request", Some("{}")).await.unwrap_err();
    assert!(
        matches!(error, mcp_jack::client::ClientError::Rpc(ref rpc) if rpc.code == -32603 && rpc.message.contains("outcome unknown"))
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
        Duration::ZERO,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            admit: true,
        },
    )
    .await;
    let client = make_client(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        mcp_jack::encryption::Encryption::Required,
    )
    .await;
    let request =
        tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some("{}")));
    wait_for_notify(&entered).await;
    server.shutdown.cancel();
    release.notify_one();
    assert_eq!(request.await.unwrap().unwrap(), serde_json::json!({}));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.task.await.unwrap().unwrap();
}
