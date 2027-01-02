//! Connection admission, refusals before the body, body budget, restart rule, deadlines and the
//! end of a connection, with the event that each of them reports.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mcp_jack::client::{ClientError, HttpRequest, HttpResponse, Transport, TransportError};
use mcp_jack::encoding::encode_b64url;
use mcp_jack::encryption::Encryption;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use super::integration_support::*;
use super::loopback_transport::LoopbackHttpTransport;
use crate::{JackAuthenticationRefusal, JackEncryption, JackServerEvent, JackTimeoutPhase};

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
    let server = start_server([63; 32], limits, JackEncryption::Required, None, None).await;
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
        let server = start_server([62; 32], limits, JackEncryption::Required, None, None).await;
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
    let server = start_server([61; 32], limits, JackEncryption::Required, None, None).await;
    let known = unproven_auth(&*server.signer);
    let old = auth_line(server.signer.kid(), wall_seconds() - 90);
    let refused = JackServerEvent::AuthenticationRefused;
    let cases = [
        (
            "GET",
            known.clone(),
            20,
            405,
            "allow: POST\r\n",
            JackServerEvent::RequestRefused,
        ),
        (
            "POST",
            String::new(),
            20,
            401,
            r#""code":"missing_auth""#,
            refused(JackAuthenticationRefusal::Missing),
        ),
        (
            "POST",
            known.repeat(2),
            20,
            401,
            r#""code":"malformed_auth""#,
            refused(JackAuthenticationRefusal::Malformed),
        ),
        (
            "POST",
            old,
            20,
            401,
            r#""code":"timestamp_out_of_window""#,
            refused(JackAuthenticationRefusal::Timestamp),
        ),
        (
            "POST",
            known,
            33,
            413,
            "Request body too large",
            JackServerEvent::BodyLimit,
        ),
    ];
    for (method, auth, length, status, text, event) in cases {
        let head = request_head(method, &format!("{auth}Content-Length: {length}\r\n"));
        let reply = raw_exchange(server.addr, head).await;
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

/// A target that names a host cannot be signed. The SDK says so without a signature.
#[tokio::test]
async fn a_target_with_a_host_is_refused() {
    let server = start_default([57; 32], JackEncryption::Required).await;
    let auth = unproven_auth(&*server.signer);
    let request = format!(
        "POST http://localhost/mcp HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Length: 2\r\n\r\n{{}}"
    );
    let reply = raw_exchange(server.addr, request).await;
    assert_status(&reply, 400);
    assert!(reply.contains("origin-form"), "{reply}");
    server.wait_for_event(JackServerEvent::RequestRefused).await;
    server.stop().await;
}

#[tokio::test]
async fn malformed_http_is_answered_with_400() {
    let server = start_default([60; 32], JackEncryption::Required).await;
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
    let server = start_server([52; 32], limits, JackEncryption::Optional, None, None).await;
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
    let server = start_server([59; 32], limits, JackEncryption::Optional, None, None).await;
    let head = request_head(
        "POST",
        &format!(
            "{}Transfer-Encoding: chunked\r\n",
            unproven_auth(&*server.signer)
        ),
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
async fn unknown_and_inactive_keys_share_the_bounded_body_refusal() {
    let mut limits = required_limits();
    limits.max_body_bytes = 256;
    limits.max_buffered_bytes = 256;
    limits.max_buffered_bytes_per_address = Some(256);
    let server = start_server_options(
        [29; 32],
        limits,
        JackEncryption::Optional,
        None,
        Control {
            inactive: true,
            ..Control::default()
        },
    )
    .await;

    let body = TOOL_CALL;
    let unknown_auth = auth_line(&encode_b64url(&[9; 32]), wall_seconds());
    let inactive_auth = unproven_auth(&*server.signer);
    let unknown_head = expect_continue_head(&unknown_auth, body);
    let inactive_head = expect_continue_head(&inactive_auth, body);

    let unknown = expect_continue_exchange(server.addr, &unknown_head, body).await;
    let inactive = expect_continue_exchange(server.addr, &inactive_head, body).await;
    assert_eq!(
        response_without_date(&unknown),
        response_without_date(&inactive)
    );
    assert!(
        unknown.contains("www-authenticate: Jack-Auth\r\n"),
        "{unknown}"
    );
    assert!(
        unknown.contains("content-type: application/json\r\n"),
        "{unknown}"
    );
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 0);
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server
        .wait_for_events(
            JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::UnknownKey),
            2,
        )
        .await;
    server.stop().await;
}

#[tokio::test]
async fn inactive_key_always_gets_unknown_key_and_only_valid_signature_is_reported() {
    let mut limits = required_limits();
    limits.max_body_bytes = 256;
    limits.max_buffered_bytes = 256;
    limits.max_buffered_bytes_per_address = Some(256);
    let server = start_server_options(
        [30; 32],
        limits,
        JackEncryption::Optional,
        None,
        Control {
            inactive: true,
            ..Control::default()
        },
    )
    .await;

    let valid = raw_exchange(server.addr, signed_request(&*server.signer, TOOL_CALL)).await;
    assert_status(&valid, 401);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 1);
    let expected = response_body(&valid);
    assert!(expected.contains("unknown_key"));

    let inactive_head = unproven_auth(&*server.signer);
    let invalid = raw_exchange(
        server.addr,
        request_head(
            "POST",
            &format!("{inactive_head}Content-Length: {}\r\n", TOOL_CALL.len()),
        ) + TOOL_CALL,
    )
    .await;
    assert_status(&invalid, 401);
    assert_eq!(response_body(&invalid), expected);
    let unknown_auth = auth_line(&encode_b64url(&[9; 32]), wall_seconds());
    let unknown = raw_exchange(
        server.addr,
        request_head(
            "POST",
            &format!("{unknown_auth}Content-Length: {}\r\n", TOOL_CALL.len()),
        ) + TOOL_CALL,
    )
    .await;
    assert_eq!(response_body(&unknown), expected);
    assert!(unknown.starts_with("HTTP/1.1 401"), "{unknown}");

    let inactive_oversized = raw_exchange(
        server.addr,
        request_head("POST", &format!("{inactive_head}Content-Length: 257\r\n")),
    )
    .await;
    assert_status(&inactive_oversized, 401);
    assert_eq!(response_body(&inactive_oversized), expected);

    let unknown_oversized = raw_exchange(
        server.addr,
        request_head("POST", &format!("{unknown_auth}Content-Length: 257\r\n")),
    )
    .await;
    assert_status(&unknown_oversized, 401);
    assert_eq!(response_body(&unknown_oversized), expected);

    let inactive_chunked_oversized = raw_exchange(
        server.addr,
        format!(
            "{}101\r\n{}\r\n0\r\n\r\n",
            request_head(
                "POST",
                &format!("{inactive_head}Transfer-Encoding: chunked\r\n"),
            ),
            "a".repeat(257)
        ),
    )
    .await;
    assert_status(&inactive_chunked_oversized, 401);
    assert_eq!(response_body(&inactive_chunked_oversized), expected);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 1);
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    server.stop().await;
}

