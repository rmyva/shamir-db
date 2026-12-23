//! 386-c — production [`ReplSourceFactory`]: builds a [`WireReplSource`] for
//! each subscription by opening a real TLS+SCRAM [`shamir_client::Client`]
//! session to the subscription's `upstream` under a `replicator` account.
//!
//! # Credentials (386-c minimal)
//!
//! All outbound connections authenticate with a single shared `replicator`
//! account taken from the `[replication]` config section
//! ([`ReplicationConfig::replicator_user`] / `replicator_password`). This is
//! the minimal working path.
//!
//! TODO(386-c): a per-subscription credential store keyed by the
//! subscription's `upstream` — the current shape only supports one leader
//! identity for every subscription. `Subscription.upstream` is the only
//! endpoint hint available on the catalogue row today.
//!
//! # Connection is lazy and non-blocking (§5.6)
//!
//! The factory is a synchronous `Fn(&Subscription) -> Arc<dyn ReplSource>`,
//! but establishing a TLS+SCRAM session is async. We therefore return a
//! [`LazyWireSource`] that connects on first use, inside the follower loop's
//! own task — the factory itself never blocks the server, and a leader that
//! is momentarily unreachable at reconcile time does not stall boot (the
//! connect error surfaces as a transient [`ReplError::Transport`] the loop
//! retries with backoff).
//!
//! Only a Hello opens a session. One that fails a request is given up: pulls
//! are refused until the next Hello has opened another and checked the pin.
//! A key that does not match is a passing failure like a lost connection.

#[cfg(test)]
#[path = "../tests/recovery_gap/pin_tests.rs"]
mod pin_tests;

#[cfg(test)]
#[path = "../tests/recovery_gap/codec_tests.rs"]
mod codec_tests;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use scc::hash_map::Entry;
use shamir_client::{Client, ClientError, ConnectOptions, IdentityFailure};
use shamir_collections::THasher;
use shamir_query_types::wire::repl::ReplResponse;
use tokio::sync::Mutex;
use tracing::warn;
use zeroize::Zeroizing;

use super::replication_config::UpstreamPins;
use super::source::{PullClaim, ReplSource};
use super::wire_source::WireReplSource;
use crate::replication::error::ReplError;
use crate::replication::supervisor::{ReplSourceFactory, Subscription};
use crate::sync::replication::transport::replicator_password::ReplicatorPassword;

/// Replicator credentials + TLS SNI resolved once from `[replication]` config
/// and shared (cheaply cloned) into every source the factory builds.
#[derive(Clone)]
struct ReplicatorCreds {
    user: String,
    password: ReplicatorPassword,
    server_name: String,
    pins: Arc<PinPolicy>,
}

/// Build a production [`ReplSourceFactory`] from the resolved replicator
/// credentials. Returns `None` when no `replicator_user` / `replicator_password`
/// is configured — with no credentials there is nothing to connect *as*, so
/// the supervisor is constructed without a factory (any `active` subscription
/// then logs and is skipped by reconcile until creds are configured).
pub fn build_prod_factory(
    user: Option<String>,
    password: Option<ReplicatorPassword>,
    server_name: String,
    upstream_pins: UpstreamPins,
) -> Option<ReplSourceFactory> {
    let (user, password) = match (user, password) {
        (Some(u), Some(p)) if !u.is_empty() && !p.reveal().is_empty() => (u, p),
        _ => return None,
    };
    let creds = ReplicatorCreds {
        user,
        password,
        server_name,
        pins: Arc::new(PinPolicy {
            configured: upstream_pins,
            learned: scc::HashMap::with_hasher(THasher::default()),
        }),
    };
    let factory: ReplSourceFactory = Arc::new(move |sub: &Subscription| {
        Arc::new(LazyWireSource::new(sub.upstream.clone(), creds.clone())) as Arc<dyn ReplSource>
    });
    Some(factory)
}

/// Shared across every source produced by one factory. Keys are operator-controlled
/// subscription upstreams; entries deliberately persist until process restart.
struct PinPolicy {
    configured: UpstreamPins,
    learned: scc::HashMap<SocketAddr, [u8; 32], THasher>,
}

/// Pure decision for configured and previously learned public pins.
fn check_pin(addr: SocketAddr, observed: [u8; 32], expected: &[[u8; 32]]) -> Result<(), ReplError> {
    if expected.contains(&observed) {
        return Ok(());
    }
    Err(ReplError::UpstreamKeyMismatch {
        upstream: addr,
        observed: hex::encode(observed),
        expected: expected
            .iter()
            .map(hex::encode)
            .collect::<Vec<_>>()
            .join(", "),
    })
}

