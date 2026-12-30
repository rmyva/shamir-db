use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::time::Duration;

use hyper::header::{HeaderMap, HeaderValue, HOST};
use shamir_engine::function::{
    HttpRequest, HttpResponse, NetGateway, NetGatewayError, ResolvedPin,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{mpsc, oneshot};

use crate::shamir_db::gateway::http_exchange::connect_ordered;
use crate::shamir_db::http_gateway::{host_header, prepare_request, HttpNetGateway};

const DEADLINE: Duration = Duration::from_secs(15);
const EMPTY_OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";

async fn within<F: Future>(what: &str, future: F) -> F::Output {
    tokio::time::timeout(DEADLINE, future)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// Reads one request: the head, then `content-length` bytes of body.
async fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |value| value.parse::<usize>().unwrap());
            if bytes.len() >= end + 4 + length {
                return (head, bytes[end + 4..].to_vec());
            }
        }
        let n = stream.read(&mut chunk).await.expect("request read failed");
        assert!(n > 0, "EOF before the end of the request");
        bytes.extend_from_slice(&chunk[..n]);
    }
}

fn request(addr: SocketAddr) -> HttpRequest {
    HttpRequest {
        method: "GET".into(),
        url: format!("http://{addr}/"),
        headers: vec![],
        body: vec![],
    }
}

fn gateway(limit: usize) -> HttpNetGateway {
    HttpNetGateway::with_response_limit(vec!["127.0.0.1".into()], NonZeroUsize::new(limit).unwrap())
}

fn assert_transport_contains(result: Result<HttpResponse, NetGatewayError>, expected: &str) {
    match result {
        Err(NetGatewayError::Transport(message)) => assert!(
            message.contains(expected),
            "unexpected transport error: {message}"
        ),
        Err(error) => panic!("expected transport error containing {expected:?}, got {error:?}"),
        Ok(_) => panic!("expected transport error containing {expected:?}, got success"),
    }
}

/// Serves `response` once, then closes the connection.
async fn serve_response(response: Vec<u8>, limit: usize) -> Result<HttpResponse, NetGatewayError> {
    serve_response_to(gateway(limit), response).await
}

async fn serve_response_to(
    gateway: HttpNetGateway,
    response: Vec<u8>,
) -> Result<HttpResponse, NetGatewayError> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_request(&mut stream).await;
        // The client may refuse the response before all of it is written.
        let _ = stream.write_all(&response).await;
        let _ = stream.shutdown().await;
    };
    let (result, ()) = within("exchange", async {
        tokio::join!(gateway.fetch(request(addr)), server)
    })
    .await;
    result
}

/// The request as the server received it.
async fn received(build: impl FnOnce(SocketAddr) -> HttpRequest) -> (String, Vec<u8>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let received = read_request(&mut stream).await;
        stream.write_all(EMPTY_OK).await.unwrap();
        received
    };
    let gateway = gateway(16);
    let (result, received) = within("exchange", async {
        tokio::join!(gateway.fetch(build(addr)), server)
    })
    .await;
    assert_eq!(result.unwrap().status, 200);
    received
}

fn lines_with<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.lines()
        .filter(|line| line.to_ascii_lowercase().starts_with(name))
        .collect()
}

#[tokio::test]
async fn cancellation_closes_the_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fetch = tokio::spawn(async move { gateway(16).fetch(request(addr)).await });
    let (mut stream, _) = within("accept", listener.accept()).await.unwrap();
    within("request", read_request(&mut stream)).await;
    fetch.abort();
    assert!(within("abort", fetch).await.unwrap_err().is_cancelled());
    // EOF or a reset: either way the client side is gone.
    let mut byte = [0u8; 1];
    let read = within("close", stream.read(&mut byte)).await;
    assert!(matches!(read, Ok(0) | Err(_)), "connection still open");
}

#[tokio::test]
async fn a_silent_server_ends_with_a_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fetch = tokio::spawn(async move { gateway(16).fetch(request(addr)).await });
    let (mut stream, _) = within("accept", listener.accept()).await.unwrap();
    within("request", read_request(&mut stream)).await;
    assert!(!fetch.is_finished());
    // The request is sent and no answer comes: only the budget is left to elapse.
    tokio::time::pause();
    assert_transport_contains(fetch.await.unwrap(), "request timed out after 30 s");
    drop(stream);
}

#[test]
fn response_limit_defaults_and_explicit_positive_value() {
    assert_eq!(
        HttpNetGateway::new(vec![]).response_limit(),
        16 * 1024 * 1024
    );
    assert_eq!(gateway(7).response_limit(), 7);
}