#[tokio::test]
async fn inactive_key_buffer_admission_failure_is_the_unknown_key_response() {
    let mut limits = required_limits();
    limits.max_body_bytes = 1024;
    limits.max_buffered_bytes = 1024;
    limits.max_buffered_bytes_per_address = Some(1024);
    let max_body_bytes = limits.max_body_bytes;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [32; 32],
        limits,
        JackEncryption::Optional,
        None,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            inactive: true,
            ..Control::default()
        },
    )
    .await;

    let mut active_body = TOOL_CALL.to_owned();
    active_body.push_str(&" ".repeat(max_body_bytes - active_body.len()));
    let active_signer = bob();
    let addr = server.addr;
    let active = tokio::spawn(async move {
        raw_exchange(addr, signed_request(&*active_signer, &active_body)).await
    });
    wait_for_notify(&entered).await;

    let unknown = raw_exchange(
        server.addr,
        request_head(
            "POST",
            &format!(
                "{}Content-Length: 1\r\n",
                auth_line(&encode_b64url(&[9; 32]), wall_seconds())
            ),
        ) + " ",
    )
    .await;
    assert!(unknown.starts_with("HTTP/1.1 401"), "{unknown}");
    let inactive_head = unproven_auth(&*server.signer);
    let inactive = raw_exchange(
        server.addr,
        request_head("POST", &format!("{inactive_head}Content-Length: 1\r\n")) + " ",
    )
    .await;
    assert_status(&inactive, 401);
    assert_eq!(response_body(&inactive), response_body(&unknown));
    release.notify_one();
    assert_status(&active.await.unwrap(), 200);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 0);
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}

