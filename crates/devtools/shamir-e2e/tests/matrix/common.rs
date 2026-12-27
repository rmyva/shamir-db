//! Shared fixture: one live server with TCP+TLS, WebSocket, plain TCP,
//! browser-profile WebSocket, IPC, QUIC and browser-profile QUIC listeners.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr;
use std::time::Duration;

use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::dict::FieldResolver;
use shamir_client::builder::doc;
use shamir_client::builder::write::upsert;
use shamir_client::builder::Query;
use shamir_client::{
    BatchRequest, BatchResponse, BrowserWsOptions, Client, ConnectOptions, ReconnectOptions,
    WssTrust,
};
use shamir_query_types::read::OpSlot;

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, SecurityConfig,
    TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};
use shamir_test_diag::FlakeGuard;
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};

pub const USERNAME: &str = "admin";
pub const PASSWORD: &[u8] = b"correct horse battery staple";

/// First origin the fixture's browser listener allows.
pub const BROWSER_ORIGIN: &str = "https://shamir.test";
/// Second allowed origin of the same listener.
pub const SECOND_BROWSER_ORIGIN: &str = "https://second.shamir.test";

pub struct Matrix {
    pub handle: ServerHandle,
    pub tcp: SocketAddr,
    pub ws: SocketAddr,
    pub plain: SocketAddr,
    pub ws_browser: SocketAddr,
    /// Isolated local-IPC endpoint (`kind: unix`, binding mode 0x00): a
    /// Unix socket path (POSIX) or a Windows Named Pipe name derived from
    /// the fixture's own temp dir (unique per boot).
    pub ipc: String,
    pub quic: SocketAddr,
    /// Browser-profile QUIC (WebTransport), the allowlist of `ws_browser`.
    pub quic_browser: SocketAddr,
    _temp: TempDir,
    cert_pem: Vec<u8>,
}

impl Matrix {
    /// Trust anchor for the server's self-signed certificate.
    pub fn browser_trust(&self) -> WssTrust {
        WssTrust::pem(&self.cert_pem).expect("trust generated cert")
    }

    pub async fn shutdown(self) {
        self.handle.shutdown().await;
    }
}

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn listener(kind: ListenerKind, profile: ProfileKind, path: Option<String>) -> ListenerConfig {
    ListenerConfig {
        kind,
        addr: "127.0.0.1:0".into(),
        profile: Some(profile),
        path,
        kdf_override: None,
        browser_origin_allowlist: vec![],
        authority: None,
    }
}

/// Local-IPC listener address (see [`Matrix::ipc`]): a socket path inside
/// `temp` on POSIX; on Windows a Named Pipe name reusing `temp`'s randomly
/// generated directory name purely as a per-test uniqueness tag.
fn ipc_addr(temp: &TempDir) -> String {
    #[cfg(unix)]
    {
        temp.path()
            .join("shamir-matrix.sock")
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        let tag = temp
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("shamir-matrix");
        format!(r"\\.\pipe\{tag}")
    }
}

fn ipc_listener(path: String) -> ListenerConfig {
    ListenerConfig {
        kind: ListenerKind::Unix,
        addr: path,
        profile: Some(ProfileKind::Plain),
        path: None,
        kdf_override: None,
        browser_origin_allowlist: vec![],
        authority: None,
    }
}

fn browser_listener(path: String) -> ListenerConfig {
    ListenerConfig {
        kind: ListenerKind::Ws,
        addr: "127.0.0.1:0".into(),
        profile: Some(ProfileKind::TlsNoExport),
        path: Some(path),
        kdf_override: None,
        browser_origin_allowlist: vec![
            BROWSER_ORIGIN.to_string(),
            SECOND_BROWSER_ORIGIN.to_string(),
        ],
        authority: None,
    }
}

fn webtransport_listener() -> ListenerConfig {
    ListenerConfig {
        kind: ListenerKind::Quic,
        path: None,
        ..browser_listener(String::new())
    }
}

