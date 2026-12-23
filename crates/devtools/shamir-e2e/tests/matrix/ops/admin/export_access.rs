//! Access settings changed with the real operations on a live server survive a
//! live and an offline logical export into empty data directories.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl::{self, res, RepoEngine};
use shamir_client::{Client, ConnectOptions};
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_types::admin::ExportPhase;
use shamir_query_types::read::receipts::AccessTreeNode;
use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig,
    ProfileKind, SecurityConfig, TlsConfig,
};
use shamir_server::logical_dump::{self, LogicalExportArgs};
use shamir_server::logical_import::{self, LogicalImportArgs};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};
use shamir_server_security::user_directory::FjallUserDirectory;
use tempfile::TempDir;
use tokio::time::{timeout, Instant};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const APP: &str = "app";
const REPO: &str = "main";
const PASSWORD: &str = "correct horse battery staple";
/// Below the runner's per-test kill.
const BUDGET: Duration = Duration::from_secs(170);

fn config(data_dir: &Path, export_root: Option<PathBuf>) -> Config {
    Config {
        data_dir: data_dir.to_path_buf(),
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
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
        security: SecurityConfig {
            auth_init_rate_per_second: 1_000,
            export_root,
            ..SecurityConfig::default()
        },
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    }
}

/// A server on `data_dir` and a superuser session named `user`.
async fn serve(
    data_dir: &Path,
    export_root: Option<PathBuf>,
    user: &str,
) -> (ServerHandle, Client) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: config(data_dir, export_root),
        bootstrap: BootstrapMode::Password {
            username: user.into(),
            password: Zeroizing::new(PASSWORD.as_bytes().to_vec()),
        },
    };
    let handle = Box::pin(launcher.launch()).await.expect("launcher boot");
    let addr: SocketAddr = handle.first_tls_exporter_addr().expect("bound");
    let client = Box::pin(Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: user.into(),
        password: Zeroizing::new(PASSWORD.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    }))
    .await
    .expect("superuser login");
    (handle, client)
}

async fn stop(handle: ServerHandle, client: Client) {
    client.close().await;
    let report = handle.shutdown().await;
    assert!(report.is_clean(), "{:?}", report.repository_failures());
}

async fn create_schema(client: &Client) {
    let mut database = Batch::new();
    database.create_db("db", ddl::create_db(APP));
    client
        .execute("default", database.build())
        .await
        .expect("create db");
    let mut repo = Batch::new();
    repo.create_repo("repo", ddl::create_repo(REPO).engine(RepoEngine::Fjall));
    client
        .execute(APP, repo.build())
        .await
        .expect("create repo");
    for table in ["rows", "notes"] {
        let mut batch = Batch::new();
        batch.create_table("table", ddl::create_table(table).repo(REPO));
        client
            .execute(APP, batch.build())
            .await
            .expect("create table");
    }
}

fn collect(node: &AccessTreeNode, parent: &str, out: &mut Vec<(String, u32)>) {
    let path = format!("{parent}/{}", node.name);
    for child in node.children.iter().flatten().flatten() {
        collect(child, &path, out);
    }
    out.push((path, node.mode));
}

/// Modes of the application database and everything in it, over the wire.
async fn tree_modes(client: &Client) -> Vec<(String, u32)> {
    let tree = client.access_tree(APP).await.expect("access tree");
    let database = tree
        .resources
        .children
        .iter()
        .flatten()
        .flatten()
        .find(|node| node.name == APP)
        .expect("application database in the tree");
    let mut modes = Vec::new();
    collect(database, "", &mut modes);
    modes.sort();
    modes
}