impl PinPolicy {
    /// The keys the handshake may accept: configured, else learned earlier.
    fn expected(&self, addr: SocketAddr) -> Vec<[u8; 32]> {
        match self.configured.0.get(&addr) {
            Some(pins) => pins.clone(),
            None => self
                .learned
                .read_sync(&addr, |_, pin| *pin)
                .into_iter()
                .collect(),
        }
    }

    /// Enrolls the key of a first contact; the handshake itself checks a known one.
    fn check(&self, addr: SocketAddr, observed: [u8; 32]) -> Result<(), ReplError> {
        if let Some(expected) = self.configured.0.get(&addr) {
            return check_pin(addr, observed, expected);
        }
        match self.learned.entry_sync(addr) {
            Entry::Occupied(entry) => check_pin(addr, observed, std::slice::from_ref(entry.get())),
            Entry::Vacant(entry) => {
                entry.insert_entry(observed);
                warn!(upstream = %addr, pin = %hex::encode(observed),
                    enrollment = %format!("\"{addr}\": [\"{}\"]", hex::encode(observed)),
                    "replication learned upstream key; verify out of band and enroll under replication.upstream_pins");
                Ok(())
            }
        }
    }
}

/// Why one dial failed.
enum Refused {
    /// The server presented another key than the pinned one.
    Key([u8; 32]),
    Other(String),
}

impl From<ClientError> for Refused {
    fn from(error: ClientError) -> Self {
        if let ClientError::ServerIdentityChanged(change) = &error {
            if let (IdentityFailure::PinMismatch, Some(presented)) =
                (change.reason, change.presented_pin)
            {
                return Self::Key(presented);
            }
        }
        Self::Other(error.to_string())
    }
}

/// Dials under the key the server `presented` last, else the first expected
/// one, then under whichever expected one the server presents instead: at most
/// one dial for each expected key and one more. A key that is not expected ends
/// the attempt at once. The server counts every dial against its login rate, so
/// a retry must not begin with a key already seen to be the wrong one.
async fn dial_expected<T, D, F>(
    addr: SocketAddr,
    expected: &[[u8; 32]],
    presented: &mut Option<[u8; 32]>,
    mut dial: D,
) -> Result<T, ReplError>
where
    D: FnMut(Option<[u8; 32]>) -> F,
    F: Future<Output = Result<T, Refused>>,
{
    let mut pin = presented
        .filter(|key| expected.contains(key))
        .or_else(|| expected.first().copied());
    for _ in 0..=expected.len() {
        match dial(pin).await {
            Ok(connected) => return Ok(connected),
            Err(Refused::Key(key)) => {
                check_pin(addr, key, expected)?;
                *presented = Some(key);
                pin = Some(key);
            }
            Err(Refused::Other(error)) => return Err(ReplError::Transport(error)),
        }
    }
    Err(ReplError::Transport(format!(
        "upstream {addr} keeps changing the key it presents"
    )))
}

/// A [`ReplSource`] that connects to its upstream on a Hello and keeps the
/// connected [`WireReplSource`] until a request over it fails.
///
/// One source (and one client connection) serves every pull target of its
/// subscription. Connection state lives behind a `tokio::sync::Mutex`
/// (sanctioned async guard — held only across the connect `.await`, so
/// targets contend on it only while the first connect is in flight). Once
/// connected, every op delegates to the inner [`WireReplSource`], which holds
/// no lock across a long poll, so the targets' polls overlap.
struct LazyWireSource {
    upstream: String,
    creds: ReplicatorCreds,
    inner: Mutex<Option<Arc<WireReplSource>>>,
    /// The expected key the upstream presented last. Locked only by a dial,
    /// which runs under `inner`.
    presented: Mutex<Option<[u8; 32]>>,
    lost: AtomicU64,
}

impl LazyWireSource {
    fn new(upstream: String, creds: ReplicatorCreds) -> Self {
        Self {
            upstream,
            creds,
            inner: Mutex::new(None),
            presented: Mutex::new(None),
            lost: AtomicU64::new(0),
        }
    }

    fn dial_options(
        creds: &ReplicatorCreds,
        addr: SocketAddr,
        pin: Option<[u8; 32]>,
    ) -> ConnectOptions {
        ConnectOptions {
            addr,
            server_name: creds.server_name.clone(),
            username: creds.user.clone(),
            password: Zeroizing::new(creds.password.reveal().as_bytes().to_vec()),
            // A known key is checked before the password is proven.
            accept_new_host: pin.is_none(),
            trusted_pin: pin,
            // Production inter-node replication traffic: bound both the
            // connect attempt and each pull round-trip so an unresponsive or
            // partitioned upstream surfaces as a transient `ReplError` (the
            // supervisor loop then retries with backoff) instead of wedging
            // the replication worker forever on an unbounded await.
            connect_timeout: Some(std::time::Duration::from_secs(10)),
            handshake_timeout: None,
            request_timeout: Some(std::time::Duration::from_secs(35)),
        }
    }