/// The head of a request of a registered key with a false signature and a body of `length`.
fn unproven_head(server: &PipeServer, length: usize) -> String {
    request_head(
        "POST",
        &format!(
            "{}Content-Length: {length}\r\n",
            unproven_auth(&*server.signer)
        ),
    )
}

#[tokio::test]
async fn body_budget_is_charged_until_the_reply_is_built() {
    let mut limits = required_limits();
    limits.max_body_bytes = 4096;
    limits.max_buffered_bytes = 4096;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = PipeServer::new(
        limits,
        Dispatch {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            ..Dispatch::default()
        },
    );
    let mut first = server.connect(1, 8192);
    first.send(signed_request(&*server.signer, TOOL_CALL)).await;
    wait_for_notify(&entered).await;

    // The small body of the call in progress is charged, so a full one has no room.
    let full = " ".repeat(limits.max_body_bytes);
    let mut second = server.connect(2, 8192);
    second
        .send(unproven_head(&server, full.len()) + &full)
        .await;
    let reply = second.reply().await;
    assert_status(&reply, 503);
    assert!(reply.contains("Request buffer capacity reached"), "{reply}");
    assert_eq!(second.end().await, [JackServerEvent::BufferLimit]);

    release.notify_one();
    assert_status(&first.reply().await, 200);
    assert_eq!(first.end().await, [JackServerEvent::Served]);
    // It is read now, and the SDK judges its signature.
    let mut third = server.connect(2, 8192);
    third.send(unproven_head(&server, full.len()) + &full).await;
    assert_status(&third.reply().await, 401);
    assert_eq!(
        third.end().await,
        [JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Signature
        )]
    );
}

/// The peers declare full bodies and send a few bytes of them.
#[tokio::test]
async fn announced_bodies_take_nothing_from_the_budget() {
    let mut limits = required_limits();
    limits.max_body_bytes = 4096;
    limits.max_buffered_bytes = 4096;
    limits.head_timeout = PATIENCE;
    let server = PipeServer::new(limits, Dispatch::default());
    let mut silent = Vec::new();
    for _ in 0..4 {
        // One byte fits into the pipe, so the server has read all others when this returns.
        let mut connection = server.connect(1, 1);
        connection
            .send(unproven_head(&server, limits.max_body_bytes) + "{       ")
            .await;
        silent.push(connection);
    }
    let mut call = server.connect(1, 8192);
    call.send(signed_request(&*server.signer, TOOL_CALL)).await;
    assert_status(&call.reply().await, 200);
    assert_eq!(call.end().await, [JackServerEvent::Served]);
}

