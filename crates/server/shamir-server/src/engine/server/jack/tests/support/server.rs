//! The listener over a real transport, handler, directory and database, without
//! the other listeners of a server.

use std::cell::RefCell;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use metrics::LocalRecorderGuard;
use metrics_exporter_prometheus::PrometheusRecorder;
use shamir_connect::common::crypto::{Ed25519Keypair, StoredKey};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::SessionStore;
use shamir_connect::server::user_record::UserRecord;
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_types::access::{ResourceMeta, ResourcePath};
use tempfile::TempDir;
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::JackClient;
use crate::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig,
    ProfileKind, SecurityConfig, TlsConfig,
};
use crate::conn_limiter::ConnLimiter;
use crate::connection::ConnTasks;
use crate::db_handler::{AdminGlue, QueryLimitsCap, ShamirDbHandler};
use crate::observability::ListenerHealth;
use crate::ports::DirectoryPorts;
use crate::server::jack::listener::Seams;
use crate::server::jack::{bind_jack_listener, JackServices};
use crate::server::server_handle::HttpListenerOutcome;
use crate::server_meta::ServerMetaStore;
use crate::user_directory::{FjallUserDirectory, ScramDerivationGate};

thread_local! {
    static LOCAL_METRICS_RECORDER: RefCell<Option<LocalRecorderGuard<'static>>> = const { RefCell::new(None) };
}

pub(in crate::engine::server::jack::tests) const AUDIENCE: &str = "https://db.example.test/mcp";

/// Keeps every audit record.
#[derive(Default)]
pub(in crate::engine::server::jack::tests) struct KeptAudit(parking_lot::Mutex<Vec<AuditEntry>>);

impl AuditAppender for KeptAudit {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.0.lock().push(entry.clone());
        Ok(())
    }

    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// The runtime of the listener. The futures of the engine need a roomy stack in
/// a test build.
struct RoomyRuntime(Option<Runtime>);

impl RoomyRuntime {
    fn new(worker_threads: usize, recorder: Option<&'static PrometheusRecorder>) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(worker_threads)
            .thread_stack_size(64 * 1024 * 1024)
            .on_thread_start(move || {
                if let Some(recorder) = recorder {
                    LOCAL_METRICS_RECORDER.with(|slot| {
                        *slot.borrow_mut() = Some(metrics::set_default_local_recorder(recorder));
                    });
                }
            })
            .on_thread_stop(|| {
                LOCAL_METRICS_RECORDER.with(|slot| {
                    slot.borrow_mut().take();
                });
            })
            .enable_all()
            .build();
        Self(Some(runtime.expect("runtime")))
    }

    async fn run<T: Send + 'static>(&self, work: impl Future<Output = T> + Send + 'static) -> T {
        let runtime = self.0.as_ref().expect("taken only at the end");
        runtime.spawn(work).await.expect("the work panicked")
    }
}