#[tokio::test]
async fn response_headers_are_bounded() {
    const LIMIT: usize = 1024 * 1024;
    let head = |size: usize| {
        let mut bytes = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nX-Pad: ".to_vec();
        bytes.resize(size - 4, b'a');
        bytes.extend_from_slice(b"\r\n\r\n");
        bytes
    };
    let response = serve_response(head(LIMIT - 1), 16).await.unwrap();
    assert_eq!(response.status, 200);
    for size in [LIMIT + 1, LIMIT + 64 * 1024, 4 * LIMIT] {
        assert_transport_contains(
            serve_response(head(size), 16).await,
            "message head is too large",
        );
    }
}

#[tokio::test]
async fn response_header_fields_are_counted() {
    let head = |fields: usize| {
        let mut bytes = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n".to_vec();
        for i in 1..fields {
            bytes.extend_from_slice(format!("X-H: {i}\r\n").as_bytes());
        }
        bytes.extend_from_slice(b"\r\n");
        bytes
    };
    let response = serve_response(head(1024), 16).await.unwrap();
    assert_eq!(response.headers.len(), 1024);
    assert_transport_contains(serve_response(head(1025), 16).await, "request failed");
}

/// The server answers and keeps the connection open: the message must end by itself.
#[tokio::test]
async fn messages_without_a_body_end_on_an_open_connection() {
    for (method, response, status) in [
        (
            "HEAD",
            &b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n"[..],
            200,
        ),
        ("GET", b"HTTP/1.1 204 No Content\r\n\r\n", 204),
        (
            "GET",
            b"HTTP/1.1 103 Early Hints\r\nLink: </early>\r\n\r\nHTTP/1.1 304 Not Modified\r\nX-Final: yes\r\n\r\n",
            304,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let fetch = tokio::spawn(async move {
            let request = HttpRequest {
                method: method.into(),
                ..request(addr)
            };
            gateway(16).fetch(request).await
        });
        let (mut stream, _) = within("accept", listener.accept()).await.unwrap();
        within("request", read_request(&mut stream)).await;
        stream.write_all(response).await.unwrap();
        let answer = within(method, fetch).await.unwrap().unwrap();
        assert_eq!(answer.status, status);
        if status == 304 {
            assert!(!answer.headers.iter().any(|(name, _)| name == "link"));
            assert!(answer
                .headers
                .iter()
                .any(|(name, value)| name == "x-final" && value == "yes"));
        }
        assert!(answer.body.is_empty());
        drop(stream);
    }
}

#[tokio::test]
async fn an_early_answer_ends_a_large_upload() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fetch = tokio::spawn(async move {
        let request = HttpRequest {
            method: "POST".into(),
            body: vec![b'x'; 32 * 1024 * 1024],
            ..request(addr)
        };
        gateway(16).fetch(request).await
    });
    let (mut stream, _) = within("accept", listener.accept()).await.unwrap();
    // One byte is read, the rest of the upload stays unread.
    within("first byte", stream.read_u8()).await.unwrap();
    stream
        .write_all(b"HTTP/1.1 413 Content Too Large\r\nContent-Length: 3\r\n\r\nbig")
        .await
        .unwrap();
    let answer = within("early answer", fetch).await.unwrap().unwrap();
    assert_eq!((answer.status, answer.body), (413, b"big".to_vec()));
    drop(stream);
}

#[tokio::test]
async fn response_body_exact_limit_succeeds() {
    let response = serve_response(
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nX-Mixed: v\r\n\r\nabcd".to_vec(),
        4,
    )
    .await
    .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"abcd");
    assert!(response
        .headers
        .contains(&("x-mixed".to_string(), "v".to_string())));
}

#[tokio::test]
async fn response_body_over_limit_is_transport_error() {
    for response in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabcde"[..],
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabcde\r\n0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabcde",
    ] {
        assert_transport_contains(
            serve_response(response.to_vec(), 4).await,
            "response body exceeds 4 bytes",
        );
    }
}

#[tokio::test]
async fn default_limit_rejects_16_mib_plus_one_across_chunks() {
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut bytes = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
    bytes.resize(bytes.len() + LIMIT, b'x');
    let response = serve_response_to(HttpNetGateway::new(vec!["127.0.0.1".into()]), bytes.clone())
        .await
        .unwrap();
    assert_eq!(response.body.len(), LIMIT);
    bytes.push(b'x');
    assert_transport_contains(
        serve_response_to(HttpNetGateway::new(vec!["127.0.0.1".into()]), bytes).await,
        "response body exceeds 16777216 bytes",
    );
}