#[tokio::test]
async fn one_host_fills_no_more_than_its_share_of_the_budget() {
    let mut limits = required_limits();
    limits.max_body_bytes = 4096;
    limits.max_buffered_bytes = 4 * 4096;
    limits.head_timeout = PATIENCE;
    assert_eq!(limits.buffered_bytes_per_address(), 4096);
    let server = PipeServer::new(limits, Dispatch::default());
    let full = " ".repeat(limits.max_body_bytes);
    let mut slow = server.connect(1, 16);
    slow.send(unproven_head(&server, full.len()) + &full[1..])
        .await;

    let mut greedy = server.connect(1, 8192);
    greedy
        .send(unproven_head(&server, full.len()) + &full)
        .await;
    let reply = greedy.reply().await;
    assert_status(&reply, 503);
    assert!(reply.contains("share of this address"), "{reply}");
    assert_eq!(greedy.end().await, [JackServerEvent::AddressBufferLimit]);

    let mut other = server.connect(2, 8192);
    other.send(unproven_head(&server, full.len()) + &full).await;
    assert_status(&other.reply().await, 401);

    // The share comes back with the end of the slow body.
    slow.send(&full[..1]).await;
    assert_status(&slow.reply().await, 401);
    let mut again = server.connect(1, 8192);
    again.send(unproven_head(&server, full.len()) + &full).await;
    assert_status(&again.reply().await, 401);
}

#[tokio::test]
async fn a_pause_within_a_body_ends_before_the_body_deadline() {
    let mut limits = required_limits();
    limits.head_timeout = Duration::from_millis(80);
    limits.body_timeout = Duration::from_secs(24 * 60 * 60);
    let server = PipeServer::new(limits, Dispatch::default());
    let mut connection = server.connect(1, 8192);
    connection.send(unproven_head(&server, 100) + "{").await;
    assert_status(&connection.reply().await, 408);
    assert_eq!(
        connection.end().await,
        [JackServerEvent::Timeout(JackTimeoutPhase::Body)]
    );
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
        Control {
            start,
            ..Control::default()
        },
    )
    .await;
    let client = make_own_client(&server, Encryption::Required).await;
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
    server: Arc<Mutex<SocketAddr>>,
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

/// The pipe holds 1 KiB, so no buffer of the system can take the reply of a peer that does not
/// read.
#[tokio::test]
async fn write_deadline_ends_a_connection_whose_peer_does_not_read() {
    let mut limits = required_limits();
    limits.write_timeout = Duration::from_millis(100);
    let calls = Arc::new(AtomicUsize::new(0));
    let receipts = Receipts::default();
    let server = PipeServer::new(
        limits,
        Dispatch {
            reply: Some(format!("{{\"data\":\"{}\"}}", "z".repeat(64 * 1024)).into_bytes()),
            calls: Arc::clone(&calls),
            receipts: receipts.clone(),
            ..Dispatch::default()
        },
    );
    let mut connection = server.connect(1, 1024);
    connection
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    assert_eq!(
        connection.ended_by_server().await,
        [JackServerEvent::Timeout(JackTimeoutPhase::Write)]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(receipts.counts(), (0, 1));
}

/// hyper drops a request when its input ends, unless it is told that peers may close one side.
#[tokio::test]
async fn a_dispatch_runs_to_its_end_when_the_peer_goes_away() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let completed = Arc::new(AtomicUsize::new(0));
    let server = PipeServer::new(
        required_limits(),
        Dispatch {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            completed: Arc::clone(&completed),
            ..Dispatch::default()
        },
    );
    let mut connection = server.connect(1, 1024);
    connection
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    wait_for_notify(&entered).await;
    let PipeConnection {
        peer,
        task,
        observer,
        ..
    } = connection;
    drop(peer);
    release.notify_one();
    task.await.unwrap();
    assert_eq!(completed.load(Ordering::SeqCst), 1);
    assert_eq!(observer.events(), [JackServerEvent::DispatchCut]);

    // A peer that only ends its sending side gets its reply.
    let mut connection = server.connect(1, 1024);
    connection
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    connection.peer.shutdown().await.unwrap();
    wait_for_notify(&entered).await;
    release.notify_one();
    assert_status(&connection.reply().await, 200);
    assert_eq!(connection.end().await, [JackServerEvent::Served]);
}

