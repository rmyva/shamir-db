//! A stop of the server while a QUIC handshake ends, through `serve_quic`.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::lockout::InMemoryLockoutStore;
use shamir_connect::server::rate_limit::InMemoryRateLimiter;
use shamir_connect::server::session::{Session, SessionStore};
use shamir_transport_quic::{connect, limits, QuicListener};
use shamir_transport_tcp::tls::{generate_self_signed_server_cert, make_server_config_from_pem};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::serve_quic;
use crate::conn_limiter::ConnLimiter;
use crate::connection::{ConnTasks, ConnectionContext, SessionSettings};
use crate::server_meta::ServerMetaStore;
use crate::user_directory::FjallUserDirectory;

/// Only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// Nobody logs in here.
struct NoRequests;

impl RequestHandler for NoRequests {
    fn handle<'a>(
        &'a self,
        _: &'a Session,
        _: &'a [u8],
        _: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

struct NoAudit;

impl AuditAppender for NoAudit {
    fn append_entry(&self, _: &AuditEntry) -> Result<(), io::Error> {
        Ok(())
    }

    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), io::Error> {
        Ok(())
    }
}

fn context(dir: &Path, shutdown: &CancellationToken) -> Arc<ConnectionContext> {
    let meta = ServerMetaStore::open_or_init(dir.join("server_meta")).expect("server meta");
    let users = FjallUserDirectory::open(dir.join("users")).expect("user directory");
    ConnectionContext::new(
        Arc::new(meta.identity_state().expect("identity")),
        Arc::new(meta.server_secrets().expect("secrets")),
        KdfParams {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        Arc::new(SessionStore::new()),
        Arc::new(users),
        Arc::new(InMemoryLockoutStore::new()),
        Arc::new(InMemoryRateLimiter::new(0)),
        Arc::new(Argon2Semaphore::with_capacity(1)),
        Arc::new(AuditChainWriter::new(
            AuditChain::new([0; 32]),
            Arc::new(NoAudit),
        )),
        SessionSettings {
            family_store: Arc::new(SessionFamilyStore::new()),
            audience: "shamir-db".to_owned(),
            canonical_authorities: Vec::new(),
            origin: None,
            listener_profile: "quic".to_owned(),
        },
        Arc::new(NoRequests),
        BindingMode::TlsExporter,
        TransportKind::Quic,
        None,
        // Longer than all the waits below: the deadline of the handshake.
        10 * PATIENCE,
        PATIENCE,
        1,
        Arc::new(meta),
        None,
        0,
        ConnTasks::new(shutdown.clone()),
    )
}

/// Both sides have the whole handshake, but the server has not looked at it yet
/// when it is told to stop. The code of an ordinary end would tell the client
/// that he was refused.
#[tokio::test]
async fn a_server_that_stops_in_a_handshake_says_so() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (cert, key) =
        generate_self_signed_server_cert(vec!["localhost".into()]).expect("self-signed cert");
    let tls = make_server_config_from_pem(&cert, &key).expect("server config");
    let listener = QuicListener::bind("127.0.0.1:0".parse().expect("addr"), &tls).expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let shutdown = CancellationToken::new();

    let client = tokio::spawn(connect(addr, "localhost"));
    let incoming = timeout(PATIENCE, listener.accept())
        .await
        .expect("waited in vain for the attempt of the client")
        .expect("an attempt");
    let context = context(dir.path(), &shutdown);
    let limiter = ConnLimiter::new(0);
    let mut guard = limiter.try_acquire_unauthenticated().expect("unlimited");
    let mut served = Box::pin(serve_quic(
        context,
        incoming,
        shutdown.clone(),
        None,
        &mut guard,
    ));
    assert!((&mut served).now_or_never().is_none(), "nothing to stop");
    let client = timeout(PATIENCE, client)
        .await
        .expect("waited in vain for the handshake of the client")
        .expect("the client")
        .expect("client handshake");
    timeout(PATIENCE, async {
        while !client.handshake_confirmed() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("waited in vain for the end of the handshake at the server");

    shutdown.cancel();
    served.await;
    let code = timeout(PATIENCE, client.closed_with())
        .await
        .expect("waited in vain for the close of the server");
    assert_eq!(code, Some(u64::from(limits::CLOSE_SHUTDOWN)));
}