fn make_config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![
            listener(ListenerKind::Tcp, ProfileKind::TlsExporter, None),
            listener(
                ListenerKind::Ws,
                ProfileKind::TlsExporter,
                Some("/shamir/v1".to_string()),
            ),
            listener(ListenerKind::Tcp, ProfileKind::Plain, None),
            browser_listener("/shamir/v1/browser".to_string()),
            ipc_listener(ipc_addr(temp)),
            listener(ListenerKind::Quic, ProfileKind::TlsExporter, None),
            webtransport_listener(),
        ],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        // auth_init rate limit ABOVE the default 10/s: the limiter runs a
        // 60-second post-boot warmup window in which the effective rate is
        // rate/4 (shamir-connect `InMemoryRateLimiter::effective_rate_per_sec`,
        // `WARMUP_DIVISOR = 4`), i.e. 2 tokens of burst capacity at the
        // default. The matrix boots fresh servers per test and several legs
        // dial 5+ SCRAM sessions back-to-back (plus one first frame per
        // reconnect) within that window, so the default starves the
        // third handshake — the server drops the connection before the
        // challenge and the client sees `PeerEof`. 1_000/s gives a 250-token
        // warmup bucket, far above any leg's dial count.
        security: SecurityConfig {
            auth_init_rate_per_second: 1_000,
            ..Default::default()
        },
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

pub async fn boot() -> Matrix {
    boot_with(|_| {}).await
}

/// [`boot`] with the configuration adjusted by `adjust`.
pub async fn boot_with(adjust: impl FnOnce(&mut Config)) -> Matrix {
    let guard = FlakeGuard::new("matrix server boot");
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let mut config = make_config(&temp);
    adjust(&mut config);
    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config,
        bootstrap: BootstrapMode::Password {
            username: USERNAME.into(),
            password: Zeroizing::new(PASSWORD.to_vec()),
        },
    };
    let handle = launcher.launch().await.expect("launcher boot");
    guard.mark("launcher boot done");
    let tcp = handle.bound_addrs[0].expect("listener bound");
    let ws = handle.bound_addrs[1].expect("listener bound");
    let plain = handle.bound_addrs[2].expect("listener bound");
    let ws_browser = handle.bound_addrs[3].expect("listener bound");
    let ipc = handle.bound_ipc_paths[4]
        .clone()
        .expect("ipc listener bound");
    let quic = handle.bound_addrs[5].expect("listener bound");
    let quic_browser = handle.bound_addrs[6].expect("listener bound");
    let cert_pem = std::fs::read(temp.path().join("cert.pem")).expect("generated cert");
    guard.mark("fixture ready");
    Matrix {
        handle,
        tcp,
        ws,
        plain,
        ws_browser,
        ipc,
        quic,
        quic_browser,
        _temp: temp,
        cert_pem,
    }
}

pub async fn tls_connect(addr: SocketAddr) -> TlsStream<TcpStream> {
    let config = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
        .expect("client TLS config");
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let tcp = TcpStream::connect(addr).await.expect("TCP connect");
    TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .expect("TLS handshake")
}

/// The server closes `connection` without being sent anything more.
pub async fn assert_disconnected<R: AsyncRead + Unpin>(connection: &mut R) {
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(30), connection.read(&mut byte))
        .await
        .expect("the server closes the connection");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
}

pub fn options(addr: SocketAddr) -> ConnectOptions {
    {
        let mut new_options = ConnectOptions::new(
            addr,
            "localhost".into(),
            USERNAME.into(),
            Zeroizing::new(PASSWORD.to_vec()),
        );
        new_options.accept_new_host = true;
        new_options.connect_timeout = Some(Duration::from_secs(10));
        new_options.handshake_timeout = Some(Duration::from_secs(60));
        new_options.request_timeout = Some(Duration::from_secs(30));
        new_options
    }
}