/// Runs one call whose peer does `during` while the dispatch waits, and reads the reply when the
/// peer is still there. Returns what the receipt of the reply was told.
async fn delivery(during: Peer) -> (usize, usize) {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let receipts = Receipts::default();
    let server = PipeServer::new(
        required_limits(),
        Dispatch {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            receipts: receipts.clone(),
            ..Dispatch::default()
        },
    );
    let mut connection = server.connect(1, 1024);
    connection
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    wait_for_notify(&entered).await;
    match during {
        Peer::Waits => {}
        Peer::SendsMore => connection.send(" ".repeat(512)).await,
        Peer::EndsSending => connection.peer.shutdown().await.unwrap(),
        Peer::Closes => {
            let PipeConnection { peer, task, .. } = connection;
            drop(peer);
            release.notify_one();
            task.await.unwrap();
            return receipts.counts();
        }
    }
    release.notify_one();
    assert_status(&connection.reply().await, 200);
    connection.ended_by_server().await;
    receipts.counts()
}

enum Peer {
    Waits,
    SendsMore,
    EndsSending,
    Closes,
}

/// (delivered, lost). A peer that has ended its side cannot be told from one that is gone.
#[tokio::test]
async fn a_receipt_tells_whether_the_peer_was_there_for_its_reply() {
    assert_eq!(delivery(Peer::Waits).await, (1, 0));
    assert_eq!(delivery(Peer::SendsMore).await, (1, 0));
    assert_eq!(delivery(Peer::EndsSending).await, (0, 1));
    assert_eq!(delivery(Peer::Closes).await, (0, 1));
}

/// The system would take the reply for a socket whose client has closed it.
#[tokio::test]
async fn a_receipt_over_tcp_tells_that_the_client_gave_up() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [59; 32],
        required_limits(),
        JackEncryption::Optional,
        None,
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::clone(&release)),
            ..Control::default()
        },
    )
    .await;
    let mut client = TcpStream::connect(server.addr).await.unwrap();
    client
        .write_all(signed_request(&*server.signer, TOOL_CALL).as_bytes())
        .await
        .unwrap();
    wait_for_notify(&entered).await;
    drop(client);
    // A later exchange: when it is over, the listener has seen the earlier close as well.
    assert_status(
        &raw_exchange(server.addr, request_head("GET", "")).await,
        405,
    );
    release.notify_one();
    // The receipt is settled before the end of its connection is reported.
    server.wait_for_ends(2).await;
    assert_eq!(server.receipts.counts(), (0, 1));
    server.stop().await;
}

/// The caller gets an error in place of the reply, or nothing.
#[tokio::test]
async fn a_reply_that_is_not_sent_is_told_as_lost() {
    let answers = [
        b"[]".to_vec(),
        format!("{{\"data\":\"{}\"}}", "z".repeat(4096)).into_bytes(),
    ];
    for reply in answers {
        let receipts = Receipts::default();
        let mut limits = required_limits();
        limits.max_response_bytes = 1024;
        let server = PipeServer::new(
            limits,
            Dispatch {
                reply: Some(reply),
                receipts: receipts.clone(),
                ..Dispatch::default()
            },
        );
        let mut connection = server.connect(1, 1024);
        connection
            .send(signed_request(&*server.signer, TOOL_CALL))
            .await;
        assert_status(&connection.reply().await, 200);
        connection.ended_by_server().await;
        assert_eq!(receipts.counts(), (0, 1));
    }
}

#[tokio::test]
async fn a_dispatch_is_told_the_address_of_the_peer() {
    let peers = Arc::new(Mutex::new(Vec::new()));
    let server = PipeServer::new(
        required_limits(),
        Dispatch {
            peers: Arc::clone(&peers),
            ..Dispatch::default()
        },
    );
    let mut connection = server.connect(7, 1024);
    connection
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    assert_status(&connection.reply().await, 200);
    assert_eq!(*peers.lock().unwrap(), [IpAddr::from([192, 0, 2, 7])]);
}