#[tokio::test]
async fn chunked_oversize_is_rejected_before_end_of_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fetch = tokio::spawn(async move { gateway(4).fetch(request(addr)).await });
    let (mut stream, _) = within("accept", listener.accept()).await.unwrap();
    within("request", read_request(&mut stream)).await;
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabcde\r\n")
        .await
        .unwrap();
    // The stream stays open: only the limit can end the request.
    let result = within("rejection", fetch).await.unwrap();
    assert_transport_contains(result, "response body exceeds 4 bytes");
    drop(stream);
}

#[tokio::test]
async fn incomplete_transfers_are_transport_errors() {
    assert_transport_contains(
        serve_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nabcd".to_vec(),
            8,
        )
        .await,
        "response body failed",
    );
    assert_transport_contains(
        serve_response(b"HTTP/1.1 200".to_vec(), 8).await,
        "request failed",
    );
}

#[tokio::test]
async fn a_redirect_is_returned_not_followed() {
    let response = serve_response(
        b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/\r\nContent-Length: 0\r\n\r\n"
            .to_vec(),
        16,
    )
    .await
    .unwrap();
    assert_eq!(response.status, 302);
    assert!(response.headers.contains(&(
        "location".to_string(),
        "http://169.254.169.254/".to_string()
    )));
}

#[tokio::test]
async fn request_line_headers_and_body_reach_the_server() {
    let mut port = 0;
    let (head, body) = received(|addr| {
        port = addr.port();
        HttpRequest {
            method: "POST".into(),
            url: format!("http://{addr}/a/b?x=1&y=%20#fragment"),
            headers: vec![
                ("X-Twice".into(), "one".into()),
                ("X-Twice".into(), "two".into()),
            ],
            body: b"payload".to_vec(),
        }
    })
    .await;
    assert!(
        head.starts_with("POST /a/b?x=1&y=%20 HTTP/1.1\r\n"),
        "{head}"
    );
    assert_eq!(body, b"payload");
    assert_eq!(
        lines_with(&head, "host:"),
        [format!("host: 127.0.0.1:{port}")]
    );
    assert_eq!(
        lines_with(&head, "x-twice:"),
        ["x-twice: one", "x-twice: two"]
    );
    assert_eq!(lines_with(&head, "accept:"), ["accept: */*"]);
    assert_eq!(lines_with(&head, "user-agent:"), ["user-agent: shamir-db"]);
    assert!(lines_with(&head, "content-type:").is_empty(), "{head}");
}

#[tokio::test]
async fn a_query_without_a_path_gets_the_root_path() {
    let (head, _) = received(|addr| HttpRequest {
        url: format!("http://{addr}?x=1"),
        ..request(addr)
    })
    .await;
    assert!(head.starts_with("GET /?x=1 HTTP/1.1\r\n"), "{head}");
}

#[tokio::test]
async fn guest_headers_cannot_change_message_framing() {
    let (head, body) = received(|addr| HttpRequest {
        method: "POST".into(),
        headers: vec![
            ("Content-Length".into(), "999".into()),
            ("Transfer-Encoding".into(), "chunked".into()),
            ("Connection".into(), "keep-alive".into()),
            ("Upgrade".into(), "h2c".into()),
        ],
        body: b"abc".to_vec(),
        ..request(addr)
    })
    .await;
    assert_eq!(body, b"abc");
    assert_eq!(lines_with(&head, "content-length:"), ["content-length: 3"]);
    assert_eq!(lines_with(&head, "connection:"), ["connection: close"]);
    assert!(lines_with(&head, "transfer-encoding:").is_empty(), "{head}");
    assert!(lines_with(&head, "upgrade:").is_empty(), "{head}");
}

#[tokio::test]
async fn a_host_header_other_than_the_url_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    for hosts in [
        vec!["admin.test".to_string()],
        vec![addr.to_string(), "admin.test".to_string()],
    ] {
        let headers = hosts.into_iter().map(|host| ("Host".into(), host));
        let result = gateway(16)
            .fetch(HttpRequest {
                headers: headers.collect(),
                ..request(addr)
            })
            .await;
        assert!(
            matches!(result, Err(NetGatewayError::NotAllowed(_))),
            "{result:?}"
        );
    }
    drop(listener);

    // The same host is accepted and sent once.
    let (head, _) = received(|addr| HttpRequest {
        headers: vec![
            ("Host".into(), addr.to_string()),
            ("host".into(), addr.to_string()),
        ],
        ..request(addr)
    })
    .await;
    assert_eq!(lines_with(&head, "host:").len(), 1, "{head}");
}

