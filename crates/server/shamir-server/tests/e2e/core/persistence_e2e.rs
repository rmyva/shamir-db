//! Persistence E2E test — proves data written through the wire survives
//! a full server restart.
//!
//! Strategy:
//!   1. Boot ServerLauncher#1 with a fresh TempDir.
//!   2. Real client connects, authenticates, writes a record into the
//!      pre-configured `default.main.items` table via Batch API.
//!   3. Cleanly shutdown ServerLauncher#1.
//!   4. Boot ServerLauncher#2 with the SAME data_dir (which already has
//!      durable redb files for: server_meta, users, counters, audit_log,
//!      shamir_db_meta, shamir_db_default_main).
//!   5. Same client (same admin password) connects again, reads the row
//!      back, asserts the value matches what was written.
//!
//! The bootstrap helper is idempotent — second boot finds the admin user
//! already in the directory and is a no-op. The TLS cert/key are loaded
//! from disk on the second boot (no re-generation), so the Ed25519 server
//! identity is stable across restarts (TOFU pin from boot #1 is still
//! valid on boot #2).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use shamir_query_types::read::OpSlot;
use tempfile::TempDir;
use tokio::io::{split, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;

use shamir_test_diag::ring::shared_ring;
use shamir_test_diag::{try_install_global_tracing_ring, FlakeGuard};

use shamir_scram_test_support::{decode_auth_ok, Activation, Binding, HeldSession};

use shamir_transport_tcp::framing::{read_frame, write_frame, FrameError, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

const PERSISTENCE_WATCHDOG: Duration = Duration::from_secs(120);

// --------------------------------------------------------------------------
// Shared wire-frame mirrors (same as mvp_e2e.rs)
// --------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct WireAuthInit {
    user: String,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
    version: u8,
}

#[derive(Serialize, Deserialize)]
struct WireClientProof {
    #[serde(with = "serde_bytes")]
    client_proof: Vec<u8>,
}

// --------------------------------------------------------------------------
// Fixtures
// --------------------------------------------------------------------------

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

/// Build a config that targets a specific port. Used for the second boot
/// so we can reuse the same address even though the first boot used 0
/// (OS-picked).
fn make_config(data_dir: PathBuf, port: u16) -> Config {
    let mut config = Config {
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: format!("127.0.0.1:{port}"),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    };
    // The auth_init token buckets are rehydrated across a restart on the same
    // data dir (secure direction: no free refill) and the restart warmup window
    // divides the rate by 4, so the first login after boot #2 is dropped as
    // `rate_limit` once boot #1 spent its burst. This test is about data
    // persistence, not the limiter: lift the per-subnet rate.
    config.security.auth_init_rate_per_second = 100_000;
    config
}

// --------------------------------------------------------------------------
// Helpers
// --------------------------------------------------------------------------

/// Boot a server on `data_dir`. No retry: `ServerHandle::shutdown()` returns only
/// once the connections ended and the stores released their locks, so an
/// immediate relaunch must succeed.
async fn launch(data_dir: PathBuf, port: u16, password: &[u8], guard: &FlakeGuard) -> ServerHandle {
    guard.mark(format!("launch: server starting (port {port})"));
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(password.to_vec()),
    };
    let handle = (ServerLauncher {
        config: make_config(data_dir, port),
        bootstrap,
        node_mode: Default::default(),
    })
    .launch()
    .await
    .unwrap_or_else(|e| panic!("launcher boot: {e:?}"));
    guard.mark("launch: server ready");
    handle
}

/// Extract the server-side close reason from the shared tracing ring if a
/// matching warn was emitted since the attempt started.
fn server_close_reason_since(started: Instant) -> Option<String> {
    shared_ring()
        .snapshot()
        .into_iter()
        .rev()
        .find(|record| {
            record.at >= started
                && record
                    .message
                    .contains("connection closed before SCRAM challenge")
        })
        .map(|record| format!("{} {}", record.level, record.message))
}