async fn export_live(client: &Client) -> String {
    client
        .start_export(APP, ddl::start_export(APP))
        .await
        .expect("start_export accepted");
    loop {
        let status = client.export_status(APP).await.expect("export status");
        match status.phase {
            ExportPhase::Done => break status.artifact_name.expect("artifact name"),
            ExportPhase::Failed | ExportPhase::Cancelled => {
                panic!("live export ended: {:?}", status.failure)
            }
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Retried while the dropped engine still holds its directory locks.
async fn export_offline(data_dir: &Path, output: &Path) {
    let args = LogicalExportArgs {
        db: APP.into(),
        output: output.into(),
        repo: None,
        table: None,
        schema_only: false,
        include_artifacts: false,
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match logical_dump::export(data_dir, &args, CancellationToken::new()).await {
            Ok(_) => return,
            Err(error) if format!("{error:#}").contains("Locked") && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => panic!("offline export failed: {error:#}"),
        }
    }
}

async fn import(input: &Path, target: &Path) -> Vec<String> {
    let args = LogicalImportArgs {
        input: input.into(),
        target: target.into(),
        schema_only: false,
        as_db: None,
    };
    let mut report = logical_import::import(args, CancellationToken::new())
        .await
        .expect("import into an empty directory");
    report.access_settings.sort();
    report.access_settings
}

async fn open(data_dir: &Path) -> ShamirDb {
    ShamirDb::init(SystemStoreConfig::Fjall(
        data_dir.join("shamir_db_meta.redb"),
    ))
    .await
    .expect("open the data directory")
}

/// Principal id to user name; owners are portable by name only.
fn user_names(data_dir: &Path) -> BTreeMap<u64, String> {
    FjallUserDirectory::open(data_dir.join("users"))
        .expect("user directory")
        .list_all()
        .expect("user list")
        .into_iter()
        .map(|(id, state)| (id, state.username))
        .collect()
}

/// `(owner name, mode)` of one entry; `None` is the System owner.
async fn entry(
    home: &ShamirDb,
    names: &BTreeMap<u64, String>,
    path: ResourcePath,
) -> (Option<String>, u16) {
    let meta = home.resource_meta(&path).await.expect("resource meta");
    let owner = match meta.owner {
        Actor::System => None,
        owner => Some(names[&owner.to_owner_id()].clone()),
    };
    (owner, meta.mode)
}

async fn assert_singletons(
    home: &ShamirDb,
    names: &BTreeMap<u64, String>,
    root: (Option<String>, u16),
) {
    let carol = (Some("carol".to_string()), 0o750);
    for path in [ResourcePath::FunctionNamespace, ResourcePath::WasmCompiler] {
        assert_eq!(entry(home, names, path).await, carol);
    }
    assert_eq!(entry(home, names, ResourcePath::Root).await, root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn access_settings_survive_live_and_offline_export() {
    timeout(BUDGET, Box::pin(scenario()))
        .await
        .expect("scenario budget");
}

async fn scenario() {
    let temp = TempDir::new().expect("tempdir");
    let source = temp.path().join("source");
    let export_root = temp.path().join("exports");
    let (handle, client) = serve(&source, Some(export_root.clone()), "admin").await;
    create_schema(&client).await;
    let carol = client
        .create_scram_user(
            "carol",
            Zeroizing::new("ordinary-passphrase-1".to_string()),
            Vec::new(),
        )
        .await
        .expect("create carol");
    let carol = principal64(carol.try_into().expect("16-byte user id"));

    for (resource, mode) in [
        (res::database(APP), 0o750),
        (res::store(APP, REPO), 0o710),
        (res::table(APP, REPO, "rows"), 0o640),
        (res::function_namespace(), 0o750),
        (res::compiler(), 0o750),
    ] {
        client.chmod(APP, resource, mode).await.expect("chmod");
    }
    for resource in [res::function_namespace(), res::compiler()] {
        client.chown(APP, resource, carol).await.expect("chown");
    }
    client
        .chgrp(APP, res::function_namespace(), None)
        .await
        .expect("chgrp");
    let expected_modes = tree_modes(&client).await;

    let live = export_root.join(export_live(&client).await);
    // A table handed to another user is for the offline export: the live one
    // checks the superuser's own rights on every table.
    client
        .chown(APP, res::table(APP, REPO, "notes"), carol)
        .await
        .expect("chown table");
    stop(handle, client).await;

    // The root has no wire reference; its storage API writes what `chmod` would.
    let home = open(&source).await;
    let tightened = ResourceMeta {
        owner: Actor::System,
        group: None,
        mode: 0o700,
    };
    home.set_resource_meta(&ResourcePath::Root, &tightened)
        .await
        .expect("tighten the root");
    home.flush_all_waiting().await.expect("flush");
    drop(home);
    let offline = temp.path().join("offline.dump");
    export_offline(&source, &offline).await;

    let from_live = temp.path().join("from-live");
    assert_eq!(
        import(&live, &from_live).await,
        ["compiler://", "fn://"],
        "the root was untouched at the live export"
    );
    let from_offline = temp.path().join("from-offline");
    assert_eq!(
        import(&offline, &from_offline).await,
        ["compiler://", "fn://", "root://"]
    );

    // The imported `admin` identity is disabled: another superuser boots it.
    let (handle, client) = serve(&from_live, None, "operator").await;
    assert_eq!(tree_modes(&client).await, expected_modes);
    stop(handle, client).await;
    let home = open(&from_live).await;
    assert_singletons(&home, &user_names(&from_live), (None, 0o751)).await;
    drop(home);

    let home = open(&from_offline).await;
    let names = user_names(&from_offline);
    assert_singletons(&home, &names, (None, 0o700)).await;
    let owned = |name: &str| Some(name.to_string());
    for (path, expected) in [
        (ResourcePath::database(APP), (owned("admin"), 0o750)),
        (ResourcePath::store(APP, REPO), (owned("admin"), 0o710)),
        (
            ResourcePath::table(APP, REPO, "rows"),
            (owned("admin"), 0o640),
        ),
        (
            ResourcePath::table(APP, REPO, "notes"),
            (owned("carol"), 0o700),
        ),
    ] {
        assert_eq!(entry(&home, &names, path).await, expected);
    }
}
