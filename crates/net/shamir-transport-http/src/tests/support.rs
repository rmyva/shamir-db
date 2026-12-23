//! Shared helpers for the HTTP transport test suite (no tests here).

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ServerConfig};
use shamir_connect::common::credential::{HolderProof, HolderSigner};
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::layout::{
    encode_authorization_header, encode_rest_proof_header, REST_CONTENT_TYPE,
};
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_transport_tcp::tls::{
    generate_self_signed_server_cert, make_client_config_app_authenticated,
    make_server_config_from_pem, AppLayerServerAuth,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

use crate::dispatch::{
    RestConnectionGate, RestDispatchError, RestDispatchFuture, RestDispatcher, RestHeld,
    RestPendingRequest, RestReply, RestRequestHead, RestSessionVerifier, RestVerifyError,
    VerifiedRestSession,
};
use crate::server::RestServeError;
use crate::RestServerConfig;

/// Pair of header name and value.
pub(crate) fn header(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

/// Serialize a complete HTTP/1.1 request (head + body).
pub(crate) fn http_request(
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(format!("{method} {target} HTTP/1.1\r\n").as_bytes());
    for (name, value) in headers {
        raw.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    raw.extend_from_slice(body);
    raw
}

/// Header set that would pass framing validation before signature checks.
pub(crate) fn signed_stub_headers(body_len: usize) -> Vec<(String, String)> {
    vec![
        header("Host", "api.example:8443"),
        header("Content-Type", REST_CONTENT_TYPE),
        header(
            "Authorization",
            &encode_authorization_header(&SessionHandle::from_bytes([0x44; 32])),
        ),
        header(
            "X-Shamir-Rest-Nonce",
            &RestNonce::from_bytes([0x33; 32]).to_wire_string(),
        ),
        header(
            "X-Shamir-Proof",
            &encode_rest_proof_header(&HolderProof::Mac([0x22; 32])),
        ),
        header("X-Shamir-Request-Id", "7"),
        header("Content-Length", &body_len.to_string()),
    ]
}

/// Cached TLS keypair used by every server-booting test.
static TLS_PAIR: OnceLock<(Arc<ServerConfig>, Arc<ClientConfig>)> = OnceLock::new();

/// Self-signed server config + app-authenticated client config, cached once.
pub(crate) fn tls_pair() -> (Arc<ServerConfig>, Arc<ClientConfig>) {
    let pair = TLS_PAIR.get_or_init(|| {
        let (cert, key) = generate_self_signed_server_cert(vec!["localhost".to_owned()]).unwrap();
        let server = make_server_config_from_pem(&cert, &key).unwrap();
        let client =
            make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
        (server, client)
    });
    (Arc::clone(&pair.0), Arc::clone(&pair.1))
}

/// A running REST server on an ephemeral local port.
pub(crate) struct TestServer {
    /// Bound listener address.
    pub(crate) addr: SocketAddr,
    /// Client TLS configuration accepting the self-signed cert.
    pub(crate) client_config: Arc<ClientConfig>,
    shutdown: CancellationToken,
    task: JoinHandle<Result<(), RestServeError>>,
}

/// Gate that serves every connection.
pub(crate) struct OpenGate;

impl RestConnectionGate for OpenGate {
    fn admit(&self, _peer: IpAddr) -> Option<RestHeld> {
        Some(Box::new(()))
    }
}

/// Bind `127.0.0.1:0`, serve until stopped, and return the handle.
pub(crate) async fn spawn_server(
    config: RestServerConfig,
    verifier: Arc<dyn RestSessionVerifier>,
    dispatcher: Arc<dyn RestDispatcher>,
) -> TestServer {
    spawn_gated_server(config, verifier, dispatcher, Arc::new(OpenGate)).await
}

/// [`spawn_server`] behind `gate`.
pub(crate) async fn spawn_gated_server(
    config: RestServerConfig,
    verifier: Arc<dyn RestSessionVerifier>,
    dispatcher: Arc<dyn RestDispatcher>,
    gate: Arc<dyn RestConnectionGate>,
) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_tls, client_tls) = tls_pair();
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let config = Arc::new(config);
    let task = tokio::spawn(crate::serve(
        listener, server_tls, config, verifier, dispatcher, gate, token,
    ));
    TestServer {
        addr,
        client_config: client_tls,
        shutdown,
        task,
    }
}

impl TestServer {
    /// Open a TLS client connection to the test server.
    pub(crate) async fn connect(&self) -> TlsStream<TcpStream> {
        let connector = TlsConnector::from(Arc::clone(&self.client_config));
        let server_name = ServerName::try_from("localhost").unwrap();
        let tcp = TcpStream::connect(self.addr).await.unwrap();
        connector.connect(server_name, tcp).await.unwrap()
    }

    /// Cancel the server and assert it drained cleanly.
    pub(crate) async fn stop(self) {
        self.shutdown.cancel();
        timeout(Duration::from_secs(5), self.task)
            .await
            .expect("server stop timed out")
            .expect("server task panicked")
            .expect("serve returned error");
    }
}

/// Write `bytes`, then read the full response until EOF.
pub(crate) async fn send_and_read(stream: &mut TlsStream<TcpStream>, bytes: &[u8]) -> Vec<u8> {
    stream.write_all(bytes).await.unwrap();
    stream.flush().await.unwrap();
    let mut response = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("response read timeout")
        .unwrap();
    response
}

/// A parsed HTTP response (status line, headers, body).
pub(crate) struct ParsedResponse {
    /// Numeric status code.
    pub(crate) status: u16,
    /// Lowercase-name header pairs.
    pub(crate) headers: Vec<(String, String)>,
    /// Exact body bytes.
    pub(crate) body: Vec<u8>,
}

impl ParsedResponse {
    /// First value of a lower-case header name.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Parse a raw response, asserting the declared content length matches.
pub(crate) fn parse_response(raw: &[u8]) -> ParsedResponse {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response head terminator");
    let (head, body) = raw.split_at(split + 4);
    let text = std::str::from_utf8(head).expect("response head is UTF-8");
    let mut lines = text.split("\r\n");
    let status_line = lines.next().expect("response status line");
    let prefix = "HTTP/1.1 ";
    assert!(status_line.starts_with(prefix), "bad status line");
    let status: u16 = status_line[prefix.len()..]
        .split(' ')
        .next()
        .expect("status code")
        .parse()
        .expect("numeric status code");
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').expect("response header colon");
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    if let Some((_, length)) = headers.iter().find(|(name, _)| name == "content-length") {
        assert_eq!(body.len(), length.parse::<usize>().unwrap(), "body length");
    }
    ParsedResponse {
        status,
        headers,
        body: body.to_vec(),
    }
}

/// Connect, send raw bytes and parse the response.
pub(crate) async fn send(server: &TestServer, raw: &[u8]) -> ParsedResponse {
    let mut stream = server.connect().await;
    let response = send_and_read(&mut stream, raw).await;
    parse_response(&response)
}

/// A session row and admission slot for stubs that skip real verification.
struct StubSession {
    families: SessionFamilyStore,
    handle: SessionHandle,
    session: Arc<Session>,
}

impl StubSession {
    fn new() -> Self {
        let families = SessionFamilyStore::new();
        let holder = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x41; 32]));
        let handle = families
            .open_family(
                NewFamily {
                    user_id: [0x02; 16],
                    credential_id: "kid-test".to_owned(),
                    credential_epoch: 1,
                    audience: "rest:api.example:8443".to_owned(),
                    origin: None,
                    binding: SessionBindingProfile::new(
                        "tcp".to_owned(),
                        TransportKind::Tcp,
                        BindingMode::TlsExporter,
                        [0; 32],
                    ),
                    holder: holder.verifying(),
                },
                1,
            )
            .unwrap()
            .handle;
        let session = Arc::new(Session::new(
            [0x02; 16],
            "stub".to_owned(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            1,
        ));
        Self {
            families,
            handle,
            session,
        }
    }

    fn verified(&self) -> VerifiedRestSession {
        VerifiedRestSession {
            session: Arc::clone(&self.session),
            admission: self.families.admit(&self.handle, 1).unwrap(),
        }
    }
}