pub fn reconnect_options(addr: SocketAddr) -> ReconnectOptions {
    {
        let mut new_options = ReconnectOptions::new(addr, "localhost".into());
        new_options.connect_timeout = Some(Duration::from_secs(10));
        new_options.handshake_timeout = Some(Duration::from_secs(60));
        new_options.request_timeout = Some(Duration::from_secs(30));
        new_options
    }
}

pub fn browser_session_options(matrix: &Matrix) -> BrowserWsOptions {
    BrowserWsOptions::new(
        options(matrix.ws_browser),
        BROWSER_ORIGIN,
        matrix.browser_trust(),
    )
}

/// Database/repository/table setup only — the DDL portion of
/// [`exercise`], WITHOUT the separate `sku` seed row, so callers that
/// expect exactly one row (e.g. the numeric legs' `full_row`) can reuse
/// the existing fixture DDL safely.
pub async fn create_db_and_items(client: &Client, db: &str) {
    let mut mk_db = Batch::new();
    mk_db.id(1);
    mk_db.create_db("mk", ddl::create_db(db));
    let resp = client
        .execute("default", mk_db.build())
        .await
        .expect("create db");
    assert!(resp.results.contains_key(&OpSlot(0)));

    let mut mk_table = Batch::new();
    mk_table.id(2);
    mk_table.create_repo("mr", ddl::create_repo("main"));
    mk_table.create_table("tb", ddl::create_table("items").repo("main"));
    let resp = client
        .execute(db, mk_table.build())
        .await
        .expect("create table");
    assert!(resp.results.contains_key(&OpSlot(0)));
    assert!(resp.results.contains_key(&OpSlot(1)));
}

pub async fn exercise(client: &Client, db: &str) {
    client.ping().await.expect("ping");
    create_db_and_items(client, db).await;

    // Register the write spellings against the repo's dictionary (dump +
    // touch missing, fenced on the dumped Inc) BEFORE building any op:
    // the builder refuses names that are not pinned in a registered scope.
    let dict = repo_field_dict(client, db, "main", &["sku", "qty"]).await;
    let mut batch = Batch::new();
    batch.id(3);
    batch
        .try_upsert(
            "ins",
            upsert("items")
                .scoped(dict.clone())
                .key(doc! { "sku" => "X1" })
                .value(doc! { "sku" => "X1", "qty" => 42 }),
        )
        .unwrap();
    batch
        .try_query("rd", Query::from("items").with_scope(dict.clone()))
        .expect("query build");
    let resp = client
        .execute_with_touch(db, batch.build())
        .await
        .expect("rw");
    let rd = resp.results.get(&OpSlot(1)).expect("rd result");
    assert_eq!(rd.records.len(), 1);
    assert_eq!(rd.records[0].get_value_str("sku"), Some("X1"));
    assert_eq!(rd.records[0].get_value_i64("qty"), Some(42));
}

// --- Numeric-body-codec legs (wire-dict-5): shared derived literals --------
//
// Every literal below is recounted byte by byte, twice, and the recount
// method is stated.