/// Drive a SCRAM client through to authentication, returning the open
/// connection halves and the held session ready for post-auth use.
///
/// Retryable: a `PeerEof` on the challenge read (the server's silent
/// pre-challenge reject — slow-loris `auth_init` window, warmup rate
/// limit, policy). Everything after a challenge ARRIVED is a real bug
/// and panics without retry.
async fn login(
    addr: std::net::SocketAddr,
    password: &[u8],
    guard: &FlakeGuard,
) -> (
    tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    HeldSession,
) {
    match login_once(addr, password, guard).await {
        Ok(halves) => halves,
        Err(LoginError::ChallengeEof) => {
            // The server closes pre-challenge rejects without writing any
            // frame (anti-enumeration, handshake.rs), so the wire cannot
            // say which one fired. The only nondeterministic one is the 5s
            // slow-loris first-frame window: server and client share this
            // test's 4-worker runtime and boot churn can starve the client
            // past it. One fresh-connection retry; a deterministic boot bug
            // (decode/policy/version/lockout) fails the retry too.
            guard.mark("login: retrying after silent pre-challenge EOF");
            login_once(addr, password, guard)
                .await
                .unwrap_or_else(|e| panic!("login retry after silent pre-challenge close: {e}"))
        }
        Err(e) => panic!("login: {e}"),
    }
}

/// Failure kinds of one login attempt.
enum LoginError {
    /// Server closed before the challenge — the silent-reject family.
    ChallengeEof,
    Other(String),
}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoginError::ChallengeEof => write!(
                f,
                "server closed before the SCRAM challenge (silent pre-challenge \
                 reject: slow-loris auth_init window / warmup rate limit / policy)"
            ),
            LoginError::Other(m) => write!(f, "{m}"),
        }
    }
}

async fn login_once(
    addr: std::net::SocketAddr,
    password: &[u8],
    guard: &FlakeGuard,
) -> Result<
    (
        tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>,
        tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>,
        HeldSession,
    ),
    LoginError,
> {
    let attempt_started = Instant::now();
    guard.mark(format!("login attempt: connecting (port {})", addr.port()));
    let username = NormalizedUsername::from_raw("admin").expect("username");
    let client_cfg =
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let connector = TlsConnector::from(client_cfg);
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tcp = TcpStream::connect(addr).await.expect("tcp connect");
    let tls = connector
        .connect(server_name, tcp)
        .await
        .expect("tls handshake");
    let exporter = extract_tls_exporter(&tls).expect("exporter");

    let (mut r, mut w) = split(tls);

    let hs = HandshakeBuilder::new(
        username.clone(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
    )
    .tls_exporter(exporter)
    .accept_new_host(true)
    .build()
    .expect("handshake builder");
    guard.mark("login attempt: tls ready, sending auth_init");

    // auth_init
    let init = hs.auth_init_version(ProtocolVersion(2));
    let init_wire = WireAuthInit {
        user: init.user,
        client_nonce: init.client_nonce.to_vec(),
        binding_mode: init.binding_mode,
        version: init.version,
    };
    write_frame(&mut w, &rmp_serde::to_vec(&init_wire).unwrap())
        .await
        .expect("send auth_init");
    guard.mark("login attempt: auth_init sent, awaiting first frame");

    // challenge
    let ch_bytes = match read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await {
        Ok(b) => {
            guard.mark("login attempt: first frame = challenge");
            b
        }
        // Clean EOF before any frame — the server's silent pre-challenge
        // reject family (handshake.rs closes rejects with no wire error).
        Err(FrameError::PeerEof) => {
            guard.mark("login attempt: first frame = EOF (silent pre-challenge close)");
            match server_close_reason_since(attempt_started) {
                Some(reason) => guard.note("login attempt: server-side close reason", reason),
                None => guard.note(
                    "login attempt: server-side close reason",
                    "not available in the tracing ring",
                ),
            }
            return Err(LoginError::ChallengeEof);
        }
        Err(e) => {
            guard.mark(format!("login attempt: first frame read error: {e}"));
            return Err(LoginError::Other(format!("read challenge: {e}")));
        }
    };
    let challenge = crate::common::decode_signed_challenge(&ch_bytes, &hs);

    // proof
    let mut password_buf = password.to_vec();
    let (proof, derived, am) = hs
        .process_challenge_version(&challenge, &mut password_buf, ProtocolVersion(2))
        .expect("process challenge");
    let proof_wire = WireClientProof {
        client_proof: proof.to_vec(),
    };
    write_frame(&mut w, &rmp_serde::to_vec(&proof_wire).unwrap())
        .await
        .expect("send proof");
    guard.mark("login attempt: proof sent, awaiting auth_ok");

    // auth_ok
    let ok_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read auth_ok");
    let ok_wire = decode_auth_ok(&ok_bytes).unwrap();
    let mut sig32 = [0u8; 32];
    sig32.copy_from_slice(&ok_wire.server_signature);
    let mut pub32 = [0u8; 32];
    pub32.copy_from_slice(&ok_wire.server_pub_key);
    let mut id_sig = [0u8; 64];
    id_sig.copy_from_slice(&ok_wire.identity_sig);
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&ok_wire.session_id);
    let auth_ok = ServerAuthOk {
        server_signature: sig32,
        server_pub_key: pub32,
        identity_sig: id_sig,
        session_id,
        expires_at_ns: ok_wire.expires_at_ns,
        resumption_ticket: None,
        resumption_expires_at_ns: None,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    };
    let _success = hs
        .process_auth_ok(&auth_ok, &derived, &am, |_pin| {})
        .expect("process auth_ok");
    guard.mark("login attempt: auth_ok accepted");

    let session = Activation::new(
        &derived.client_key,
        &am,
        session_id,
        Binding {
            transport: TransportKind::Tcp,
            mode: BindingMode::TlsExporter,
            exporter,
        },
    )
    .run(&mut r, &mut w)
    .await;
    guard.mark("login attempt: session activated");

    Ok((r, w, session))
}

