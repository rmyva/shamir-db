use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mcp_jack::auth_header::{format_request_auth, RequestAuth};
use mcp_jack::client::{
    random_nonce, sign_request,
    transport::{HttpRequest, HttpResponse, SigningTransport, Transport, TransportError},
    Client, ClientEra, ClientError, InMemorySigner, RpcClientBuilder, Signer,
};
use mcp_jack::encoding::encode_b64url;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::loopback_transport::LoopbackHttpTransport;
use crate::admission::AddressAdmission;
use crate::server::{request_handler, serve_connection, serve_from, OutcomeGuard, RequestHandler};
use crate::{
    JackConnectionGate, JackDispatchError, JackDispatcher, JackEncryption, JackKey, JackKeyStore,
    JackReceipt, JackReply, JackServeDeps, JackServerConfig, JackServerEvent, JackServerObserver,
};

pub(super) const AUDIENCE: &str = "https://jack.test/mcp";

/// How long a test waits for something that must happen; only a failure waits this long.
pub(super) const PATIENCE: Duration = Duration::from_secs(20);

/// The smallest call that is dispatched, as JSON text for tests without a client.
pub(super) const TOOL_CALL: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"request","arguments":{}}}"#;

/// The clock of the server and of the clients, Unix seconds.
pub(super) fn wall_seconds() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(elapsed.as_secs()).unwrap()
}

/// The key of the test for the user `alice`, and the one of [`bob`].
struct Keys {
    alice: Arc<dyn Signer>,
    bob: Arc<dyn Signer>,
}

impl JackKeyStore for Keys {
    fn lookup(&self, key_id: &str) -> Option<JackKey> {
        [(&self.alice, "alice"), (&self.bob, "bob")]
            .into_iter()
            .find(|(signer, _)| signer.kid() == key_id)
            .map(|(signer, name)| JackKey {
                key_id: key_id.to_owned(),
                public_key: signer.public_key(),
                user_name: name.to_owned(),
            })
    }
}

/// The key of the second user of every server.
pub(super) fn bob() -> Arc<dyn Signer> {
    Arc::new(InMemorySigner::from_seed(&[200; 32]).unwrap())
}

struct Gate {
    attempted: Arc<Notify>,
    admit: bool,
}

impl JackConnectionGate for Gate {
    fn admit(&self, _peer: IpAddr) -> Option<Box<dyn Send + 'static>> {
        self.attempted.notify_one();
        self.admit.then(|| Box::new(()) as Box<dyn Send>)
    }
}

#[derive(Clone, Default)]
pub(super) struct Observer {
    events: Arc<Mutex<Vec<JackServerEvent>>>,
    changed: Arc<Notify>,
}

impl Observer {
    pub(super) fn events(&self) -> Vec<JackServerEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl JackServerObserver for Observer {
    fn on_event(&self, event: JackServerEvent) {
        self.events.lock().unwrap().push(event);
        self.changed.notify_one();
    }
}

/// Counts the replies that were delivered and those that were not.
#[derive(Clone, Default)]
pub(super) struct Receipts {
    pub(super) delivered: Arc<AtomicUsize>,
    pub(super) lost: Arc<AtomicUsize>,
}

impl Receipts {
    /// (delivered, lost)
    pub(super) fn counts(&self) -> (usize, usize) {
        let count = |counter: &AtomicUsize| counter.load(Ordering::SeqCst);
        (count(&self.delivered), count(&self.lost))
    }
}

struct Receipt {
    receipts: Receipts,
    delivered: bool,
}

impl JackReceipt for Receipt {
    fn delivered(mut self: Box<Self>) {
        self.delivered = true;
    }
}

impl Drop for Receipt {
    fn drop(&mut self) {
        let Receipts { delivered, lost } = &self.receipts;
        let counter = if self.delivered { delivered } else { lost };
        counter.fetch_add(1, Ordering::SeqCst);
    }
}

/// Answers with `reply`, else with the arguments, unless it is told to fail or to panic.
#[derive(Default)]
pub(super) struct Dispatch {
    pub(super) reply: Option<Vec<u8>>,
    pub(super) failure: Option<JackDispatchError>,
    pub(super) entered: Option<Arc<Notify>>,
    pub(super) release: Option<Arc<Notify>>,
    pub(super) panics: bool,
    pub(super) calls: Arc<AtomicUsize>,
    /// Calls that came to their end.
    pub(super) completed: Arc<AtomicUsize>,
    pub(super) receipts: Receipts,
    /// Where the calls came from.
    pub(super) peers: Arc<Mutex<Vec<IpAddr>>>,
}

impl JackDispatcher for Dispatch {
    fn dispatch<'a>(
        &'a self,
        _verified_key_id: &'a str,
        peer: IpAddr,
        arguments: &'a [u8],
    ) -> crate::dispatch::JackDispatchFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.peers.lock().unwrap().push(peer);
        let receipts = self.receipts.clone();
        let reply = self.reply.clone();
        let failure = self.failure;
        let entered = self.entered.clone();
        let release = self.release.clone();
        let panics = self.panics;
        let completed = Arc::clone(&self.completed);
        Box::pin(async move {
            assert!(!panics, "the dispatcher of this test panics");
            if let Some(entered) = entered.as_ref() {
                entered.notify_one();
            }
            if let Some(release) = release {
                wait_for_notify(&release).await;
            }
            completed.fetch_add(1, Ordering::SeqCst);
            match failure {
                Some(failure) => Err(failure),
                None => Ok(JackReply {
                    json: reply.unwrap_or_else(|| arguments.to_vec()),
                    receipt: Some(Box::new(Receipt {
                        receipts,
                        delivered: false,
                    })),
                }),
            }
        })
    }
}

