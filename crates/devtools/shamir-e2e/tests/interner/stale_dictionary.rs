//! Two real sessions: A caches the dictionary, B drops and re-creates the
//! repository with the same field names registered in the opposite order, A
//! writes. The server refuses A with `dictionary_mismatch` and writes nothing.

use std::time::Duration;

use shamir_client::builder::ddl;
use shamir_client::{Client, ClientError, ConnectOptions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::admin::DropRepoOp;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::OpSlot;
use shamir_server::server::{BootstrapMode, ServerLauncher};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::set_insert::make_config;

const PASSWORD: &[u8] = b"correct horse battery staple";

async fn connect(addr: std::net::SocketAddr) -> Client {
    Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: "admin".into(),
        password: Zeroizing::new(PASSWORD.to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("connect")
}

async fn create_repo_with_items(client: &Client) {
    let mut batch = Batch::new();
    batch.create_repo("repo", ddl::create_repo("main"));
    batch.create_table("table", ddl::create_table("items").repo("main"));
    client
        .execute("ic", batch.build())
        .await
        .expect("create repo and table");
}

/// `drop_repo` is destructive: it carries a tag keyed by the session.
async fn drop_repo(client: &Client) {
    let key = shamir_connect::common::crypto::derive_session_hmac_key(&client.session_id());
    let mut op = DropRepoOp {
        drop_repo: "main".into(),
        hmac: None,
        cascade: true,
        if_exists: false,
    };
    let canonical =
        shamir_query_types::hmac::canonical_batch_op("ic", &BatchOp::DropRepo(op.clone()))
            .expect("drop-repo canonical form");
    op.hmac = Some(shamir_query_types::hmac::compute_tag_hex(&key, &canonical));
    let mut batch = Batch::new();
    batch.drop_repo("drop", BatchOp::DropRepo(op));
    client
        .execute("ic", batch.build())
        .await
        .expect("drop repo");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_with_a_replaced_dictionary_is_refused() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let temp = TempDir::new().expect("tempdir");
    let handle = ServerLauncher {
        node_mode: Default::default(),
        config: make_config(&temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(PASSWORD.to_vec()),
        },
    }
    .launch()
    .await
    .expect("launcher boot");
    let addr = handle.first_tls_exporter_addr().expect("bound");
    let first = connect(addr).await;
    let second = connect(addr).await;

    let mut batch = Batch::new();
    batch.create_db("db", ddl::create_db("ic"));
    first
        .execute("default", batch.build())
        .await
        .expect("create db");
    create_repo_with_items(&first).await;
    let cached = crate::field_dict(&first, "ic", "main", &["a", "b"]).await;

    drop_repo(&second).await;
    create_repo_with_items(&second).await;
    crate::field_dict(&second, "ic", "main", &["b", "a"]).await;

    let mut write = Batch::new();
    write
        .try_insert(
            "row",
            insert("items").row(doc! { "a" => "for-a", "b" => "for-b" }),
            &cached,
        )
        .expect("insert builds");
    match first.execute("ic", write.build()).await {
        Err(ClientError::Db { code, .. }) => assert_eq!(code, "dictionary_mismatch"),
        other => panic!("the stale write must be refused, got {other:?}"),
    }

    let mut read = Batch::new();
    read.query("all", Query::from("items").build().expect("query"));
    let response = second.execute("ic", read.build()).await.expect("read back");
    assert!(response.results[&OpSlot(0)].records.is_empty());

    first.close().await;
    second.close().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    handle.shutdown().await;
}