/// Session verifier stub: accepts everything or refuses with a fixed error at
/// admission, before any body is read.
pub(crate) struct AcceptVerifier {
    error: Option<RestVerifyError>,
    calls: AtomicUsize,
    stub: Arc<StubSession>,
}

impl AcceptVerifier {
    /// Accept every presented request.
    pub(crate) fn accepting() -> Self {
        Self {
            error: None,
            calls: AtomicUsize::new(0),
            stub: Arc::new(StubSession::new()),
        }
    }

    /// Reject every presented request with `error`.
    pub(crate) fn with_error(error: RestVerifyError) -> Self {
        Self {
            error: Some(error),
            ..Self::accepting()
        }
    }

    /// Number of admissions asked for.
    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }
}

struct StubPending(Arc<StubSession>);

impl RestPendingRequest for StubPending {
    fn verify(
        self: Box<Self>,
        _body_sha256: [u8; 32],
        _now_ns: u64,
    ) -> Result<VerifiedRestSession, RestVerifyError> {
        Ok(self.0.verified())
    }
}

impl RestSessionVerifier for AcceptVerifier {
    fn admit(
        &self,
        _head: RestRequestHead,
        _now_ns: u64,
    ) -> Result<Box<dyn RestPendingRequest>, RestVerifyError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        match self.error {
            Some(error) => Err(error),
            None => Ok(Box::new(StubPending(Arc::clone(&self.stub)))),
        }
    }
}

/// Dispatcher stub: records `(request_id, body)` and replies or fails.
pub(crate) struct RecordingDispatcher {
    reply: Vec<u8>,
    error: Option<RestDispatchError>,
    seen: Mutex<Vec<(u32, Vec<u8>)>>,
}

impl RecordingDispatcher {
    /// Reply with `reply` bytes to every dispatch.
    pub(crate) fn replying(reply: Vec<u8>) -> Self {
        Self {
            reply,
            error: None,
            seen: Mutex::new(Vec::new()),
        }
    }

    /// Fail every dispatch with `error`.
    pub(crate) fn failing(error: RestDispatchError) -> Self {
        Self {
            reply: Vec::new(),
            error: Some(error),
            seen: Mutex::new(Vec::new()),
        }
    }

    /// Snapshot of every recorded `(request_id, body)` pair.
    pub(crate) fn seen(&self) -> Vec<(u32, Vec<u8>)> {
        self.seen.lock().unwrap().clone()
    }
}

impl RestDispatcher for RecordingDispatcher {
    fn dispatch<'a>(
        &'a self,
        _session: &'a VerifiedRestSession,
        request_id: u32,
        body: &'a [u8],
    ) -> RestDispatchFuture<'a> {
        self.seen.lock().unwrap().push((request_id, body.to_vec()));
        let result = match self.error {
            Some(error) => Err(error),
            None => Ok(RestReply::new(self.reply.clone())),
        };
        Box::pin(std::future::ready(result))
    }
}