pub(super) struct TestServer {
    pub(super) addr: SocketAddr,
    pub(super) public_key: [u8; 32],
    pub(super) signer: Arc<dyn Signer>,
    pub(super) attempted: Arc<Notify>,
    pub(super) shutdown: CancellationToken,
    pub(super) task: tokio::task::JoinHandle<Result<(), crate::JackServeError>>,
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) receipts: Receipts,
    observer: Observer,
}

impl TestServer {
    pub(super) async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.unwrap().unwrap();
    }

    pub(super) async fn wait_for_event(&self, expected: JackServerEvent) {
        self.wait_for_events(expected, 1).await;
    }

    /// Waits until `expected` was reported `count` times. A connection reports once, so the
    /// count tells its event from those of earlier connections.
    pub(super) async fn wait_for_events(&self, expected: JackServerEvent, count: usize) {
        let reported = self
            .wait_until(|events| events.iter().filter(|event| **event == expected).count() >= count)
            .await;
        assert!(
            reported,
            "waited for {count} of {expected:?}, got {:?}",
            self.observer.events()
        );
    }

    /// Waits until `count` connections have ended, in whatever way.
    pub(super) async fn wait_for_ends(&self, count: usize) {
        assert!(
            self.wait_until(|events| events.len() >= count).await,
            "waited for the end of {count} connections, got {:?}",
            self.observer.events()
        );
    }

    /// Whether the reported events fulfil `done` in time.
    async fn wait_until(&self, done: impl Fn(&[JackServerEvent]) -> bool) -> bool {
        tokio::time::timeout(PATIENCE, async {
            loop {
                let notified = self.observer.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if done(&self.observer.events()) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .is_ok()
    }
}

pub(super) async fn wait_for_notify(notify: &Notify) {
    tokio::time::timeout(PATIENCE, notify.notified())
        .await
        .expect("test notification timed out");
}

/// A server with the default limits that answers with the arguments.
pub(super) async fn start_default(signer_seed: [u8; 32], encryption: JackEncryption) -> TestServer {
    start_server_options(
        signer_seed,
        required_limits(),
        encryption,
        None,
        Control::default(),
    )
    .await
}

pub(super) async fn start_server(
    signer_seed: [u8; 32],
    limits: crate::JackLimits,
    encryption: JackEncryption,
    reply: Option<Vec<u8>>,
    entered: Option<Arc<Notify>>,
) -> TestServer {
    start_server_options(
        signer_seed,
        limits,
        encryption,
        reply,
        Control {
            entered,
            ..Control::default()
        },
    )
    .await
}

/// What a test steers in a running server.
pub(super) struct Control {
    pub(super) entered: Option<Arc<Notify>>,
    pub(super) release: Option<Arc<Notify>>,
    pub(super) admit: bool,
    pub(super) failure: Option<JackDispatchError>,
    /// The start of the server. `optional` refuses what was signed soon after it, so the
    /// default lies far enough back.
    pub(super) start: i64,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            entered: None,
            release: None,
            admit: true,
            failure: None,
            start: wall_seconds() - 3600,
        }
    }
}

