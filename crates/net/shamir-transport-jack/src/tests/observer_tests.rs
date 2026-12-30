use std::io::Write;
use std::net::TcpStream as BlockingTcpStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use mcp_jack::client::{HttpRequest, Transport, TransportError};

use super::integration_support::{make_client_with_transport, required_limits, start_server};
use crate::{JackEncryption, JackServerEvent, JackTimeoutPhase};

struct HeldReplyTransport {
    addr: std::net::SocketAddr,
    ready: Sender<()>,
    release: std::sync::Mutex<Receiver<()>>,
}

impl Transport for HeldReplyTransport {
    fn round_trip(
        &self,
        request: HttpRequest,
    ) -> Result<mcp_jack::client::HttpResponse, TransportError> {
        let mut socket = BlockingTcpStream::connect_timeout(&self.addr, Duration::from_secs(2))
            .map_err(|error| TransportError::Transport(error.to_string()))?;
        write!(
            socket,
            "{} /mcp HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            request.method,
            self.addr,
            request.body.len()
        )
        .and_then(|_| {
            for (name, value) in request.headers {
                write!(socket, "{name}: {value}\r\n")?;
            }
            socket.write_all(b"\r\n")
        })
        .and_then(|_| socket.write_all(&request.body))
        .map_err(|error| TransportError::Transport(error.to_string()))?;
        self.ready
            .send(())
            .map_err(|error| TransportError::Transport(error.to_string()))?;
        self.release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(15))
            .map_err(|error| TransportError::Transport(error.to_string()))?;
        Err(TransportError::Transport(
            "test peer held socket without reading".to_owned(),
        ))
    }
}

#[tokio::test]
async fn write_deadline_is_observed_for_signed_large_reply_to_nonreading_peer() {
    let mut limits = required_limits();
    limits.max_response_bytes = 12 * 1024 * 1024;
    limits.write_timeout = Duration::from_millis(100);
    let reply = format!("{{\"data\":\"{}\"}}", "z".repeat(8 * 1024 * 1024)).into_bytes();
    let server = start_server(
        [51; 32],
        limits,
        JackEncryption::Optional,
        Some(reply),
        Duration::ZERO,
        None,
    )
    .await;
    let (release_tx, release_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let transport = Arc::new(HeldReplyTransport {
        addr: server.addr,
        ready: ready_tx,
        release: std::sync::Mutex::new(release_rx),
    });
    let client = make_client_with_transport(
        &server,
        Arc::clone(&server.signer),
        "https://jack.test/mcp",
        mcp_jack::encryption::Encryption::Off,
        transport,
    )
    .await;
    let call = tokio::task::spawn_blocking(move || client.call_tool_raw_str("request", Some("{}")));
    tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(15)).unwrap())
        .await
        .unwrap();
    server
        .wait_for_event(JackServerEvent::Timeout(JackTimeoutPhase::Write))
        .await;
    assert_eq!(server.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    release_tx.send(()).unwrap();
    assert!(call.await.unwrap().is_err());
    server.stop().await;
}