#[test]
fn the_default_port_may_be_named_in_the_host_header() {
    for (host, port, https, guest, sent) in [
        ("a.test", 443, true, "a.test:443", Some("a.test")),
        ("a.test", 443, true, "A.test", Some("a.test")),
        ("a.test", 80, false, "a.test:80", Some("a.test")),
        ("a.test", 8443, true, "a.test:8443", Some("a.test:8443")),
        ("::1", 80, false, "[::1]", Some("[::1]")),
        ("a.test", 8443, true, "a.test", None),
        ("a.test", 443, true, "a.test:80", None),
    ] {
        let pin = ResolvedPin {
            host: host.to_string(),
            port,
            pinned_ips: vec![],
        };
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static(guest));
        let result = host_header(&pin, https, &headers).ok();
        assert_eq!(result, sent.map(HeaderValue::from_static), "{host} {guest}");
    }
}

#[tokio::test(start_paused = true)]
async fn failed_address_starts_the_next_pin_immediately() {
    let addresses = [
        SocketAddr::from(([192, 0, 2, 1], 80)),
        SocketAddr::from(([192, 0, 2, 2], 80)),
    ];
    let (started_tx, mut started_rx) = mpsc::channel(2);
    let first_address = addresses[0];
    let connect = tokio::spawn(connect_ordered(addresses, move |address| {
        let started_tx = started_tx.clone();
        async move {
            let started_at = tokio::time::Instant::now();
            started_tx.send((address, started_at)).await.unwrap();
            if address == first_address {
                Err(std::io::Error::new(
                    ErrorKind::ConnectionRefused,
                    "first address",
                ))
            } else {
                Ok(address)
            }
        }
    }));

    let first = started_rx.recv().await.unwrap();
    let second = started_rx.recv().await.unwrap();
    assert_eq!(first.0, addresses[0]);
    assert_eq!(second.0, addresses[1]);
    assert_eq!(first.1, second.1, "a failure should skip the stagger");
    assert_eq!(connect.await.unwrap().unwrap(), addresses[1]);
}

#[tokio::test(start_paused = true)]
async fn failed_address_after_second_pending_starts_third_immediately() {
    let addresses = [
        SocketAddr::from(([192, 0, 2, 5], 80)),
        SocketAddr::from(([192, 0, 2, 6], 80)),
        SocketAddr::from(([192, 0, 2, 7], 80)),
    ];
    let (started_tx, mut started_rx) = mpsc::channel(3);
    let (first_fail_tx, first_fail_rx) = oneshot::channel();
    let first_address = addresses[0];
    let second_address = addresses[1];
    let mut first_fail_rx = Some(first_fail_rx);
    let connect = tokio::spawn(connect_ordered(addresses, move |address| {
        let started_tx = started_tx.clone();
        let fail_rx = if address == first_address {
            Some(first_fail_rx.take().unwrap())
        } else {
            None
        };
        async move {
            let started_at = tokio::time::Instant::now();
            started_tx.send((address, started_at)).await.unwrap();
            if let Some(fail_rx) = fail_rx {
                fail_rx.await.unwrap();
                Err(std::io::Error::new(
                    ErrorKind::ConnectionRefused,
                    "first address",
                ))
            } else if address == second_address {
                std::future::pending().await
            } else {
                Ok(address)
            }
        }
    }));

    let first = started_rx.recv().await.unwrap();
    assert_eq!(first.0, addresses[0]);
    tokio::time::advance(Duration::from_millis(250)).await;
    let second = started_rx.recv().await.unwrap();
    assert_eq!(second.0, addresses[1]);

    first_fail_tx.send(()).unwrap();
    let third = started_rx.recv().await.unwrap();
    assert_eq!(third.0, addresses[2]);
    assert_eq!(third.1, second.1, "a failure should skip the stagger");
    assert_eq!(connect.await.unwrap().unwrap(), addresses[2]);
}

