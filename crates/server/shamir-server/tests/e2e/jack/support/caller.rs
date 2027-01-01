//! An agent with a login key: the client of the mcp-jack SDK over a socket.
//!
//! Its requests are JSON text and not built: the named form that a caller writes
//! is what goes through the listener, and the builders of Rust do not write it.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::Value;
use shamir_transport_jack::mcp_jack::client::transport::{
    HttpRequest, HttpResponse, Transport, TransportError,
};
use shamir_transport_jack::mcp_jack::client::{
    Client, ClientEra, ClientError, InMemorySigner, RpcClientBuilder,
};
use shamir_transport_jack::mcp_jack::encryption::Encryption;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::program::{AUDIENCE, PATIENCE};

/// One connection for each request, read until the server closes it.
struct Line {
    /// The SDK asks for an answer on a blocking thread.
    runtime: Handle,
    /// Cancelled by [`Caller::hang_up`]. A blocking read could not be ended: on
    /// Windows it goes on when another thread shuts its socket down.
    given_up: CancellationToken,
}

impl Transport for Line {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.runtime
            .block_on(async {
                tokio::select! {
                    answer = timeout(PATIENCE, exchange(&request)) => {
                        answer.map_err(|_| format!("no answer within {PATIENCE:?}"))?
                    }
                    // The connection goes with the request, which closes it.
                    () = self.given_up.cancelled() => Err("the caller has hung up".into()),
                }
            })
            .map_err(|error: Box<dyn Error>| TransportError::Transport(error.to_string()))
    }
}

async fn exchange(request: &HttpRequest) -> Result<HttpResponse, Box<dyn Error>> {
    let (host, path) = request
        .url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or("not a plain HTTP URL with a path")?;
    let mut stream = TcpStream::connect(host).await?;
    let mut head = format!("{} /{path} HTTP/1.1\r\nhost: {host}\r\n", request.method);
    for (name, value) in &request.headers {
        if !name.eq_ignore_ascii_case("host") {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str(&format!("content-length: {}\r\n\r\n", request.body.len()));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&request.body).await?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    parse(&answer)
}

fn parse(answer: &[u8]) -> Result<HttpResponse, Box<dyn Error>> {
    let end = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("the connection was closed without an answer")?;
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
    let body = answer[end + 4..].to_vec();
    Ok(HttpResponse::new(status, headers, body))
}

#[derive(Clone)]
pub(in crate::jack) struct Caller {
    client: Arc<Client>,
    given_up: CancellationToken,
}

impl Caller {
    /// The holder of the login key `seed`, who trusts the answers of `server_key`
    /// only and encrypts, as the listener demands by default.
    pub(super) fn new(listener: SocketAddr, seed: [u8; 32], server_key: [u8; 32]) -> Self {
        let given_up = CancellationToken::new();
        let line = Line {
            runtime: Handle::current(),
            given_up: given_up.clone(),
        };
        let signer = InMemorySigner::from_seed(&seed).expect("a login key");
        let client = RpcClientBuilder::new(
            format!("http://{listener}/mcp"),
            AUDIENCE,
            Arc::new(signer),
            server_key,
            Arc::new(line),
        )
        .encryption(Encryption::Required)
        .try_build()
        .expect("a client of mcp-jack")
        .with_era(ClientEra::Legacy);
        Self {
            client: Arc::new(client),
            given_up,
        }
    }

    pub(in crate::jack) async fn try_ask(&self, request: &str) -> Result<Value, ClientError> {
        let client = Arc::clone(&self.client);
        let request = request.to_owned();
        let call = move || client.call_tool_raw_str("request", Some(&request));
        tokio::task::spawn_blocking(call).await.expect("the call")
    }

    /// The named reply to one named request.
    pub(in crate::jack) async fn ask(&self, request: &str) -> Value {
        match self.try_ask(request).await {
            Ok(reply) => reply,
            Err(error) => panic!("no reply to {request}: {error}"),
        }
    }

    /// The reply to a batch on `db`, given its `queries`.
    pub(in crate::jack) async fn try_batch(&self, db: &str, queries: &str) -> Value {
        self.ask(&format!(
            r#"{{
                "op": "execute",
                "query_version": 5,
                "db": "{db}",
                "batch": {{"id": 1, "queries": {queries}}}
            }}"#
        ))
        .await
    }

    /// The results of a batch on the database `app` that is not refused.
    pub(in crate::jack) async fn batch(&self, queries: &str) -> Value {
        let mut reply = self.try_batch("app", queries).await;
        assert_eq!(reply["kind"], "batch", "{queries}: {reply}");
        reply["response"]["results"].take()
    }

    /// Begin a transaction on `app.main`; returns its handle.
    pub(in crate::jack) async fn begin(&self, isolation: &str) -> u64 {
        let reply = self
            .ask(&format!(
                r#"{{
                    "op": "tx_begin",
                    "query_version": 5,
                    "db": "app",
                    "repo": "main",
                    "isolation": "{isolation}"
                }}"#
            ))
            .await;
        assert_eq!(reply["kind"], "tx_opened", "{reply}");
        reply["tx_handle"].as_u64().expect("a small handle")
    }

    /// The results of one step of a transaction.
    pub(in crate::jack) async fn step(&self, handle: u64, queries: &str) -> Value {
        let mut reply = self
            .ask(&format!(
                r#"{{
                    "op": "tx_execute",
                    "query_version": 5,
                    "db": "app",
                    "tx_handle": {handle},
                    "batch": {{"id": 1, "queries": {queries}}}
                }}"#
            ))
            .await;
        assert_eq!(reply["kind"], "tx_batch", "{queries}: {reply}");
        reply["response"]["results"].take()
    }

    pub(in crate::jack) async fn commit(&self, handle: u64) -> Value {
        self.ask(&format!(
            r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#
        ))
        .await
    }

    pub(in crate::jack) async fn roll_back(&self, handle: u64) {
        let reply = self
            .ask(&format!(
                r#"{{"op": "tx_rollback", "db": "app", "tx_handle": {handle}}}"#
            ))
            .await;
        assert_eq!(reply["kind"], "tx_rolled_back", "{reply}");
    }

    /// Close the connection of the request that waits for its answer, as a client
    /// does that waits no longer. What was sent is sent. This caller asks nothing
    /// afterwards.
    pub(in crate::jack) fn hang_up(&self) {
        self.given_up.cancel();
    }
}

/// The records of one operation of a batch.
pub(in crate::jack) fn rows<'v>(results: &'v Value, alias: &str) -> &'v Vec<Value> {
    results[alias]["records"]
        .as_array()
        .unwrap_or_else(|| panic!("no records of {alias}: {results}"))
}

/// A refusal with this code that says that nothing is in effect.
pub(in crate::jack) fn assert_refused(reply: &Value, code: &str) {
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], code, "{reply}");
    assert_eq!(reply["outcome"], "not_applied", "{reply}");
}