async fn roundtrip<R, W>(
    req: &DbRequest,
    sid: HeldSession,
    rid: u32,
    w: &mut W,
    r: &mut R,
) -> DbResponse
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let bytes = shamir_query_types::wire::codec::wire_encode(req).expect("encode req");
    write_frame(w, &sid.request(rid, bytes))
        .await
        .expect("send request");
    let resp_bytes = tokio::time::timeout(
        Duration::from_secs(10),
        read_frame(r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .expect("response within 10s")
    .expect("read response");
    let resp_envelope = ResponseEnvelope::from_msgpack(&resp_bytes).expect("response envelope");
    shamir_query_types::wire::codec::wire_decode(&resp_envelope.res).expect("decode DbResponse")
}

fn create_table_req(name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(1);
    b.create_table("tb", shamir_query_builder::ddl::create_table(name));
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}

fn write_req(
    table: &str,
    sku: &str,
    qty: i64,
    dict: &std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(2);
    b.try_upsert(
        "ins",
        shamir_query_builder::write::upsert(table)
            .scoped(dict.clone())
            .key(shamir_query_builder::doc! { "sku" => sku })
            .value(shamir_query_builder::doc! { "sku" => sku, "qty" => qty }),
    )
    .unwrap();
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}

fn read_req(
    table: &str,
    dict: &std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(3);
    b.try_query(
        "rd",
        shamir_query_builder::Query::from(table).with_scope(dict.clone()),
    )
    .expect("query build");
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}

// --------------------------------------------------------------------------
// The test
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_written_via_wire_survives_restart() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let guard = FlakeGuard::with_watchdog(
        "data_written_via_wire_survives_restart",
        PERSISTENCE_WATCHDOG,
    );
    let tracing_ring = try_install_global_tracing_ring();
    guard.note(
        "tracing ring",
        if tracing_ring {
            "installed"
        } else {
            "not installed (a global subscriber was already set)"
        },
    );
    guard.mark("test start");

    let temp = TempDir::new().expect("tempdir");
    let data_dir = temp.path().to_path_buf();
    let password: &[u8] = b"correct horse battery staple";

    // ----- BOOT #1: create table + write data -----
    let port: u16 = {
        let handle = launch(data_dir.clone(), 0, password, &guard).await;
        guard.mark("boot #1 launched");
        let addr = handle.first_tls_exporter_addr().expect("bound");

        let (mut r, mut w, sid) = login(addr, password, &guard).await;
        guard.mark("boot #1 authenticated");

        // create_table requires superuser — admin is bootstrapped as such.
        let create = roundtrip(&create_table_req("widgets"), sid, 1, &mut w, &mut r).await;
        match &create {
            DbResponse::Batch { .. } => {}
            other => panic!("create_table failed: {:?}", other),
        }
        guard.mark("boot #1 table created");

        let dict_client = shamir_client::Client::connect(shamir_client::ConnectOptions {
            addr,
            server_name: "localhost".to_string(),
            username: "admin".to_string(),
            password: Zeroizing::new(password.to_vec()),
            accept_new_host: true,
            trusted_pin: None,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        })
        .await
        .expect("dictionary client connect");
        let dict =
            crate::common::repo_field_dict(&dict_client, "default", "main", &["sku", "qty"]).await;

        let written = roundtrip(
            &write_req("widgets", "X1", 42, &dict),
            sid,
            2,
            &mut w,
            &mut r,
        )
        .await;
        match &written {
            DbResponse::Batch { response } => {
                assert!(response.results.contains_key(&OpSlot(0)));
            }
            other => panic!("write failed: {:?}", other),
        }

        // Read back inside the same boot to confirm the path works.
        let read = roundtrip(&read_req("widgets", &dict), sid, 3, &mut w, &mut r).await;
        match &read {
            DbResponse::Batch { response } => {
                let rd = response.results.get(&OpSlot(0)).expect("rd alias");
                assert_eq!(rd.records.len(), 1);
                assert_eq!(
                    crate::common::record_str(&rd.records[0], dict.as_ref(), "sku"),
                    Some("X1")
                );
                assert_eq!(
                    crate::common::record_i64(&rd.records[0], dict.as_ref(), "qty"),
                    Some(42)
                );
            }
            other => panic!("read failed inside boot #1: {:?}", other),
        }
        guard.mark("boot #1 write and read verified");
        dict_client.close().await;

        guard.mark("boot #1 closing clients");
        let _ = w.shutdown().await;
        let mut tmp = [0u8; 1];
        let _ = r.read(&mut tmp).await;
        let port = addr.port();
        handle.shutdown().await;
        guard.mark("boot #1 shutdown done");
        port
    };

    // ----- BOOT #2: same data_dir, expect data + table to still be there -----
    let handle = launch(data_dir.clone(), port, password, &guard).await;
    guard.mark("boot #2 launched");
    let addr = handle
        .first_tls_exporter_addr()
        .expect("bound after restart");
    assert_eq!(addr.port(), port, "second boot must reuse the same port");

    let (mut r, mut w, sid) = login(addr, password, &guard).await;
    guard.mark("boot #2 authenticated");
    let dict_client = shamir_client::Client::connect(shamir_client::ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(password.to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("post-restart dictionary client connect");
    let dict =
        crate::common::repo_field_dict(&dict_client, "default", "main", &["sku", "qty"]).await;
    let read = roundtrip(&read_req("widgets", &dict), sid, 1, &mut w, &mut r).await;
    match &read {
        DbResponse::Batch { response } => {
            let rd = response
                .results
                .get(&OpSlot(0))
                .expect("rd alias must exist after restart");
            assert_eq!(
                rd.records.len(),
                1,
                "exactly one record must survive restart; got {}",
                rd.records.len()
            );
            assert_eq!(
                crate::common::record_str(&rd.records[0], dict.as_ref(), "sku"),
                Some("X1"),
                "sku must match what was written in boot #1"
            );
            assert_eq!(
                crate::common::record_i64(&rd.records[0], dict.as_ref(), "qty"),
                Some(42),
                "qty must match what was written in boot #1"
            );
        }
        DbResponse::Error { fault } => {
            let (code, message) = shamir_server::db_handler::db_fault_parts(fault);
            panic!("expected persisted data, got error {{ code: {code:?}, message: {message:?} }}");
        }
        other => panic!("expected Batch on second boot read, got {:?}", other),
    }
    guard.mark("boot #2 persisted record read");

    dict_client.close().await;
    let _ = w.shutdown().await;
    let mut tmp = [0u8; 1];
    let _ = r.read(&mut tmp).await;
    handle.shutdown().await;
}