#[tokio::test(start_paused = true)]
async fn pending_address_remains_active_after_the_next_starts_at_250ms() {
    let addresses = [
        SocketAddr::from(([192, 0, 2, 3], 80)),
        SocketAddr::from(([192, 0, 2, 4], 80)),
    ];
    let (started_tx, mut started_rx) = mpsc::channel(2);
    let (first_release_tx, first_release_rx) = oneshot::channel();
    let first_address = addresses[0];
    let mut first_release_rx = Some(first_release_rx);
    let connect = tokio::spawn(connect_ordered(addresses, move |address| {
        let started_tx = started_tx.clone();
        let release_rx = if address == first_address {
            Some(first_release_rx.take().unwrap())
        } else {
            None
        };
        async move {
            let started_at = tokio::time::Instant::now();
            started_tx.send((address, started_at)).await.unwrap();
            if let Some(release_rx) = release_rx {
                release_rx.await.unwrap();
                Ok(address)
            } else {
                std::future::pending().await
            }
        }
    }));

    let first = started_rx.recv().await.unwrap();
    assert_eq!(first.0, addresses[0]);
    tokio::time::advance(Duration::from_millis(249)).await;
    assert!(
        started_rx.try_recv().is_err(),
        "the next address started before the stagger elapsed"
    );

    tokio::time::advance(Duration::from_millis(1)).await;
    let second = started_rx.recv().await.unwrap();
    assert_eq!(second.0, addresses[1]);
    assert_eq!(second.1.duration_since(first.1), Duration::from_millis(250));
    first_release_tx.send(()).unwrap();
    assert_eq!(connect.await.unwrap().unwrap(), addresses[0]);
}

#[tokio::test]
async fn an_empty_post_announces_its_length() {
    let (head, _) = received(|addr| HttpRequest {
        method: "POST".into(),
        ..request(addr)
    })
    .await;
    assert_eq!(lines_with(&head, "content-length:"), ["content-length: 0"]);
}

#[tokio::test]
async fn url_credentials_become_basic_authorization() {
    let (head, _) = received(|addr| HttpRequest {
        url: format!("http://us%65r:p%40ss@{addr}/"),
        ..request(addr)
    })
    .await;
    // base64("user:p@ss")
    assert_eq!(
        lines_with(&head, "authorization:"),
        ["authorization: Basic dXNlcjpwQHNz"]
    );

    let (head, _) = received(|addr| HttpRequest {
        url: format!("http://user:pass@{addr}/"),
        headers: vec![("Authorization".into(), "Bearer t".into())],
        ..request(addr)
    })
    .await;
    assert_eq!(
        lines_with(&head, "authorization:"),
        ["authorization: Bearer t"]
    );
}

/// A listener on IPv4 loopback whose port refuses on IPv6 loopback: the second
/// socket holds the port without listening (absent when the host has no IPv6).
async fn listener_with_refusing_v6() -> (TcpListener, Option<TcpSocket>) {
    loop {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let Ok(holder) = TcpSocket::new_v6() else {
            return (listener, None);
        };
        match holder.bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
            Ok(()) => return (listener, Some(holder)),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {}
            Err(_) => return (listener, None),
        }
    }
}

#[tokio::test]
async fn only_the_validated_address_is_contacted() {
    // Finding 2c (DNS rebinding): the name does not resolve at all, so the
    // request can only reach the listener through the pin.
    let (listener, _refusing) = listener_with_refusing_v6().await;
    let port = listener.local_addr().unwrap().port();
    let pin = ResolvedPin {
        host: "pinned.invalid".to_string(),
        port,
        // The first address refuses; the next one is tried.
        pinned_ips: vec![
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ],
    };
    let prepared = prepare_request(HttpRequest {
        method: "GET".into(),
        url: format!("http://pinned.invalid:{port}/"),
        headers: vec![],
        body: vec![],
    })
    .unwrap();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (head, _) = read_request(&mut stream).await;
        stream.write_all(EMPTY_OK).await.unwrap();
        head
    };
    let gateway = HttpNetGateway::new(vec![]);
    let (result, head) = within("exchange", async {
        tokio::join!(gateway.send_pinned(prepared, &pin), server)
    })
    .await;
    assert_eq!(result.unwrap().status, 200);
    assert_eq!(
        lines_with(&head, "host:"),
        [format!("host: pinned.invalid:{port}")]
    );
}

#[tokio::test]
async fn an_empty_pin_is_refused() {
    let pin = ResolvedPin {
        host: "localhost".to_string(),
        port: 80,
        pinned_ips: vec![],
    };
    let prepared = prepare_request(HttpRequest {
        method: "GET".into(),
        url: "http://localhost/".into(),
        headers: vec![],
        body: vec![],
    })
    .unwrap();
    assert_transport_contains(
        HttpNetGateway::new(vec![])
            .send_pinned(prepared, &pin)
            .await,
        "no validated address",
    );
}

#[test]
fn proxy_environment_variables_are_ignored() {
    // Before the runtime starts its threads; nextest gives each test a process.
    for name in ["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"] {
        std::env::set_var(name, "http://127.0.0.1:1");
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let response = runtime
        .block_on(serve_response(EMPTY_OK.to_vec(), 16))
        .unwrap();
    assert_eq!(response.status, 200);
}
