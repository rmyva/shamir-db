use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mcp_jack::client::{
    transport::{HttpRequest, HttpResponse, SigningTransport, Transport, TransportError},
    Client, ClientEra, ClientError, InMemorySigner, RpcClientBuilder, Signer,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::loopback_transport::LoopbackHttpTransport;
use crate::server::serve_from;
use crate::{
    JackConnectionGate, JackDispatchError, JackDispatcher, JackEncryption, JackKey, JackKeyStore,
    JackReply, JackServeDeps, JackServerConfig, JackServerEvent, JackServerObserver,
};

pub(super) const AUDIENCE: &str = "https://jack.test/mcp";

/// How long a test waits for something that must happen; only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(20);

/// The clock of the server and of the clients, Unix seconds.
pub(super) fn wall_seconds() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(elapsed.as_secs()).unwrap()
}

pub(super) struct Keys {
    pub(super) signer: Arc<dyn Signer>,
}

impl JackKeyStore for Keys {
    fn lookup(&self, key_id: &str) -> Option<JackKey> {
        (key_id == self.signer.kid()).then(|| JackKey {
            key_id: key_id.to_owned(),
            public_key: self.signer.public_key(),
            user_name: "alice".to_owned(),
        })
    }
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

/// Answers with `reply`, else with the arguments, unless it is told to fail.
#[derive(Default)]
pub(super) struct Dispatch {
    pub(super) reply: Option<Vec<u8>>,
    pub(super) failure: Option<JackDispatchError>,
    pub(super) delay: Duration,
    pub(super) entered: Option<Arc<Notify>>,
    pub(super) release: Option<Arc<Notify>>,
    pub(super) calls: Arc<AtomicUsize>,
}

impl JackDispatcher for Dispatch {
    fn dispatch<'a>(
        &'a self,
        _verified_key_id: &'a str,
        arguments: &'a [u8],
    ) -> crate::dispatch::JackDispatchFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.clone();
        let failure = self.failure;
        let delay = self.delay;
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(async move {
            if let Some(entered) = entered.as_ref() {
                entered.notify_one();
            }
            if let Some(release) = release {
                wait_for_notify(&release).await;
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            match failure {
                Some(failure) => Err(failure),
                None => Ok(JackReply {
                    json: reply.unwrap_or_else(|| arguments.to_vec()),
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
        let reported = tokio::time::timeout(PATIENCE, async {
            loop {
                let notified = self.observer.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let events = self.observer.events();
                if events.iter().filter(|event| **event == expected).count() >= count {
                    return;
                }
                notified.await;
            }
        })
        .await;
        assert!(
            reported.is_ok(),
            "waited for {count} of {expected:?}, got {:?}",
            self.observer.events()
        );
    }
}

pub(super) async fn wait_for_notify(notify: &Notify) {
    tokio::time::timeout(PATIENCE, notify.notified())
        .await
        .expect("test notification timed out");
}

pub(super) async fn start_server(
    signer_seed: [u8; 32],
    limits: crate::JackLimits,
    encryption: JackEncryption,
    reply: Option<Vec<u8>>,
    dispatch_delay: Duration,
    entered: Option<Arc<Notify>>,
) -> TestServer {
    start_server_options(
        signer_seed,
        limits,
        encryption,
        reply,
        dispatch_delay,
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
    dispatch_delay: Duration,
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
    let task = tokio::spawn(serve_from(
        listener,
        config,
        JackServeDeps {
            keys: Arc::new(Keys {
                signer: Arc::clone(&signer),
            }),
            dispatcher: Arc::new(Dispatch {
                reply,
                failure: control.failure,
                delay: dispatch_delay,
                entered: control.entered,
                release: control.release,
                calls: Arc::clone(&calls),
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
        observer,
    }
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

/// Sends `request` in one write, then only reads until the server closes.
///
/// The server has read every byte when it answers, so closing cannot reset the connection and
/// take the answer with it.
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
