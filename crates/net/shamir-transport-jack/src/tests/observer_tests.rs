//! Production connection admission and pre-body refusal regressions.

use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response};
use http_body_util::Full;
use mcp_jack::client::{InMemorySigner, RpcClientBuilder, Signer};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tower::service_fn;

use super::integration_support::{
    make_client_with_transport, required_limits, start_server, start_server_options, Control,
};
use super::loopback_transport::LoopbackHttpTransport;
use crate::server::{serve_at_start, serve_connection, write_deadline_channel};
use crate::{
    JackAuthenticationRefusal, JackConnectionGate, JackDispatchFuture, JackDispatcher,
    JackEncryption, JackKey, JackKeyStore, JackReply, JackServeDeps, JackServerEvent,
    JackServerObserver,
};

struct RecordingObserver(Arc<std::sync::Mutex<Vec<JackServerEvent>>>);
impl JackServerObserver for RecordingObserver {
    fn on_event(&self, event: JackServerEvent) {
        self.0.lock().unwrap().push(event);
    }
}

fn wall_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn syntactically_valid_auth() -> String {
    format!(
        "v1 kid={},ts=1,nonce={},sig={}",
        mcp_jack::encoding::encode_b64url(&[1; 32]),
        mcp_jack::encoding::encode_b64url(&[2; 16]),
        mcp_jack::encoding::encode_b64url(&[3; 64])
    )
}

/// Sends only a request head; this deadline detects body reads before refusal.
async fn status_without_body(addr: std::net::SocketAddr, method: &str, headers: &str) -> u16 {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    socket
        .write_all(
            format!("{method} /mcp HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{headers}\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
        .await
        .expect("server waited for a request body instead of refusing from headers")
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[tokio::test]
async fn method_auth_and_body_limit_refusals_precede_body_reading() {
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
    assert_eq!(
        status_without_body(server.addr, "GET", "Content-Length: 1000\r\n").await,
        405
    );
    assert_eq!(
        status_without_body(server.addr, "POST", "Content-Length: 1000\r\n").await,
        401
    );
    let duplicate = format!(
        "Jack-Auth: {}\r\nJack-Auth: {}\r\nContent-Length: 1000\r\n",
        syntactically_valid_auth(),
        syntactically_valid_auth()
    );
    assert_eq!(
        status_without_body(server.addr, "POST", &duplicate).await,
        401
    );
    assert_eq!(
        status_without_body(
            server.addr,
            "POST",
            "Jack-Auth: malformed\r\nContent-Length: 1000\r\n"
        )
        .await,
        401
    );
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Missing,
        ))
        .await;
    server
        .wait_for_event(JackServerEvent::AuthenticationRefused(
            JackAuthenticationRefusal::Malformed,
        ))
        .await;
    assert_eq!(
        status_without_body(
            server.addr,
            "POST",
            &format!(
                "Jack-Auth: {}\r\nContent-Length: 33\r\n",
                syntactically_valid_auth()
            )
        )
        .await,
        413
    );
    server.wait_for_event(JackServerEvent::BodyLimit).await;
    server.stop().await;
}

#[tokio::test]
async fn connection_permit_precedes_per_address_admission() {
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
    server.attempted.notified().await;
    let second = TcpStream::connect(server.addr).await.unwrap();
    server
        .wait_for_event(JackServerEvent::ConnectionLimit)
        .await;
    drop((first, second));
    server.stop().await;
}

#[tokio::test]
async fn shared_buffer_charge_remains_until_reply_construction() {
    let mut limits = required_limits();
    limits.max_body_bytes = 4096;
    limits.max_buffered_bytes = 4096;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let server = start_server_options(
        [64; 32],
        limits,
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
    let statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = Arc::new(super::integration_support::StatusRecordingTransport {
        statuses: Arc::clone(&statuses),
    });
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        "https://jack.test/mcp",
        mcp_jack::encryption::Encryption::Off,
        recorder,
    )
    .await;
    let arguments = format!("{{\"padding\":\"{}\"}}", "x".repeat(3800));
    let first_client = Arc::clone(&client);
    let first_arguments = arguments.clone();
    let first = tokio::task::spawn_blocking(move || {
        first_client.call_tool_raw_str("request", Some(&first_arguments))
    });
    super::integration_support::wait_for_notify(&entered).await;
    let second_client = Arc::clone(&client);
    let second_arguments = arguments.clone();
    let _ = tokio::task::spawn_blocking(move || {
        second_client.call_tool_raw_str("request", Some(&second_arguments))
    })
    .await
    .unwrap();
    assert_eq!(statuses.lock().unwrap().last().copied(), Some(503));
    server.wait_for_event(JackServerEvent::BufferLimit).await;
    release.notify_one();
    assert!(first.await.unwrap().is_ok());
    server.wait_for_event(JackServerEvent::Served).await;
    let _ =
        tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some(&arguments)))
            .await
            .unwrap();
    assert_eq!(statuses.lock().unwrap().last().copied(), Some(200));
    server.stop().await;
}

