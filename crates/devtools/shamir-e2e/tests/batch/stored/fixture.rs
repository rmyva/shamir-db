//! A real server plus a superuser client, and the helpers the suites share.

use std::net::SocketAddr;
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl::{self, RepoEngine};
use shamir_client::{Client, ClientError, ConnectOptions};
use shamir_connect::common::crypto::derive_session_hmac_key;
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::hmac::{canonical_batch_op, compute_tag_hex};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};
use shamir_types::access::principal64;

pub const TABLE: &str = "items";
const PASSWORD: &str = "correct horse battery staple";

fn config(temp: &TempDir) -> Config {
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
        kdf_defaults: KdfConfig {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".into(),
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
    }
}

pub struct Fixture {
    pub client: Client,
    pub db: String,
    addr: SocketAddr,
    server: ServerHandle,
    _data: TempDir,
}

impl Fixture {
    /// Boots a server and creates `db` with a persistent repo `main` and [`TABLE`].
    pub async fn boot(db: &str) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let data = TempDir::new().expect("tempdir");
        let launcher = ServerLauncher {
            node_mode: Default::default(),
            config: config(&data),
            bootstrap: BootstrapMode::Password {
                username: "admin".into(),
                password: Zeroizing::new(PASSWORD.as_bytes().to_vec()),
            },
        };
        let server = Box::pin(launcher.launch()).await.expect("launcher boot");
        let addr = server.first_tls_exporter_addr().expect("bound");
        let client = connect(addr, "admin", PASSWORD).await;

        let mut create_db = Batch::new();
        create_db.id(1);
        create_db.create_db("mk", ddl::create_db(db));
        client
            .execute("default", create_db.build())
            .await
            .expect("create db");
        let mut create_repo = Batch::new();
        create_repo.id(2);
        create_repo.create_repo("mr", ddl::create_repo("main").engine(RepoEngine::Fjall));
        create_repo.create_table("tb", ddl::create_table(TABLE).repo("main"));
        client
            .execute(db, create_repo.build())
            .await
            .expect("create repo and table");

        Self {
            client,
            db: db.to_string(),
            addr,
            server,
            _data: data,
        }
    }

    /// A second session: an ordinary user without any role.
    pub async fn ordinary_client(&self) -> Client {
        self.ordinary_user().await.0
    }

    /// [`Self::ordinary_client`] with the user's principal id.
    pub async fn ordinary_user(&self) -> (Client, u64) {
        let password = "ordinary-passphrase-1";
        let user_id = self
            .client
            .create_scram_user("ordinary", Zeroizing::new(password.to_string()), Vec::new())
            .await
            .expect("create ordinary user");
        let principal = principal64(user_id.try_into().expect("16-byte user id"));
        (connect(self.addr, "ordinary", password).await, principal)
    }

    pub async fn run(&self, op: BatchOp) -> Result<BatchResponse, ClientError> {
        run_as(&self.client, &self.db, op).await
    }

    /// Run one admin op and return the members of its positional result.
    pub async fn admin(&self, op: BatchOp) -> Vec<DVal> {
        let response = self.run(op).await.expect("admin op");
        let record = &response.results[&OpSlot(0)].records[0];
        let QueryRecord::Result(DVal::Array(values), None) = record else {
            panic!("expected a positional admin result, got {record:?}");
        };
        values.clone()
    }

    /// The HMAC confirmation tag of `op` for this session.
    pub fn sign(&self, op: &BatchOp) -> String {
        let key = derive_session_hmac_key(&self.client.session_id());
        let canonical = canonical_batch_op(&self.db, op).expect("canonical op");
        compute_tag_hex(&key, &canonical)
    }

    pub async fn shutdown(self) {
        self.client.close().await;
        self.server.shutdown().await;
    }
}

async fn connect(addr: SocketAddr, username: &str, password: &str) -> Client {
    Box::pin(Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: username.into(),
        password: Zeroizing::new(password.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    }))
    .await
    .expect("connect")
}

pub async fn run_as(client: &Client, db: &str, op: BatchOp) -> Result<BatchResponse, ClientError> {
    let mut batch = Batch::new();
    batch.id(1);
    batch.op("op", op);
    client.execute(db, batch.build()).await
}

/// The server refused the request with this stable fault code.
pub fn assert_refused<T: std::fmt::Debug>(result: Result<T, ClientError>, expected: &str) {
    match result {
        Err(ClientError::Db { code, .. }) => assert_eq!(code, expected),
        other => panic!("expected a `{expected}` refusal, got {other:?}"),
    }
}

/// Base64 of a module that ignores its input and returns `msgpack`.
pub fn module_returning(msgpack: &[u8]) -> String {
    let data: String = msgpack.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let length = msgpack.len();
    module_b64(&format!(
        r#"(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (data (i32.const 512) "{data}")
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or (i64.shl (i64.const 512) (i64.const 32)) (i64.const {length}))))"#
    ))
}

pub fn module_b64(wat: &str) -> String {
    STANDARD.encode(wat::parse_str(wat).expect("valid WAT"))
}
