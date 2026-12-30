//! The client of the mcp-jack SDK over a loopback socket.
//!
//! The requests of these tests are JSON text and not built: the named form that a
//! caller writes is what they are about.

use std::error::Error;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use shamir_transport_jack::mcp_jack::client::transport::{
    HttpRequest, HttpResponse, Transport, TransportError,
};
use shamir_transport_jack::mcp_jack::client::{
    Client, ClientEra, ClientError, InMemorySigner, RpcClientBuilder,
};
use shamir_transport_jack::mcp_jack::encryption::Encryption;

/// Only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// One request per connection, read until the server closes it. After
/// `patience_ms` without an answer it closes the connection.
struct Loopback {
    patience_ms: Arc<AtomicU64>,
}

impl Transport for Loopback {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let patience = Duration::from_millis(self.patience_ms.load(Ordering::SeqCst));
        exchange(&request, patience).map_err(|error| TransportError::Transport(error.to_string()))
    }
}

fn exchange(request: &HttpRequest, patience: Duration) -> Result<HttpResponse, Box<dyn Error>> {
    let (host, path) = request
        .url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or("not a plain HTTP URL with a path")?;
    let mut stream = TcpStream::connect(host)?;
    stream.set_read_timeout(Some(patience))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut head = format!("{} /{path} HTTP/1.1\r\nhost: {host}\r\n", request.method);
    for (name, value) in &request.headers {
        if !name.eq_ignore_ascii_case("host") {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str(&format!("content-length: {}\r\n\r\n", request.body.len()));
    stream.write_all(head.as_bytes())?;
    stream.write_all(&request.body)?;

    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let end = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("the answer has no head")?;
    let head = std::str::from_utf8(&answer[..end])?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .ok_or("the answer has no status")?
        .parse()?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
        .collect();
    Ok(HttpResponse::new(
        status,
        headers,
        answer[end + 4..].to_vec(),
    ))
}

/// A caller with one login key.
#[derive(Clone)]
pub(in crate::engine::server::jack::tests) struct JackClient {
    client: Arc<Client>,
    patience_ms: Arc<AtomicU64>,
}

impl JackClient {
    /// Pins `answer_key` and encrypts, as the listener demands by default.
    pub(in crate::engine::server::jack::tests) async fn new(
        addr: SocketAddr,
        audience: &str,
        seed: [u8; 32],
        answer_key: [u8; 32],
    ) -> Self {
        let audience = audience.to_owned();
        let patience_ms = Arc::new(AtomicU64::new(PATIENCE.as_millis() as u64));
        let transport = Arc::new(Loopback {
            patience_ms: Arc::clone(&patience_ms),
        });
        let client = tokio::task::spawn_blocking(move || {
            let signer = Arc::new(InMemorySigner::from_seed(&seed).expect("signer"));
            RpcClientBuilder::new(
                format!("http://{addr}/mcp"),
                audience,
                signer,
                answer_key,
                transport,
            )
            .encryption(Encryption::Required)
            .try_build()
            .expect("client")
            .with_era(ClientEra::Legacy)
        });
        Self {
            client: Arc::new(client.await.expect("build client")),
            patience_ms,
        }
    }

    /// Send `request` and give up at once. The connection is closed then; what
    /// was sent is sent.
    pub(in crate::engine::server::jack::tests) async fn give_up(&self, request: &str) {
        self.patience_ms.store(1, Ordering::SeqCst);
        let given_up = self.try_ask(request).await;
        self.patience_ms
            .store(PATIENCE.as_millis() as u64, Ordering::SeqCst);
        assert!(given_up.is_err(), "answered before the caller gave up");
    }

    pub(in crate::engine::server::jack::tests) async fn try_ask(
        &self,
        request: &str,
    ) -> Result<Value, ClientError> {
        let client = Arc::clone(&self.client);
        let request = request.to_owned();
        let call = move || client.call_tool_raw_str("request", Some(&request));
        tokio::task::spawn_blocking(call).await.expect("call")
    }

    /// The named reply to one named request.
    pub(in crate::engine::server::jack::tests) async fn ask(&self, request: &str) -> Value {
        match self.try_ask(request).await {
            Ok(reply) => reply,
            Err(error) => panic!("no reply to {request}: {error}"),
        }
    }

    /// The reply to a batch on database `app`, given its `queries`.
    pub(in crate::engine::server::jack::tests) async fn batch(&self, queries: &str) -> Value {
        self.ask(&format!(
            r#"{{
                "op": "execute",
                "query_version": 5,
                "db": "app",
                "batch": {{"id": 1, "queries": {queries}}}
            }}"#
        ))
        .await
    }
}

/// The records of one operation of a batch reply.
pub(in crate::engine::server::jack::tests) fn rows<'v>(
    reply: &'v Value,
    alias: &str,
) -> &'v Vec<Value> {
    reply["response"]["results"][alias]["records"]
        .as_array()
        .unwrap_or_else(|| panic!("no records of {alias}: {reply}"))
}

/// A refusal of the listener before anything ran, with this code.
pub(in crate::engine::server::jack::tests) fn assert_not_applied(reply: &Value, code: &str) {
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], code, "{reply}");
    assert_eq!(reply["fault"]["code"], code, "{reply}");
    assert_eq!(reply["outcome"], "not_applied", "{reply}");
    assert!(reply["request_id"].is_u64(), "{reply}");
}