/// Numeric `Ping`: a unit-variant request body is the bare unsigned
/// variant id. `Ping` owns id 0, so the body is the single positive
/// fixint byte. Recount (1): 1 byte, [0x00]. Recount (2): a bare
/// `0x00` is one byte by msgpack definition.
pub const NUM_PING: &[u8] = &[0x00];
/// Numeric `Pong`: `Pong` also owns numeric id 0, so the reply body is
/// the single byte [0x00]. Recount (1): 1 byte. Recount (2): 1 byte.
pub const NUM_PONG: &[u8] = &[0x00];
/// Named `Ping`, as the retired named encoder wrote it: internally
/// tagged `{"op":"ping"}`: fixmap1(0x81), "op"(0xa2 6f 70), "ping"(0xa4
/// 70 69 6e 67). Recount (1): 1 + (1+2) + (1+4) = 9 bytes. Recount (2):
/// map header 1, key `op` = 1 marker + 2 chars = 3, value `ping` = 1
/// marker + 4 chars = 5; 1 + 3 + 5 = 9. Also confirmed against the
/// root-admission test sample in `shamir-query-types`.
pub const NAMED_PING: &[u8] = &[0x81, 0xa2, 0x6f, 0x70, 0xa4, 0x70, 0x69, 0x6e, 0x67];
/// Named `Pong`, the retired named reply form:
/// `{"kind":"pong"}`: fixmap1(0x81), "kind"(0xa4 6b 69 6e 64), "pong"
/// (0xa4 70 6f 6e 67). Recount (1): 1 + 5 + 5 = 11. Recount (2):
/// map header 1, key `kind` = 1+4 = 5, value `pong` = 1+4 = 5; 11.
pub const NAMED_PONG: &[u8] = &[
    0x81, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa4, 0x70, 0x6f, 0x6e, 0x67,
];
/// Strict-invalid numeric root: one-entry fixmap `{99: nil}` (0x81,
/// positive fixint 99 = 0x63, nil = 0xc0); no `DbRequest` variant owns
/// id 99. Recount (1): 3 bytes. Recount (2): 1 (map) + 1 (key) + 1
/// (value) = 3.
pub const INVALID_NUMERIC: &[u8] = &[0x81, 0x63, 0xc0];
/// Unclassifiable body: the empty fixmap (0x80) — it has no first key, so
/// the root check refuses it. Recount (1): 1 byte. Recount (2): 1 byte.
pub const UNCLASSIFIABLE: &[u8] = &[0x80];

/// `DbResponse::Error { code: "invalid_request", message:
/// "invalid_request" }` in the retired named form — the named error
/// body every refusal through a classified-named path returns (REST
/// 400 for an unclassifiable body, native reply for an unclassifiable
/// body). Shape: fixmap3(0x83), "kind"(0xa4 6b 69 6e 64) "error"(0xa5
/// 65 72 72 6f 72), "code"(0xa4 63 6f 64 65) fixstr15(0xaf) + 15
/// bytes, "message"(0xa7 6d 65 73 73 61 67 65) fixstr15(0xaf) + 15
/// bytes. `invalid_request` is 15 characters, so its fixstr marker is
/// 0xa0 | 15 = 0xaf (NOT 0xbd, which would be 29 characters).
///
/// Recount (1): 1 + (1+4) + (1+5) + (1+4) + (1+15) + (1+7) + (1+15)
/// = 1+5+6+5+16+8+16 = 57 bytes. Recount (2): the two 16-byte fields
/// are 1 marker + 15 payload each; strings `kind`/`error`/`code`/
/// `message` contribute 5/6/5/8 with their markers; plus the map
/// header 1 → 57. The function also `assert_eq!`s its own length.
pub fn named_error_invalid_request() -> Vec<u8> {
    let mut out = Vec::with_capacity(57);
    out.extend_from_slice(&[
        0x83, 0xa4, b'k', b'i', b'n', b'd', 0xa5, b'e', b'r', b'r', b'o', b'r', 0xa4, b'c', b'o',
        b'd', b'e', 0xaf,
    ]);
    out.extend_from_slice(b"invalid_request");
    out.extend_from_slice(&[0xa7, b'm', b'e', b's', b's', b'a', b'g', b'e', 0xaf]);
    out.extend_from_slice(b"invalid_request");
    assert_eq!(out.len(), 57, "named error literal recount");
    out
}

/// The ONE batch both codec twins run on every transport: upsert a fixed
/// key, then read the table back. Idempotent, so the named run and the
/// numeric run must produce identical rows — a no-op numeric write is
/// caught because the row it must overwrite carries a different marker.
pub async fn roundtrip_batch(client: &Client, db: &str) -> BatchRequest {
    // Register the write spellings against the repo's dictionary (dump +
    // touch missing, fenced on the dumped Inc) BEFORE building the op.
    let dict = repo_field_dict(client, db, "main", &["k", "marker", "n"]).await;
    let mut batch = Batch::new();
    batch.id(4);
    batch
        .try_upsert(
            "up",
            upsert("items")
                .scoped(dict.clone())
                .key(doc! { "k" => "e2e" })
                .value(doc! { "k" => "e2e", "marker" => "numeric-roundtrip", "n" => 7 }),
        )
        .expect("upsert op builds");
    batch
        .try_query("rd", Query::from("items").with_scope(dict))
        .expect("query build");
    batch.build()
}