pub(super) async fn start_server_options(
    signer_seed: [u8; 32],
    limits: crate::JackLimits,
    encryption: JackEncryption,
    reply: Option<Vec<u8>>,
    control: Control,
) -> TestServer {
    let signer: Arc<dyn Signer> = Arc::new(InMemorySigner::from_seed(&signer_seed).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let observer = Observer::default();
    let config = Arc::new(
        JackServerConfig::new(addr, AUDIENCE, encryption)
            .unwrap()
            .with_limits(limits)
            .unwrap()
            .with_observer(Arc::new(observer.clone())),
    );
    let response_seed = [93; 32];
    let response_key = mcp_jack::user_key::ServerSigningKey::from_seed(&response_seed).unwrap();
    let shutdown = CancellationToken::new();
    let attempted = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let receipts = Receipts::default();
    let task = tokio::spawn(serve_from(
        listener,
        config,
        JackServeDeps {
            keys: Arc::new(Keys {
                alice: Arc::clone(&signer),
                bob: bob(),
            }),
            dispatcher: Arc::new(Dispatch {
                reply,
                failure: control.failure,
                entered: control.entered,
                release: control.release,
                calls: Arc::clone(&calls),
                receipts: receipts.clone(),
                ..Dispatch::default()
            }),
            gate: Arc::new(Gate {
                attempted: Arc::clone(&attempted),
                admit: control.admit,
            }),
        },
        response_seed,
        shutdown.clone(),
        control.start,
    ));
    TestServer {
        addr,
        public_key: response_key.public_key(),
        signer,
        attempted,
        shutdown,
        task,
        calls,
        receipts,
        observer,
    }
}

/// A client of the user `alice` with the default transport.
pub(super) async fn make_own_client(
    server: &TestServer,
    encryption: mcp_jack::encryption::Encryption,
) -> Arc<Client> {
    make_client(server, Arc::clone(&server.signer), AUDIENCE, encryption).await
}

pub(super) async fn make_client(
    server: &TestServer,
    signer: Arc<dyn Signer>,
    audience: &str,
    encryption: mcp_jack::encryption::Encryption,
) -> Arc<Client> {
    make_client_with_transport(
        server,
        signer,
        audience,
        encryption,
        Arc::new(LoopbackHttpTransport),
    )
    .await
}

pub(super) async fn make_client_with_transport(
    server: &TestServer,
    signer: Arc<dyn Signer>,
    audience: &str,
    encryption: mcp_jack::encryption::Encryption,
    transport: Arc<dyn Transport>,
) -> Arc<Client> {
    make_client_of_era(
        server,
        signer,
        audience,
        encryption,
        transport,
        ClientEra::Legacy,
    )
    .await
}

pub(super) async fn make_client_of_era(
    server: &TestServer,
    signer: Arc<dyn Signer>,
    audience: &str,
    encryption: mcp_jack::encryption::Encryption,
    transport: Arc<dyn Transport>,
    era: ClientEra,
) -> Arc<Client> {
    let addr = server.addr;
    let public_key = server.public_key;
    let audience = audience.to_owned();
    let client = tokio::task::spawn_blocking(move || {
        RpcClientBuilder::new(
            format!("http://{addr}/mcp"),
            audience,
            signer,
            public_key,
            transport,
        )
        .encryption(encryption)
        .try_build()
        .unwrap()
        .with_era(era)
    })
    .await
    .unwrap();
    Arc::new(client)
}

pub(super) async fn make_client_with_transport_and_nonce(
    server: &TestServer,
    signer: Arc<dyn Signer>,
    audience: &str,
    encryption: mcp_jack::encryption::Encryption,
    transport: Arc<dyn Transport>,
    nonce: mcp_jack::client::NonceSource,
) -> Arc<Client> {
    let addr = server.addr;
    let public_key = server.public_key;
    let audience = audience.to_owned();
    Arc::new(
        tokio::task::spawn_blocking(move || {
            RpcClientBuilder::new(
                format!("http://{addr}/mcp"),
                audience,
                signer,
                public_key,
                transport,
            )
            .encryption(encryption)
            .nonce_source(nonce)
            .try_build()
            .unwrap()
            .with_era(ClientEra::Legacy)
        })
        .await
        .unwrap(),
    )
}
pub(super) struct StatusRecordingTransport {
    pub(super) statuses: Arc<Mutex<Vec<u16>>>,
}

impl Transport for StatusRecordingTransport {
    fn round_trip(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let response = LoopbackHttpTransport.round_trip(request)?;
        self.statuses.lock().unwrap().push(response.status);
        Ok(response)
    }
}

pub(super) async fn make_client_with_clock_transport(
    server: &TestServer,
    clock: mcp_jack::client::Clock,
    transport: Arc<dyn Transport>,
) -> Arc<Client> {
    let addr = server.addr;
    let public_key = server.public_key;
    let signer = Arc::clone(&server.signer);
    Arc::new(
        tokio::task::spawn_blocking(move || {
            RpcClientBuilder::new(
                format!("http://{addr}/mcp"),
                AUDIENCE,
                signer,
                public_key,
                transport,
            )
            .encryption(mcp_jack::encryption::Encryption::Off)
            .clock(clock)
            .try_build()
            .unwrap()
            .with_era(ClientEra::Legacy)
        })
        .await
        .unwrap(),
    )
}

pub(super) async fn call_tool(
    client: Arc<Client>,
    name: &'static str,
    arguments: Option<&'static str>,
) -> Result<serde_json::Value, ClientError> {
    tokio::task::spawn_blocking(move || client.call_tool_raw_str(name, arguments))
        .await
        .unwrap()
}

pub(super) async fn call_rpc(
    client: Arc<Client>,
    method: &'static str,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, ClientError> {
    tokio::task::spawn_blocking(move || client.call(method, params.as_ref()))
        .await
        .unwrap()
}

pub(super) fn required_limits() -> crate::JackLimits {
    crate::JackLimits::default()
}

/// Sends one signed plain request with a body of the test's own.
///
/// The JSON-RPC text itself is what these tests are about, so no client builds it.
pub(super) async fn signed_post(
    server: &TestServer,
    headers: &[(&str, &str)],
    body: impl Into<Vec<u8>>,
) -> HttpResponse {
    let signer = Arc::clone(&server.signer);
    let public_key = server.public_key;
    let request = HttpRequest {
        method: "POST".to_owned(),
        url: format!("http://{}/mcp", server.addr),
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        body: body.into(),
    };
    tokio::task::spawn_blocking(move || {
        SigningTransport::new(LoopbackHttpTransport, AUDIENCE, signer, public_key)
            .round_trip(request)
    })
    .await
    .unwrap()
    .unwrap()
}

/// The head of an unsigned request to the endpoint; each header line ends in CRLF.
pub(super) fn request_head(method: &str, headers: &str) -> String {
    format!("{method} /mcp HTTP/1.1\r\nHost: localhost\r\n{headers}\r\n")
}

/// The `Jack-Auth` line of a registered key at the present time, with a false signature: it
/// passes the check of the head, and the SDK refuses it once the body is there.
pub(super) fn unproven_auth(signer: &dyn Signer) -> String {
    auth_line(signer.kid(), wall_seconds())
}

/// A well-formed `Jack-Auth` line with a false signature.
pub(super) fn auth_line(kid: &str, ts: i64) -> String {
    let auth = format_request_auth(&RequestAuth {
        kid: kid.to_owned(),
        ts,
        nonce: encode_b64url(&random_nonce().unwrap()),
        sig: encode_b64url(&[3; 64]),
    });
    format!("Jack-Auth: {auth}\r\n")
}

/// A complete plain request with a valid signature.
pub(super) fn signed_request(signer: &dyn Signer, body: &str) -> String {
    let nonce = random_nonce().unwrap();
    let signed = sign_request(
        signer,
        AUDIENCE,
        "POST",
        "/mcp",
        body.as_bytes(),
        &nonce,
        wall_seconds(),
    )
    .unwrap();
    let headers = format!(
        "Jack-Auth: {}\r\nContent-Length: {}\r\n",
        signed.header_value,
        body.len()
    );
    request_head("POST", &headers) + body
}

/// Sends `request` in one write, then only reads until the server closes.
pub(super) async fn raw_exchange(addr: SocketAddr, request: impl AsRef<[u8]>) -> String {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    socket.write_all(request.as_ref()).await.unwrap();
    let mut reply = Vec::new();
    tokio::time::timeout(PATIENCE, socket.read_to_end(&mut reply))
        .await
        .expect("the server neither answered nor closed")
        .unwrap();
    String::from_utf8(reply).unwrap()
}

/// The request path of an `optional` listener without its sockets. Every connection is a pipe,
/// so a test chooses the host it comes from and how much of it is buffered.
pub(super) struct PipeServer {
    handler: Arc<RequestHandler>,
    hosts: Arc<AddressAdmission>,
    pub(super) signer: Arc<dyn Signer>,
}

pub(super) struct PipeConnection {
    pub(super) peer: DuplexStream,
    pub(super) task: JoinHandle<()>,
    pub(super) shutdown: CancellationToken,
    pub(super) observer: Observer,
}

impl PipeServer {
    pub(super) fn new(limits: crate::JackLimits, dispatch: Dispatch) -> Self {
        let config = JackServerConfig::new(
            "127.0.0.1:0".parse().unwrap(),
            AUDIENCE,
            JackEncryption::Optional,
        )
        .unwrap()
        .with_limits(limits)
        .unwrap();
        let signer: Arc<dyn Signer> = Arc::new(InMemorySigner::from_seed(&[51; 32]).unwrap());
        let handler = request_handler(
            &config,
            Arc::new(Keys {
                alice: Arc::clone(&signer),
                bob: bob(),
            }),
            Arc::new(dispatch),
            &[93; 32],
            wall_seconds() - 3600,
        )
        .unwrap();
        Self {
            handler: Arc::new(handler),
            hosts: Arc::new(AddressAdmission::with_limits(
                limits.max_per_address,
                limits.max_requests_per_address,
                limits.buffered_bytes_per_address(),
                limits.per_address_window,
            )),
            signer,
        }
    }

    /// Opens a connection of the host 192.0.2.`host` over a pipe of `room` bytes each way.
    pub(super) fn connect(&self, host: u8, room: usize) -> PipeConnection {
        let (peer, stream) = tokio::io::duplex(room);
        let token = self.hosts.admit(IpAddr::from([192, 0, 2, host])).unwrap();
        let observer = Observer::default();
        let outcome = Arc::new(AtomicU8::new(0));
        let guard = OutcomeGuard {
            outcome: Arc::clone(&outcome),
            observer: Arc::new(observer.clone()),
        };
        let handler = Arc::clone(&self.handler);
        let shutdown = CancellationToken::new();
        let connection_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            let _guard = guard;
            serve_connection(
                stream,
                handler,
                Arc::new(token),
                connection_shutdown,
                outcome,
            )
            .await;
        });
        PipeConnection {
            peer,
            task,
            shutdown,
            observer,
        }
    }
}

impl PipeConnection {
    pub(super) async fn send(&mut self, bytes: impl AsRef<[u8]>) {
        tokio::time::timeout(PATIENCE, self.peer.write_all(bytes.as_ref()))
            .await
            .expect("the server does not take the input")
            .unwrap();
    }

    /// Reads until the server ends its side.
    pub(super) async fn reply(&mut self) -> String {
        let mut reply = String::new();
        tokio::time::timeout(PATIENCE, self.peer.read_to_string(&mut reply))
            .await
            .expect("the server neither answered nor closed")
            .unwrap();
        reply
    }

    /// Closes the peer, waits for the end of the connection and returns what it reported.
    pub(super) async fn end(self) -> Vec<JackServerEvent> {
        drop(self.peer);
        self.task.await.unwrap();
        self.observer.events()
    }

    /// As [`Self::end`], but the peer stays: the server has to end the connection.
    pub(super) async fn ended_by_server(self) -> Vec<JackServerEvent> {
        self.task.await.unwrap();
        self.observer.events()
    }
}