impl Drop for RoomyRuntime {
    fn drop(&mut self) {
        // An async test must not wait for the threads of another runtime.
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// What a listener leaves when it has ended.
pub(in crate::engine::server::jack::tests) struct Ended {
    pub(in crate::engine::server::jack::tests) services: JackServices,
    _dir: TempDir,
    _runtime: RoomyRuntime,
}

/// A running listener with the database `app`: the repositories `main` and
/// `second`, each with the tables `users` and `notes`, open to every account.
pub(in crate::engine::server::jack::tests) struct JackServer {
    addr: SocketAddr,
    answer_key: [u8; 32],
    pub(in crate::engine::server::jack::tests) audit: Arc<KeptAudit>,
    pub(in crate::engine::server::jack::tests) shamir: Arc<ShamirDb>,
    pub(in crate::engine::server::jack::tests) services: JackServices,
    pub(in crate::engine::server::jack::tests) health: Arc<ListenerHealth>,
    shutdown: CancellationToken,
    task: JoinHandle<HttpListenerOutcome>,
    dir: TempDir,
    runtime: RoomyRuntime,
}

impl JackServer {
    pub(in crate::engine::server::jack::tests) async fn start() -> Self {
        Self::start_on(2, None, |_| {}).await
    }

    pub(in crate::engine::server::jack::tests) async fn start_with(
        change: impl FnOnce(&mut Config),
    ) -> Self {
        Self::start_on(2, None, change).await
    }

    /// A one-worker listener with a recorder installed on its worker thread.
    pub(in crate::engine::server::jack::tests) async fn start_with_local_recorder(
        recorder: &'static PrometheusRecorder,
    ) -> Self {
        Self::start_on(1, Some(recorder), |_| {}).await
    }

    async fn start_on(
        worker_threads: usize,
        recorder: Option<&'static PrometheusRecorder>,
        change: impl FnOnce(&mut Config),
    ) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = jack_config(dir.path());
        change(&mut config);
        let runtime = RoomyRuntime::new(worker_threads, recorder);
        let parts = runtime.run(Parts::start(config)).await;
        Self {
            addr: parts.addr,
            answer_key: parts.answer_key,
            audit: parts.audit,
            shamir: parts.shamir,
            services: parts.services,
            health: parts.health,
            shutdown: parts.shutdown,
            task: parts.task,
            dir,
            runtime,
        }
    }

    /// Run `work` beside the listener, where the engine has a roomy stack.
    pub(in crate::engine::server::jack::tests) async fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> T {
        self.runtime.run(work).await
    }

    pub(in crate::engine::server::jack::tests) async fn set_mode(
        &self,
        path: &ResourcePath,
        meta: &ResourceMeta,
    ) {
        self.shamir
            .set_resource_meta(path, meta)
            .await
            .expect("set rights");
    }

    pub(in crate::engine::server::jack::tests) fn user(
        &self,
        name: &str,
        superuser: bool,
    ) -> [u8; 16] {
        insert_user(&self.services.user_dir, name, superuser)
    }

    pub(in crate::engine::server::jack::tests) fn enroll(
        &self,
        name: &str,
        seed: [u8; 32],
    ) -> String {
        enroll_key(&self.services.user_dir, name, seed)
    }

    /// An account with a key, and a client that holds it.
    pub(in crate::engine::server::jack::tests) async fn caller(
        &self,
        name: &str,
        superuser: bool,
    ) -> JackClient {
        self.user(name, superuser);
        let seed = seed_of(name);
        self.enroll(name, seed);
        self.client(seed).await
    }

    pub(in crate::engine::server::jack::tests) async fn client(
        &self,
        seed: [u8; 32],
    ) -> JackClient {
        JackClient::new(self.addr, AUDIENCE, seed, self.answer_key).await
    }

    /// The field names of `app.main` that have an id.
    pub(in crate::engine::server::jack::tests) async fn registered(
        &self,
        names: &[&str],
    ) -> Vec<String> {
        self.registered_in("main", names).await
    }

    /// The field names of a repository of `app` that have an id.
    pub(in crate::engine::server::jack::tests) async fn registered_in(
        &self,
        repo: &str,
        names: &[&str],
    ) -> Vec<String> {
        let repo = self
            .shamir
            .get_db("app")
            .and_then(|db| db.get_repo(repo))
            .expect("repository");
        let manager = repo.repo_interner().await.expect("dictionary");
        let interner = manager.get().await.expect("dictionary");
        let known = names.iter().filter(|name| interner.get_ind(name).is_some());
        known.map(|name| (*name).to_owned()).collect()
    }

    pub(in crate::engine::server::jack::tests) fn begin_shutdown(&self) {
        self.shutdown.cancel();
    }

    /// End the listener and wait until its sessions are gone.
    pub(in crate::engine::server::jack::tests) async fn stop(self) -> Ended {
        self.shutdown.cancel();
        self.task.await.expect("listener task");
        assert!(self.health.all_up(), "the listener ended with an error");
        Ended {
            services: self.services,
            _dir: self.dir,
            _runtime: self.runtime,
        }
    }
}

/// What runs, without what it runs on.
struct Parts {
    addr: SocketAddr,
    answer_key: [u8; 32],
    audit: Arc<KeptAudit>,
    shamir: Arc<ShamirDb>,
    services: JackServices,
    health: Arc<ListenerHealth>,
    shutdown: CancellationToken,
    task: JoinHandle<HttpListenerOutcome>,
}

impl Parts {
    async fn start(config: Config) -> Self {
        let user_dir = FjallUserDirectory::open(config.data_dir.join("users")).expect("directory");
        let user_dir = Arc::new(user_dir);
        let meta =
            ServerMetaStore::open_or_init(config.data_dir.join("meta")).expect("server meta");
        let (audit, audit_writer) = kept_audit();
        let sessions = Arc::new(SessionStore::new());
        let families = Arc::new(SessionFamilyStore::new());
        let gate = ScramDerivationGate::new(Arc::new(Argon2Semaphore::with_capacity(1)));
        let gate = Arc::new(gate);
        // As a server start does it, so that `drop_user` reaches the directory.
        let ports =
            DirectoryPorts::new(Arc::clone(&user_dir), KdfParams::DEFAULT, Arc::clone(&gate));
        let (user_admin, principals) = ports.into_trait_objects();
        let shamir = ShamirDb::init_memory()
            .await
            .expect("database")
            .with_user_admin_port(user_admin)
            .with_principal_resolver(principals);
        let shamir = Arc::new(shamir);
        let admin = AdminGlue {
            user_dir: Arc::clone(&user_dir),
            kdf: KdfParams::DEFAULT,
            tables_registry: None,
            derivation_gate: gate,
        };
        let handler = ShamirDbHandler::with_admin(Arc::clone(&shamir), admin)
            .with_audit_writer(Arc::clone(&audit_writer))
            .with_query_limits(QueryLimitsCap::from(&config.security.query_limits))
            .with_session_store(Arc::clone(&sessions))
            .with_session_family_store(Arc::clone(&families));
        handler.drop_state_of_expired_sessions(&families);
        let shutdown = CancellationToken::new();
        let services = JackServices {
            handler: Arc::new(handler),
            user_dir,
            families,
            sessions,
            audit: audit_writer,
            tasks: ConnTasks::new(shutdown.clone()),
            // The speed of the machine does not decide what a shutdown answers.
            seams: Seams {
                drain: Some(Duration::from_secs(60)),
                ..Seams::default()
            },
        };
        let limiter = ConnLimiter::new(64);
        let per_ip = limiter.per_ip(64);
        let health = Arc::new(ListenerHealth::default());
        let (addr, task) = bind_jack_listener(
            &config,
            services.clone(),
            &meta,
            (limiter, per_ip),
            Arc::clone(&health),
            shutdown.clone(),
        )
        .await
        .expect("bind the listener");
        let answer_key = meta.jack_answer_key().expect("answer key").public_bytes();
        create_app(&shamir).await;
        Self {
            addr,
            answer_key,
            audit,
            shamir,
            services,
            health,
            shutdown,
            task,
        }
    }
}

async fn create_app(shamir: &ShamirDb) {
    shamir
        .create_db_as("app", Actor::System)
        .await
        .expect("create database");
    let mut paths = vec![ResourcePath::database("app")];
    for repo in ["main", "second"] {
        add_repo(shamir, repo).await;
        paths.push(ResourcePath::store("app", repo));
        paths.push(ResourcePath::table("app", repo, "users"));
        paths.push(ResourcePath::table("app", repo, "notes"));
    }
    for path in paths {
        shamir
            .set_resource_meta(&path, &ResourceMeta::open())
            .await
            .expect("set rights");
    }
}

/// An audit log in memory and its writer.
pub(in crate::engine::server::jack::tests) fn kept_audit() -> (Arc<KeptAudit>, Arc<AuditChainWriter>)
{
    let audit = Arc::new(KeptAudit::default());
    let writer = AuditChainWriter::new(
        AuditChain::new([7; 32]),
        Arc::clone(&audit) as Arc<dyn AuditAppender>,
    );
    (audit, Arc::new(writer))
}

/// The records of one event.
pub(in crate::engine::server::jack::tests) fn audited(
    audit: &KeptAudit,
    event: &str,
) -> Vec<AuditEntry> {
    let mut entries = audit.0.lock().clone();
    entries.retain(|entry| entry.event == event);
    entries
}

/// The rows of the table `users`, as the database counts them.
pub(in crate::engine::server::jack::tests) async fn users_in(shamir: &ShamirDb) -> usize {
    let table = shamir.get_table("app", "main", "users").await;
    table.expect("table").count().await.expect("count")
}

async fn add_repo(shamir: &ShamirDb, name: &str) {
    let config = RepoConfig::new(name, BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("notes"));
    shamir
        .add_repo_as("app", config, Actor::System)
        .await
        .expect("add repository");
}

/// Replace the repository `app.main` by an empty one of the same shape, with
/// another dictionary. Only a superuser may use it then.
pub(in crate::engine::server::jack::tests) async fn replace_main(shamir: &ShamirDb) {
    shamir
        .remove_repo("app", "main")
        .await
        .expect("remove repository");
    add_repo(shamir, "main").await;
}

/// Insert an account that nobody can log in to with a password.
pub(in crate::engine::server::jack::tests) fn insert_user(
    user_dir: &FjallUserDirectory,
    name: &str,
    superuser: bool,
) -> [u8; 16] {
    let record = UserRecord {
        salt: [2; 16],
        stored_key: StoredKey([3; 32]),
        server_key: Zeroizing::new([4; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    };
    let id = user_dir.insert(name.to_owned(), record).expect("insert");
    if superuser {
        let now = UnixNanos::now().0;
        user_dir.set_superuser(name, true, now).expect("superuser");
    }
    id
}

/// Enroll the key of `seed` for `name`; returns its `kid`.
pub(in crate::engine::server::jack::tests) fn enroll_key(
    user_dir: &FjallUserDirectory,
    name: &str,
    seed: [u8; 32],
) -> String {
    let public_key = Ed25519Keypair::from_seed(&seed).public_bytes();
    let enrolled = user_dir.enroll_auth_key(
        name,
        AuthKeyAlgorithm::Ed25519,
        &public_key,
        "test",
        "test",
        UnixNanos::now().0,
    );
    enrolled.expect("enroll").key.kid
}

/// A key of its own for each account name.
pub(in crate::engine::server::jack::tests) fn seed_of(name: &str) -> [u8; 32] {
    shamir_connect::common::crypto::sha256(name.as_bytes())
}

pub(in crate::engine::server::jack::tests) fn jack_config(data_dir: &Path) -> Config {
    let mut security = SecurityConfig::default();
    security.jack_listener.enabled = true;
    security.jack_listener.addr = "127.0.0.1:0".to_owned();
    security.jack_listener.audience = AUDIENCE.to_owned();
    Config {
        data_dir: data_dir.to_owned(),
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
            browser_origin_allowlist: Vec::new(),
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security,
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}
