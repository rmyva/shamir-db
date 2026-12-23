//! A repository left without its database: the server starts beside it and
//! never takes its name over, and `doctor --db NAME --apply`, run as the
//! command, brings it back with its data.

use std::path::Path;
use std::time::Duration;

use shamir_client::{Client, ConnectOptions};
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::{ddl, doc, write, Query};
use shamir_query_types::read::OpSlot;
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::common;

const PASSWORD: &[u8] = b"admin-password";
/// Hang detector, not a latency assertion.
const WATCHDOG: Duration = Duration::from_secs(120);

fn still_locked(error: &str, deadline: tokio::time::Instant) -> bool {
    error.contains("Locked") && tokio::time::Instant::now() < deadline
}

/// Retries while a dropped engine still holds a store.
async fn launch(temp: &TempDir) -> (ServerHandle, Client) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let deadline = tokio::time::Instant::now() + WATCHDOG;
    let handle = loop {
        let launcher = ServerLauncher {
            config: common::make_test_config(temp, "127.0.0.1:0"),
            bootstrap: BootstrapMode::Password {
                username: "admin".into(),
                password: Zeroizing::new(PASSWORD.to_vec()),
            },
            node_mode: Default::default(),
        };
        match launcher.launch().await {
            Ok(handle) => break handle,
            Err(error) if still_locked(&error.to_string(), deadline) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => panic!("launch: {error}"),
        }
    };
    let client = Client::connect(ConnectOptions {
        addr: handle.first_tls_exporter_addr().expect("bound address"),
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(PASSWORD.to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("admin connect");
    (handle, client)
}

/// The engine of the stopped server, holding repositories without a database.
async fn open_engine(data_dir: &Path) -> ShamirDb {
    let deadline = tokio::time::Instant::now() + WATCHDOG;
    loop {
        let store = SystemStoreConfig::Fjall(data_dir.join("shamir_db_meta.redb"));
        match ShamirDb::init_holding_orphans(store, Default::default()).await {
            Ok(db) => return db,
            Err(error) if still_locked(&error.to_string(), deadline) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => panic!("open: {error}"),
        }
    }
}

async fn insert(client: &Client, db: &str, table: &str) {
    let dict = common::repo_field_dict(client, db, "main", &["name"]).await;
    let mut batch = Batch::new();
    let row = write::insert(table).rows([doc! { "name" => "kept" }]);
    batch
        .try_insert("ins", row, dict.as_ref())
        .expect("insert builder");
    client.execute(db, batch.build()).await.expect("insert");
}

async fn rows(client: &Client, db: &str, table: &str) -> Option<usize> {
    let mut batch = Batch::new();
    batch.query("rd", Query::from(table).build().expect("query"));
    let response = client.execute(db, batch.build()).await.ok()?;
    Some(response.results.get(&OpSlot(0))?.records.len())
}

/// A server whose `default.main.items` and `other.main.notes` hold one row
/// each, stopped, with the record of database `default` then lost.
async fn lose_the_default_record() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    let (handle, client) = launch(&temp).await;
    let mut batch = Batch::new();
    batch.create_table("items", ddl::create_table("items"));
    client
        .execute("default", batch.build())
        .await
        .expect("create table");
    let mut batch = Batch::new();
    batch.create_db("db", ddl::create_db("other"));
    client
        .execute("default", batch.build())
        .await
        .expect("create database");
    let mut batch = Batch::new();
    batch.create_repo("repo", ddl::create_repo("main").tables(["notes"]));
    client
        .execute("other", batch.build())
        .await
        .expect("create repository");
    insert(&client, "default", "items").await;
    insert(&client, "other", "notes").await;
    drop(client);
    handle.shutdown().await;

    let engine = open_engine(temp.path()).await;
    engine
        .system_store()
        .remove_database("default")
        .await
        .expect("remove the record");
    engine.flush_all_waiting().await.expect("flush");
    drop(engine);
    temp
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_starts_beside_a_held_repository_and_leaves_it_alone() {
    let temp = lose_the_default_record().await;

    let (handle, client) = launch(&temp).await;
    assert_eq!(rows(&client, "other", "notes").await, Some(1));
    insert(&client, "other", "notes").await;
    assert_eq!(rows(&client, "other", "notes").await, Some(2));
    assert_eq!(rows(&client, "default", "items").await, None);
    drop(client);
    handle.shutdown().await;

    let engine = open_engine(temp.path()).await;
    assert!(!engine.has_db("default"), "`default` was created again");
    assert_eq!(
        engine.held_out_repositories().await.expect("catalogue"),
        [("default".to_string(), "main".to_string())]
    );
}

fn ktav_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn config_text(data_dir: &Path) -> String {
    let data_dir = ktav_path(data_dir);
    format!(
        "\
data_dir: {data_dir}

kdf_defaults: {{
    memory_kb: 19456
    time: 2
    parallelism: 1
    argon2_version: 19
}}

argon2_concurrent_max: 4

listeners: [
    {{
        kind: tcp
        addr: 127.0.0.1:0
        profile: tls_exporter
    }}
]

tls: {{
    cert_path: {data_dir}/cert.pem
    key_path: {data_dir}/key.pem
}}
"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_doctor_command_restores_a_held_database_with_its_data() {
    let temp = lose_the_default_record().await;
    let config_dir = TempDir::new().expect("tempdir");
    let config = config_dir.path().join("shamir-server.ktav");
    std::fs::write(&config, config_text(temp.path())).expect("write config");

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_shamir-server"));
    command
        .arg("--config")
        .arg(&config)
        .args(["doctor", "--db", "default", "--apply"])
        .kill_on_drop(true);
    let output = tokio::time::timeout(WATCHDOG, command.output())
        .await
        .expect("doctor finishes")
        .expect("doctor runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let (handle, client) = launch(&temp).await;
    assert_eq!(rows(&client, "default", "items").await, Some(1));
    assert_eq!(rows(&client, "other", "notes").await, Some(1));
    drop(client);
    handle.shutdown().await;
}