    /// One login under the pin policy. The client takes one pin, so another of
    /// the expected keys costs a second dial.
    async fn dial(&self, addr: SocketAddr) -> Result<Client, ReplError> {
        let expected = self.creds.pins.expected(addr);
        let mut presented = self.presented.lock().await;
        dial_expected(addr, &expected, &mut presented, |pin| {
            let options = Self::dial_options(&self.creds, addr, pin);
            async move { Client::connect(options).await.map_err(Refused::from) }
        })
        .await
        .inspect_err(|error| {
            warn!(upstream = %self.upstream, error = %error, "supervisor: upstream connect failed");
        })
    }

    /// The session a Hello runs on, opened if there is none.
    async fn connected(&self) -> Result<Arc<WireReplSource>, ReplError> {
        let mut guard = self.inner.lock().await;
        if let Some(src) = guard.as_ref() {
            return Ok(src.clone());
        }
        let addr = parse_upstream_addr(&self.upstream)
            .map_err(|e| ReplError::Transport(format!("upstream '{}': {e}", self.upstream)))?;
        let client = self.dial(addr).await?;
        self.creds.pins.check(addr, client.server_pub_key_pin())?;
        let src = Arc::new(WireReplSource::new(client));
        *guard = Some(src.clone());
        Ok(src)
    }

    /// The open session. A pull never opens one.
    async fn session(&self) -> Result<Arc<WireReplSource>, ReplError> {
        self.inner.lock().await.clone().ok_or(ReplError::NoSession)
    }
}

impl LazyWireSource {
    /// Gives up the session a request failed on, unless another pull target
    /// has replaced it already.
    async fn settle(
        &self,
        used: &Arc<WireReplSource>,
        reply: Result<ReplResponse, ReplError>,
    ) -> Result<ReplResponse, ReplError> {
        if reply.is_err() {
            let mut guard = self.inner.lock().await;
            if guard.as_ref().is_some_and(|live| Arc::ptr_eq(live, used)) {
                *guard = None;
                self.lost.fetch_add(1, Ordering::AcqRel);
            }
        }
        reply
    }
}

#[async_trait]
impl ReplSource for LazyWireSource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        let session = self.connected().await?;
        let reply = session.hello(node_id).await;
        self.settle(&session, reply).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let session = self.session().await?;
        let reply = session.pull(db, repo, from_version, limit, wait_ms).await;
        self.settle(&session, reply).await
    }

    async fn pull_as(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        claim: PullClaim<'_>,
    ) -> Result<ReplResponse, ReplError> {
        let session = self.session().await?;
        let reply = session
            .pull_as(db, repo, from_version, limit, wait_ms, claim)
            .await;
        self.settle(&session, reply).await
    }

    fn sessions_lost(&self) -> u64 {
        self.lost.load(Ordering::Acquire)
    }
}

/// A [`ReplSource`] that can never connect — used as the boot-time stub when
/// no replicator credentials are configured (`replication = None`).
///
/// Every op returns a transient [`ReplError::Transport`]; the follower loop
/// treats it as a retryable failure and backs off. In practice reconcile only
/// starts loops for `active` subscriptions, so with an empty catalogue this
/// source is never driven — it exists so the supervisor can boot without
/// credentials.
pub struct NoopReplSource;

#[async_trait]
impl ReplSource for NoopReplSource {
    async fn hello(&self, _node_id: &str) -> Result<ReplResponse, ReplError> {
        Err(ReplError::Transport(
            "replication upstream unavailable: no replicator credentials configured".into(),
        ))
    }

    async fn pull(
        &self,
        _db: &str,
        _repo: &str,
        _from_version: u64,
        _limit: u32,
        _wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        Err(ReplError::Transport(
            "replication upstream unavailable: no replicator credentials configured".into(),
        ))
    }
}

/// Parse a subscription `upstream` string into a [`SocketAddr`].
///
/// Accepts a bare `host:port` or a `tcp://host:port` URL form. Only literal
/// socket addresses are resolved (no DNS) — matching the loopback e2e path;
/// hostname resolution is future work.
pub(super) fn parse_upstream_addr(upstream: &str) -> Result<SocketAddr, String> {
    let hostport = upstream
        .strip_prefix("tcp://")
        .or_else(|| upstream.strip_prefix("tls://"))
        .unwrap_or(upstream);
    hostport
        .parse::<SocketAddr>()
        .map_err(|e| format!("not a socket address: {e}"))
}
