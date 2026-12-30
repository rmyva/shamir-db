use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mcp_jack::client::{
    transport::{HttpRequest, Transport, TransportError},
    Client, ClientError, InMemorySigner, RpcClientBuilder, Signer,
};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::loopback_transport::LoopbackHttpTransport;
use crate::{
    JackConnectionGate, JackDispatcher, JackEncryption, JackKey, JackKeyStore, JackReply,
    JackServeDeps, JackServerConfig, JackServerEvent, JackServerObserver,
};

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

struct Observer {
    events: Arc<Mutex<Vec<JackServerEvent>>>,
    changed: Arc<Notify>,
}

impl JackServerObserver for Observer {
    fn on_event(&self, event: JackServerEvent) {
        self.events.lock().unwrap().push(event);
        self.changed.notify_one();
    }
}

struct Dispatch {
    reply: Option<Vec<u8>>,
    delay: Duration,
    entered: Option<Arc<Notify>>,
    release: Option<Arc<Notify>>,
    calls: Arc<AtomicUsize>,
}

impl JackDispatcher for Dispatch {
    fn dispatch<'a>(
        &'a self,
        _verified_key_id: &'a str,
        arguments: &'a [u8],
    ) -> crate::dispatch::JackDispatchFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.clone();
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
            Ok(JackReply {
                json: reply.unwrap_or_else(|| arguments.to_vec()),
            })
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
    events: Arc<Mutex<Vec<JackServerEvent>>>,
    event_changed: Arc<Notify>,
}

impl TestServer {
    pub(super) async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.unwrap().unwrap();
    }

    pub(super) async fn wait_for_event(&self, expected: JackServerEvent) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.event_changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let registered = self.events.lock().unwrap().contains(&expected);
                if registered {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("server observer event timed out");
    }
}

pub(super) async fn wait_for_notify(notify: &Notify) {
    tokio::time::timeout(Duration::from_secs(5), notify.notified())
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
            release: None,
            admit: true,
        },
    )
    .await
}

/// What a test steers in a running server.
pub(super) struct Control {
    pub(super) entered: Option<Arc<Notify>>,
    pub(super) release: Option<Arc<Notify>>,
    pub(super) admit: bool,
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
    let events = Arc::new(Mutex::new(Vec::new()));
    let event_changed = Arc::new(Notify::new());
    let config = Arc::new(
        JackServerConfig::new(addr, "https://jack.test/mcp", encryption)
            .unwrap()
            .with_limits(limits)
            .unwrap()
            .with_observer(Arc::new(Observer {
                events: Arc::clone(&events),
                changed: Arc::clone(&event_changed),
            })),
    );
    let response_seed = [93; 32];
    let response_key = mcp_jack::user_key::ServerSigningKey::from_seed(&response_seed).unwrap();
    let shutdown = CancellationToken::new();
    let attempted = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let task = tokio::spawn(crate::serve(
        listener,
        config,
        JackServeDeps {
            keys: Arc::new(Keys {
                signer: Arc::clone(&signer),
            }),
            dispatcher: Arc::new(Dispatch {
                reply,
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
    ));
    TestServer {
        addr,
        public_key: response_key.public_key(),
        signer,
        attempted,
        shutdown,
        task,
        calls,
        events,
        event_changed,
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
        .with_era(mcp_jack::client::ClientEra::Legacy)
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
            .with_era(mcp_jack::client::ClientEra::Legacy)
        })
        .await
        .unwrap(),
    )
}
pub(super) struct StatusRecordingTransport {
    pub(super) statuses: Arc<Mutex<Vec<u16>>>,
}

impl Transport for StatusRecordingTransport {
    fn round_trip(
        &self,
        request: HttpRequest,
    ) -> Result<mcp_jack::client::HttpResponse, TransportError> {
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
                "https://jack.test/mcp",
                signer,
                public_key,
                transport,
            )
            .encryption(mcp_jack::encryption::Encryption::Off)
            .clock(clock)
            .try_build()
            .unwrap()
            .with_era(mcp_jack::client::ClientEra::Legacy)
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
