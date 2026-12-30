//! Connection admission, refusals before the body, restart rule and deadlines, with the event
//! that each of them reports.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mcp_jack::client::{
    sign_request, ClientError, HttpRequest, HttpResponse, InMemorySigner, Signer, Transport,
    TransportError,
};
use mcp_jack::encryption::Encryption;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::integration_support::*;
use super::loopback_transport::LoopbackHttpTransport;
use crate::server::{request_handler, serve_connection, OutcomeGuard};
use crate::{
    JackAuthenticationRefusal, JackEncryption, JackServerConfig, JackServerEvent, JackTimeoutPhase,
};

/// A header that passes the check of the head and that the SDK refuses after the body.
const SOME_AUTH: &str = "Jack-Auth: x\r\n";

fn assert_status(reply: &str, status: u16) {
    assert!(
        reply.starts_with(&format!("HTTP/1.1 {status} ")),
        "expected {status}: {reply}"
    );
}

/// The typed error of the SDK for an unsigned answer other than 401.
fn assert_unsigned(error: &ClientError) {
    assert!(
        matches!(error, ClientError::Protocol(protocol)
            if protocol.code == "missing_auth" && protocol.http_status == 0),
        "{error}"
    );
}

#[tokio::test]
async fn connection_permit_comes_before_the_address() {
    let mut limits = required_limits();
    limits.max_connections = 1;
    limits.max_per_address = 1;
    let server = start_server(
        [63; 32],
        limits,
        JackEncryption::Required,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let first = TcpStream::connect(server.addr).await.unwrap();
    wait_for_notify(&server.attempted).await;
    let second = TcpStream::connect(server.addr).await.unwrap();
    server
        .wait_for_event(JackServerEvent::ConnectionLimit)
        .await;
    drop((first, second));
    server.stop().await;
}

#[tokio::test]
async fn address_quotas_close_the_connection_and_name_the_quota() {
    for (max_active, max_requests, event) in [
        (1, 9, JackServerEvent::AddressActiveLimit),
        (9, 1, JackServerEvent::AddressRateLimit),
    ] {
        let mut limits = required_limits();
        limits.max_per_address = max_active;
        limits.max_requests_per_address = max_requests;
        let server = start_server(
            [62; 32],
            limits,
            JackEncryption::Required,
            None,
            Duration::ZERO,
            None,
        )
        .await;
        let first = TcpStream::connect(server.addr).await.unwrap();
        let mut second = TcpStream::connect(server.addr).await.unwrap();
        server.wait_for_event(event).await;
        let mut reply = Vec::new();
        second.read_to_end(&mut reply).await.unwrap();
        assert!(reply.is_empty());
        drop(first);
        server.stop().await;
    }
}

/// The peers declare a body and never send it, so an answer proves that nothing waited for it.
#[tokio::test]
async fn refusals_from_the_head_do_not_wait_for_the_body() {
    let mut limits = required_limits();
    limits.max_body_bytes = 32;
    let server = start_server(
        [61; 32],
        limits,
        JackEncryption::Required,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let twice = format!("{SOME_AUTH}{SOME_AUTH}Content-Length: 20\r\n");
    let too_large = format!("{SOME_AUTH}Content-Length: 33\r\n");
    let cases = [
        (
            "GET",
            "Content-Length: 20\r\n",
            405,
            "allow: POST\r\n",
            JackServerEvent::RequestRefused,
        ),
        (
            "POST",
            "Content-Length: 20\r\n",
            401,
            r#""code":"missing_auth""#,
            JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Missing),
        ),
        (
            "POST",
            twice.as_str(),
            401,
            r#""code":"malformed_auth""#,
            JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Malformed),
        ),
        (
            "POST",
            too_large.as_str(),
            413,
            "Request body too large",
            JackServerEvent::BodyLimit,
        ),
    ];
    for (method, headers, status, text, event) in cases {
        let reply = raw_exchange(server.addr, request_head(method, headers)).await;
        assert_status(&reply, status);
        assert!(reply.contains(text), "{reply}");
        assert_eq!(
            reply.contains("www-authenticate: Jack-Auth\r\n"),
            status == 401,
            "{reply}"
        );
        server.wait_for_event(event).await;
    }
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn malformed_http_is_answered_with_400() {
    let server = start_server(
        [60; 32],
        required_limits(),
        JackEncryption::Required,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let reply = raw_exchange(server.addr, "POST /mcp HTTP/1.1\r\nno header\r\n\r\n").await;
    assert_status(&reply, 400);
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    server.stop().await;
}

/// Exactly the limit and no end of the head: the server has read all of it when it answers, so
/// no reset can take the 431 away.
#[tokio::test]
async fn a_head_at_the_limit_without_an_end_is_431() {
    let limits = required_limits();
    let server = start_server(
        [52; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let mut head = b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nX-Oversized: ".to_vec();
    head.resize(limits.max_head_bytes, b'h');
    let reply = raw_exchange(server.addr, head).await;
    assert_status(&reply, 431);
    server.wait_for_event(JackServerEvent::HeadLimit).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn chunked_bodies_are_limited_and_checked_while_they_arrive() {
    let mut limits = required_limits();
    limits.max_body_bytes = 256;
    let server = start_server(
        [59; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        None,
    )
    .await;
    let head = request_head(
        "POST",
        &format!("{SOME_AUTH}Transfer-Encoding: chunked\r\n"),
    );
    // 300 of the announced 512 bytes are over the limit already.
    let oversized = format!("{head}200\r\n{}", "a".repeat(300));
    let reply = raw_exchange(server.addr, oversized).await;
    assert_status(&reply, 413);
    server.wait_for_event(JackServerEvent::BodyLimit).await;

    let reply = raw_exchange(server.addr, format!("{head}no size\r\n")).await;
    assert_status(&reply, 400);
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn body_budget_is_charged_from_the_head_until_the_reply_is_built() {
    let mut limits = required_limits();
    limits.max_body_bytes = 4096;
    limits.max_buffered_bytes = 4096;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [64; 32],
        limits,
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            ..Control::default()
        },
    )
    .await;
    let client = make_client(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Off,
    )
    .await;
    let first =
        tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some("{}")));
    wait_for_notify(&entered).await;

    // The small body of the call in progress is charged, so a body of full size has no room,
    // and one without a length counts as a body of full size.
    let full = request_head(
        "POST",
        &format!("{SOME_AUTH}Content-Length: {}\r\n", limits.max_body_bytes),
    );
    let chunked = request_head(
        "POST",
        &format!("{SOME_AUTH}Transfer-Encoding: chunked\r\n"),
    );
    for head in [&full, &chunked] {
        let reply = raw_exchange(server.addr, head).await;
        assert_status(&reply, 503);
        assert!(reply.contains("Request buffer capacity reached"), "{reply}");
    }
    server
        .wait_for_events(JackServerEvent::BufferLimit, 2)
        .await;
    // A declared length is charged as such: this body is read and judged by the SDK.
    let small = request_head("POST", &format!("{SOME_AUTH}Content-Length: 2\r\n"));
    let reply = raw_exchange(server.addr, format!("{small}{{}}")).await;
    assert_status(&reply, 401);

    release.notify_one();
    assert_eq!(first.await.unwrap().unwrap(), serde_json::json!({}));
    let reply = raw_exchange(
        server.addr,
        format!("{full}{}", " ".repeat(limits.max_body_bytes)),
    )
    .await;
    assert_status(&reply, 401);
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

/// Plain requests signed up to one window after the start may have run in the old process.
#[tokio::test]
async fn optional_mode_refuses_signatures_of_the_first_window_after_its_start() {
    let now = wall_seconds();
    let start = now - 31;
    let server = start_server_options(
        [65; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Duration::ZERO,
        Control {
            start,
            ..Control::default()
        },
    )
    .await;
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let transport = Arc::new(StatusRecordingTransport {
        statuses: Arc::clone(&statuses),
    });
    let refused = make_client_with_clock_transport(
        &server,
        Arc::new(move || start + 30),
        Arc::clone(&transport) as Arc<dyn Transport>,
    )
    .await;
    let error = call_tool(refused, "request", Some("{}")).await.unwrap_err();
    assert_unsigned(&error);
    assert_eq!(*statuses.lock().unwrap(), [503]);
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Unavailable,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);

    let accepted =
        make_client_with_clock_transport(&server, Arc::new(move || start + 31), transport).await;
    call_tool(accepted, "request", Some("{}")).await.unwrap();
    assert_eq!(*statuses.lock().unwrap(), [503, 200]);
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

#[tokio::test]
async fn required_mode_serves_at_once_but_nothing_signed_before_its_start() {
    let start = wall_seconds();
    let server = start_server_options(
        [37; 32],
        required_limits(),
        JackEncryption::Required,
        None,
        Duration::ZERO,
        Control {
            start,
            ..Control::default()
        },
    )
    .await;
    let client = make_client(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Required,
    )
    .await;
    call_tool(client, "request", Some("{}")).await.unwrap();

    let statuses = Arc::new(Mutex::new(Vec::new()));
    let old = make_client_with_clock_transport(
        &server,
        Arc::new(move || start - 2),
        Arc::new(StatusRecordingTransport {
            statuses: Arc::clone(&statuses),
        }),
    )
    .await;
    let error = call_tool(old, "request", Some("{}")).await.unwrap_err();
    assert_unsigned(&error);
    assert_eq!(*statuses.lock().unwrap(), [503]);
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Unavailable,
        ))
        .await;
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

/// Sends every request to `server`, as after a restart behind the same URL.
struct MovableTransport {
    server: Arc<Mutex<std::net::SocketAddr>>,
    statuses: Arc<Mutex<Vec<u16>>>,
}

impl Transport for MovableTransport {
    fn round_trip(&self, mut request: HttpRequest) -> Result<HttpResponse, TransportError> {
        request.url = format!("http://{}/mcp", self.server.lock().unwrap());
        let response = LoopbackHttpTransport.round_trip(request)?;
        self.statuses.lock().unwrap().push(response.status);
        Ok(response)
    }
}

/// Why `required` needs no margin after a start: an encrypted request cannot run in a process
/// that did not open its session.
#[tokio::test]
async fn an_encrypted_request_does_not_run_after_a_restart() {
    let seed = [67; 32];
    let start = || {
        start_server(
            seed,
            required_limits(),
            JackEncryption::Required,
            None,
            Duration::ZERO,
            None,
        )
    };
    let old = start().await;
    let address = Arc::new(Mutex::new(old.addr));
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let client = make_client_with_transport(
        &old,
        Arc::clone(&old.signer),
        AUDIENCE,
        Encryption::Required,
        Arc::new(MovableTransport {
            server: Arc::clone(&address),
            statuses: Arc::clone(&statuses),
        }),
    )
    .await;
    call_tool(Arc::clone(&client), "request", Some("{}"))
        .await
        .unwrap();
    assert_eq!(*statuses.lock().unwrap(), [200, 200]);
    old.stop().await;

    let new = start().await;
    *address.lock().unwrap() = new.addr;
    call_tool(client, "request", Some("{}")).await.unwrap();
    // Refused, a new session, and the request encrypted anew.
    assert_eq!(*statuses.lock().unwrap(), [200, 200, 409, 200, 200]);
    new.wait_for_event(JackServerEvent::AuthenticationRefused(
        JackAuthenticationRefusal::EncryptionSession,
    ))
    .await;
    assert_eq!(new.calls.load(Ordering::SeqCst), 1);
    new.stop().await;
}

/// The whole request path over a pipe that holds 1 KiB, so no buffer of the system can take the
/// reply of a peer that does not read.
#[tokio::test]
async fn write_deadline_ends_a_connection_whose_peer_does_not_read() {
    let mut limits = required_limits();
    limits.write_timeout = Duration::from_millis(100);
    let config = JackServerConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        AUDIENCE,
        JackEncryption::Optional,
    )
    .unwrap()
    .with_limits(limits)
    .unwrap();
    let signer: Arc<dyn Signer> = Arc::new(InMemorySigner::from_seed(&[51; 32]).unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let handler = request_handler(
        &config,
        Arc::new(Keys {
            signer: Arc::clone(&signer),
        }),
        Arc::new(Dispatch {
            reply: Some(format!("{{\"data\":\"{}\"}}", "z".repeat(64 * 1024)).into_bytes()),
            calls: Arc::clone(&calls),
            ..Dispatch::default()
        }),
        &[93; 32],
        wall_seconds() - 3600,
    )
    .unwrap();

    // JSON text because the pipe has no client that could build the call.
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"request","arguments":{}}}"#;
    let signed = sign_request(
        &*signer,
        AUDIENCE,
        "POST",
        "/mcp",
        body.as_bytes(),
        &[7; 16],
        wall_seconds(),
    )
    .unwrap();
    let request = request_head(
        "POST",
        &format!(
            "Jack-Auth: {}\r\nContent-Length: {}\r\n",
            signed.header_value,
            body.len()
        ),
    ) + body;

    let (mut peer, stream) = tokio::io::duplex(1024);
    let observer = Observer::default();
    let outcome = Arc::new(AtomicU8::new(0));
    let guard = OutcomeGuard {
        outcome: Arc::clone(&outcome),
        observer: Arc::new(observer.clone()),
    };
    let connection = tokio::spawn(async move {
        let _guard = guard;
        serve_connection(stream, Arc::new(handler), CancellationToken::new(), outcome).await;
    });
    peer.write_all(request.as_bytes()).await.unwrap();
    connection.await.unwrap();
    assert_eq!(
        observer.events(),
        [JackServerEvent::Timeout(JackTimeoutPhase::Write)]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(peer);
}

#[tokio::test]
async fn shutdown_cuts_a_request_that_outlives_the_drain() {
    let mut limits = required_limits();
    limits.connection_drain_timeout = Duration::from_millis(80);
    let entered = Arc::new(Notify::new());
    let server = start_server_options(
        [58; 32],
        limits,
        JackEncryption::Required,
        None,
        Duration::ZERO,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::new(Notify::new())),
            ..Control::default()
        },
    )
    .await;
    let client = make_client(
        &server,
        Arc::clone(&server.signer),
        AUDIENCE,
        Encryption::Required,
    )
    .await;
    let call = tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some("{}")));
    wait_for_notify(&entered).await;
    server.shutdown.cancel();
    server.wait_for_event(JackServerEvent::Cancellation).await;
    assert!(matches!(call.await.unwrap(), Err(ClientError::Client(_))));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}