struct TestKeys(Arc<dyn Signer>);
impl JackKeyStore for TestKeys {
    fn lookup(&self, key_id: &str) -> Option<JackKey> {
        (key_id == self.0.kid()).then(|| JackKey {
            key_id: key_id.to_owned(),
            public_key: self.0.public_key(),
            user_name: "alice".to_owned(),
        })
    }
}
struct AdmitAll;
impl JackConnectionGate for AdmitAll {
    fn admit(&self, _peer: IpAddr) -> Option<Box<dyn Send + 'static>> {
        Some(Box::new(()))
    }
}
struct EchoDispatch;
impl JackDispatcher for EchoDispatch {
    fn dispatch<'a>(
        &'a self,
        _verified_key_id: &'a str,
        arguments: &'a [u8],
    ) -> JackDispatchFuture<'a> {
        Box::pin(async move {
            Ok(JackReply {
                json: arguments.to_vec(),
            })
        })
    }
}

#[tokio::test]
async fn optional_mode_enforces_start_plus_thirty_at_nonce_boundary() {
    let start = wall_seconds() - 31;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let observer_events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let config = Arc::new(
        crate::JackServerConfig::new(addr, "https://jack.test/mcp", JackEncryption::Optional)
            .unwrap()
            .with_observer(Arc::new(RecordingObserver(Arc::clone(&observer_events)))),
    );
    let signer: Arc<dyn Signer> = Arc::new(InMemorySigner::from_seed(&[65; 32]).unwrap());
    let server_key = mcp_jack::user_key::ServerSigningKey::from_seed(&[66; 32])
        .unwrap()
        .public_key();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(serve_at_start(
        listener,
        config,
        JackServeDeps {
            keys: Arc::new(TestKeys(Arc::clone(&signer))),
            dispatcher: Arc::new(EchoDispatch),
            gate: Arc::new(AdmitAll),
        },
        [66; 32],
        shutdown.clone(),
        start,
    ));
    let call_at = |timestamp: i64| {
        let signer = Arc::clone(&signer);
        let server_key = server_key;
        let url = format!("http://{addr}/mcp");
        tokio::task::spawn_blocking(move || {
            let client = RpcClientBuilder::new(
                url,
                "https://jack.test/mcp",
                signer,
                server_key,
                Arc::new(LoopbackHttpTransport),
            )
            .encryption(mcp_jack::encryption::Encryption::Off)
            .clock(Arc::new(move || timestamp))
            .try_build()
            .unwrap()
            .with_era(mcp_jack::client::ClientEra::Legacy);
            client.call_tool_raw_str("request", Some("{}"))
        })
    };
    assert!(call_at(start + 29).await.unwrap().is_err());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if observer_events
                .lock()
                .unwrap()
                .contains(&JackServerEvent::AuthenticationRefused(
                    JackAuthenticationRefusal::Unavailable,
                ))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Optional pre-start request was not refused");
    assert!(call_at(start + 30).await.unwrap().is_ok());
    shutdown.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn duplex_small_buffer_write_timeout_uses_generic_connection_driver() {
    let limits = crate::JackLimits {
        write_timeout: Duration::from_millis(100),
        ..required_limits()
    };
    let (mut peer, server_stream) = tokio::io::duplex(32);
    let (deadline_tx, deadline_rx) = write_deadline_channel();
    let write_timeout = limits.write_timeout;
    let outcome = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let service =
        service_fn(move |_request: Request<hyper::body::Incoming>| {
            let deadline_tx = deadline_tx.clone();
            async move {
                deadline_tx.send_replace(Some(tokio::time::Instant::now() + write_timeout));
                Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(
                    vec![b'x'; 8 * 1024 * 1024],
                ))))
            }
        });
    let mut task = tokio::spawn(serve_connection(
        server_stream,
        service,
        limits,
        CancellationToken::new(),
        Arc::clone(&outcome),
        deadline_rx,
    ));
    peer.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("generic driver did not stop blocked write")
        .unwrap();
    assert_eq!(outcome.load(Ordering::Acquire), 19);
}