/// The FULL row — the whole returned `Record` value as a typed
/// `QueryValue`, not a projection — of the single `rd` record. Every
/// field is compared and extras are REJECTED by the exact key-set
/// assertion below; the expected field values are asserted here so both
/// codec legs check the same full content exactly once (the expected
/// typed row itself is [`expected_full_row`]).
///
/// A named row also carries its record id as `_id`: it is checked and
/// removed, since the two legs write to different databases.
///
/// Whole-row equality note: the engine's upsert MERGE branch
/// (`shamir-engine-table` `write/set/execute.rs` lines 27-34 and 168-171:
/// `lookup_existing_for_set` then `merge_storage_bytes` patching the old
/// bytes) overlays the stored record with the written fields, so the
/// stored row is exactly the three written fields `k`/`marker`/`n` —
/// nothing more, nothing less.
pub fn full_row(resp: &BatchResponse) -> QueryValue {
    let rd = resp.results.get(&OpSlot(1)).expect("rd result");
    assert_eq!(rd.records.len(), 1, "fixed-key upsert leaves one row");
    let value = rd.records[0].as_value();
    let QueryValue::Map(map) = &*value else {
        panic!("row is a map object, got {value:?}")
    };
    let mut map = map.clone();
    let id = map.shift_remove("_id").expect("named row carries `_id`");
    assert!(
        id.as_str().is_some_and(|id| RecordId::from_str(id).is_ok()),
        "`_id` is a record id: {id:?}"
    );
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["k", "marker", "n"] as [&str; 3],
        "full row holds exactly k/marker/n — no extra fields, none missing"
    );
    assert_eq!(map["k"], "e2e", "full row key field");
    assert_eq!(map["marker"], "numeric-roundtrip", "full row marker");
    assert_eq!(map["n"], 7, "full row n");
    QueryValue::Map(map)
}

/// The expected full row, built typed: exactly `k="e2e"`,
/// `marker="numeric-roundtrip"`, `n=7`. Compared whole (typed
/// `QueryValue` equality — map equality is order-insensitive) against
/// each leg's [`full_row`].
pub fn expected_full_row() -> QueryValue {
    let mut map = QueryValue::Map(Default::default());
    let QueryValue::Map(m) = &mut map else {
        unreachable!()
    };
    m.insert("k".to_string(), QueryValue::Str("e2e".to_string()));
    m.insert(
        "marker".to_string(),
        QueryValue::Str("numeric-roundtrip".to_string()),
    );
    m.insert("n".to_string(), QueryValue::Int(7));
    map
}

/// Local field dictionary for a repo's published fields, resolved through
/// the client's interner cache (numeric field-ID wire §B). Names absent
/// from the dumped dictionary are minted first through the client's op-61
/// touch (an explicit control batch), exactly the way a real caller
/// registers novel spellings before building any op (field-id-wire §B.2
/// and §B.4: the builder lowers only against pinned, registered names).
pub async fn repo_field_dict(
    client: &Client,
    db: &str,
    repo: &str,
    names: &[&str],
) -> Rc<dyn FieldResolver> {
    client
        .dump_repo(db, repo)
        .await
        .expect("interner dump must succeed");
    let missing: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| client.resolve_field(db, repo, name).is_none())
        .collect();
    if !missing.is_empty() {
        client
            .touch_fields(db, repo, &missing)
            .await
            .expect("interner touch must register the novel names");
    }
    for name in names {
        assert!(
            client.resolve_field(db, repo, name).is_some(),
            "field {name:?} missing from the {db}.{repo} dictionary"
        );
    }
    let scope = client
        .repo_scope(db, repo)
        .expect("dump must deliver the dictionary scope and incarnation");
    Rc::new(scope)
}