#[tokio::test]
async fn a_panic_of_the_dispatcher_is_reported_as_a_cut_dispatch() {
    let server = PipeServer::new(
        required_limits(),
        Dispatch {
            panics: true,
            ..Dispatch::default()
        },
    );
    let mut connection = server.connect(1, 1024);
    connection
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    let PipeConnection { task, observer, .. } = connection;
    assert!(task.await.unwrap_err().is_panic());
    assert_eq!(observer.events(), [JackServerEvent::DispatchCut]);
}

/// The server closes gently: the peer can send the rest of its body and then read the refusal.
#[tokio::test]
async fn an_early_refusal_reaches_a_peer_that_is_still_sending() {
    let server = PipeServer::new(required_limits(), Dispatch::default());
    let mut connection = server.connect(1, 1024);
    let auth = auth_line(&encode_b64url(&[9; 32]), wall_seconds());
    connection
        .send(request_head(
            "POST",
            &format!("{auth}Content-Length: 4096\r\n"),
        ))
        .await;
    connection.send(" ".repeat(4096)).await;
    connection.peer.shutdown().await.unwrap();
    assert_status(&connection.reply().await, 401);
    assert_eq!(
        connection.end().await,
        [JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::UnknownKey
        )]
    );
}

#[tokio::test]
async fn the_input_behind_a_refusal_is_bounded_in_bytes_and_time() {
    let server = PipeServer::new(required_limits(), Dispatch::default());
    let refused = request_head("GET", "Content-Length: 1000000\r\n");

    // A peer that never stops sending loses the connection after 64 KiB.
    let mut endless = server.connect(1, 1024);
    endless.send(&refused).await;
    let mut sent = 0;
    while endless.peer.write_all(&[b' '; 1024]).await.is_ok() {
        sent += 1024;
        assert!(sent < 128 * 1024, "the server still takes input");
    }
    assert_eq!(endless.end().await, [JackServerEvent::RequestRefused]);

    // A peer that neither sends nor closes loses it after a second.
    let mut silent = server.connect(1, 1024);
    silent.send(&refused).await;
    assert_eq!(
        silent.ended_by_server().await,
        [JackServerEvent::RequestRefused]
    );
}

#[tokio::test]
async fn shutdown_names_a_cut_dispatch_and_a_request_that_did_not_get_there() {
    let mut limits = required_limits();
    limits.connection_drain_timeout = Duration::from_millis(80);
    let entered = Arc::new(Notify::new());
    let server = PipeServer::new(
        limits,
        Dispatch {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::new(Notify::new())),
            ..Dispatch::default()
        },
    );
    let mut dispatched = server.connect(1, 1024);
    dispatched
        .send(signed_request(&*server.signer, TOOL_CALL))
        .await;
    wait_for_notify(&entered).await;
    dispatched.shutdown.cancel();
    assert_eq!(
        dispatched.ended_by_server().await,
        [JackServerEvent::DispatchCut]
    );

    let mut sending = server.connect(1, 1);
    sending.send(unproven_head(&server, 100) + "{       ").await;
    sending.shutdown.cancel();
    assert_eq!(
        sending.ended_by_server().await,
        [JackServerEvent::Cancellation]
    );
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
        Control {
            entered: Some(Arc::clone(&entered)),
            release: Some(Arc::new(Notify::new())),
            ..Control::default()
        },
    )
    .await;
    let client = make_own_client(&server, Encryption::Required).await;
    let call = tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some("{}")));
    wait_for_notify(&entered).await;
    server.shutdown.cancel();
    server.wait_for_event(JackServerEvent::DispatchCut).await;
    assert!(matches!(call.await.unwrap(), Err(ClientError::Client(_))));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stop().await;
}
