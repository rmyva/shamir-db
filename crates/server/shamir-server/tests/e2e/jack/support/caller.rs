//! An agent with a login key: the client of the mcp-jack SDK over a socket.
//!
//! Its requests are JSON text and not built: the named form that a caller writes
//! is what goes through the listener, and the builders of Rust do not write it.

use std::error::Error;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use shamir_transport_jack::mcp_jack::client::transport::{
    HttpRequest, HttpResponse, Transport, TransportError,
};
use shamir_transport_jack::mcp_jack::client::{
    Client, ClientEra, ClientError, InMemorySigner, RpcClientBuilder,
};
use shamir_transport_jack::mcp_jack::encryption::Encryption;

use super::program::{AUDIENCE, PATIENCE};

/// One connection for each request, read until the server closes it.
#[derive(Default)]
struct Line {
    /// The connection of the request that waits for its answer. Taken once for a
    /// request and once by [`Caller::hang_up`], so nobody waits for the lock.
    open: Mutex<Option<TcpStream>>,
}

impl Transport for Line {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.exchange(&request)
            .map_err(|error| TransportError::Transport(error.to_string()))
    }
}

impl Line {
    fn exchange(&self, request: &HttpRequest) -> Result<HttpResponse, Box<dyn Error>> {
        let (host, path) = request
            .url
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/'))
            .ok_or("not a plain HTTP URL with a path")?;
        let mut stream = TcpStream::connect(host)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        self.keep(Some(stream.try_clone()?));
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
        let read = stream.read_to_end(&mut answer);
        self.keep(None);
        read.map_err(|error| format!("no answer within {PATIENCE:?}: {error}"))?;
        parse(&answer)
    }

    /// Returns the connection that stood here.
    fn keep(&self, stream: Option<TcpStream>) -> Option<TcpStream> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *open, stream)
    }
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
    line: Arc<Line>,
}

impl Caller {
    /// The holder of the login key `seed`, who trusts the answers of `server_key`
    /// only and encrypts, as the listener demands by default.
    pub(super) fn new(listener: SocketAddr, seed: [u8; 32], server_key: [u8; 32]) -> Self {
        let line = Arc::new(Line::default());
        let signer = InMemorySigner::from_seed(&seed).expect("a login key");
        let client = RpcClientBuilder::new(
            format!("http://{listener}/mcp"),
            AUDIENCE,
            Arc::new(signer),
            server_key,
            Arc::clone(&line) as Arc<dyn Transport>,
        )
        .encryption(Encryption::Required)
        .try_build()
        .expect("a client of mcp-jack")
        .with_era(ClientEra::Legacy);
        Self {
            client: Arc::new(client),
            line,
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
    /// does that waits no longer. What was sent is sent.
    pub(in crate::jack) fn hang_up(&self) {
        let waiting = self.line.keep(None).expect("a request waits");
        waiting
            .shutdown(Shutdown::Both)
            .expect("close the connection");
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
