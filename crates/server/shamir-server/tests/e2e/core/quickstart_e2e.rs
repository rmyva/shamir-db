//! Quickstart (guide floor 0) e2e: the dead-simple KV path must work.
//!
//! Boots a server, connects as the bootstrap admin via the high-level
//! `Client`, creates a table in the pre-existing `default`/`main` store,
//! PUTs a document via `set`, GETs it via `from`. This is the exact path
//! documented in `docs/guide-docs/guide/00-quickstart.md` — keep them in sync.

use crate::common;

use shamir_query_types::read::OpSlot;
use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quickstart_kv_in_default_store() {
    let temp = TempDir::new().expect("tempdir");
    let admin_pw = b"change-me-admin".to_vec();
    let handle = common::spawn_ephemeral(&temp, &admin_pw).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");

    // Step 2 — connect as the bootstrap admin.
    let client = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(admin_pw),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("connect");

    // Step 3 — create a table in the pre-existing default/main store.
    let mut mk_batch = shamir_query_builder::batch::Batch::new();
    mk_batch.id(1);
    mk_batch.create_table("t", shamir_query_builder::ddl::create_table("kv"));
    let resp = client
        .execute("default", mk_batch.build())
        .await
        .expect("create_table");
    assert!(resp.results.contains_key(&OpSlot(0)), "create_table ok");

    // Step 4a — PUT.
    let dict = common::repo_field_dict(&client, "default", "main", &["id", "name", "score"]).await;
    let mut put_b = shamir_query_builder::batch::Batch::new();
    put_b.id(2);
    put_b
        .try_upsert(
            "p",
            shamir_query_builder::write::upsert("kv")
                .scoped(dict.clone())
                .key(shamir_query_builder::doc! { "id" => "user:42" })
                .value(shamir_query_builder::doc! {
                    "id" => "user:42",
                    "name" => "Alice",
                    "score" => 7,
                }),
        )
        .unwrap();
    client.execute("default", put_b.build()).await.expect("put");

    // Step 4b — GET by key.
    let mut get_b = shamir_query_builder::batch::Batch::new();
    get_b.id(3);
    get_b
        .try_query(
            "g",
            shamir_query_builder::Query::from("kv")
                .with_scope(dict.clone())
                .where_eq("id", "user:42"),
        )
        .expect("query build");
    let resp = client
        .execute_with_touch("default", get_b.build())
        .await
        .expect("get");
    let rows = &resp.results[&OpSlot(0)].records;
    assert_eq!(rows.len(), 1, "one row for user:42");
    assert_eq!(rows[0].get_value_str("name"), Some("Alice"));
    assert_eq!(rows[0].get_value_i64("score"), Some(7));

    handle.shutdown().await;
}
