//! Integration tests for the v2 MessagePack pass-through (S-client).
//!
//! Tests boot a real in-process `ServerLauncher` and exercise the full
//! id-keyed write + read path via `execute_with_touch`. They MUST run with
//! `--full` (integration/e2e scope) since they require a live server.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use shamir_types::types::value::QueryValue;
use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::read::OpSlot;

use shamir_client::builder::dict::FieldResolver;
use shamir_client::{Client, ConnectOptions};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

/// Fast Argon2id profile so the SCRAM handshake completes in ~50 ms not ~2 s.
fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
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

/// Boot a server + connect a client. Returns `(handle, addr, password)` so
/// tests can create additional clients against the same server.
async fn boot_server(temp: &TempDir) -> (ServerHandle, std::net::SocketAddr, Vec<u8>) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let password = b"correct horse battery staple".to_vec();
    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: make_config(temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    };
    let handle = launcher.launch().await.expect("launcher boot");
    let addr = handle.first_tls_exporter_addr().expect("bound");
    (handle, addr, password)
}

async fn connect_client(addr: std::net::SocketAddr, password: Vec<u8>) -> Client {
    Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: "admin".into(),
        password: Zeroizing::new(password),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("connect")
}

/// Provision a fresh db + repo + table on the server.
async fn provision_db_table(client: &Client, db: &str) {
    let mut mk_db = Batch::new();
    mk_db.id(1);
    mk_db.create_db(db, ddl::create_db(db));
    client
        .execute("default", mk_db.build())
        .await
        .expect("create db");

    let mut mk_table = Batch::new();
    mk_table.id(2);
    mk_table.create_repo("mr", ddl::create_repo("main"));
    mk_table.create_table("tb", ddl::create_table("items").repo("main"));
    client
        .execute(db, mk_table.build())
        .await
        .expect("create table");
}

/// Field dictionary for `(db, "main")` lowered through the client's
/// interner cache (explicit touch via BatchOp 61; ids come only from the
/// server). A cold client bootstraps with the op-60 dump FIRST — the
/// op-61 touch is fenced on the Inc the dump delivered (§B.2/§B.4).
async fn field_dict(client: &Client, db: &str, names: &[&str]) -> Rc<dyn FieldResolver> {
    client
        .dump_repo(db, "main")
        .await
        .expect("interner bootstrap dump must succeed");
    let missing: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| client.resolve_field(db, "main", name).is_none())
        .collect();
    if !missing.is_empty() {
        client
            .touch_fields(db, "main", &missing)
            .await
            .expect("field touch");
    }
    let scope = client
        .repo_scope(db, "main")
        .expect("dump must deliver the dictionary scope and incarnation");
    Rc::new(scope)
}

/// Boot a server + connect a single client. The closure receives an owned
/// client and must return it (the fixture closes it). This sidesteps the HRTB
/// dance that a borrowed closure would require.
async fn with_client<F, Fut>(f: F)
where
    F: FnOnce(Client) -> Fut,
    Fut: std::future::Future<Output = Client>,
{
    let temp = TempDir::new().expect("tempdir");
    let (handle, addr, password) = boot_server(&temp).await;
    let client = connect_client(addr, password).await;
    provision_db_table(&client, "v2db").await;
    let client = f(client).await;
    client.close().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    handle.shutdown().await;
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rv_client_e5d2a811_connect_stores_negotiated_query_version() {
    with_client(|client: Client| async move {
        assert_eq!(
            u32::from(client.server_query_version()),
            shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION
        );
        assert!(client.rotation_in_progress().is_none());
        assert!(!client.kdf_upgrade_required());
        client
    })
    .await;
}

/// E2E round-trip: a v2 client INSERTs a record id-keyed (via records_idmsgpack)
/// and READs it back (id-keyed, de-interned client-side). The read result must
/// equal the inserted fields.
///
/// This exercises the WHOLE pass-through chain live:
///   client pre-touch → id-keyed encode → server verbatim store →
///   server id-keyed read → client de-intern → name-keyed QueryValue
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v2_e2e_roundtrip_insert_read() {
    with_client(|client: Client| async move {
        assert!(
            client.server_query_version() >= 2,
            "in-tree test server must negotiate query v2"
        );

        // INSERT: dictionary-lowered insert keys (explicit touch first).
        let dict = field_dict(&client, "v2db", &["name", "price", "active"]).await;
        let mut b = Batch::new();
        b.id(1);
        b.try_insert(
            "ins",
            insert("items").row(doc! {
                "name" => "widget",
                "price" => 9_i64,
                "active" => true,
            }),
            &dict,
        )
        .expect("insert build");
        let ins_resp = client
            .execute_with_touch("v2db", b.build())
            .await
            .expect("insert");
        assert!(
            ins_resp.results.contains_key(&OpSlot(0)),
            "insert op must return a result"
        );

        // READ back (id-keyed rows, de-interned client-side).
        let mut rb = Batch::new();
        rb.id(2);
        rb.query("sel", Query::from("items").build().expect("query build"));
        let read_resp = client
            .execute_with_touch("v2db", rb.build())
            .await
            .expect("read");

        let result = read_resp.results.get(&OpSlot(0)).expect("sel result");
        assert!(
            !result.records.is_empty(),
            "read must return at least one record"
        );

        // The record must have come back as name-keyed (de-interned by client).
        // as_value() is zero-alloc for Direct rows (the post-deintern shape).
        let rec = result.records[0].as_value();
        assert_eq!(
            rec.get("name").and_then(QueryValue::as_str),
            Some("widget"),
            "name field must round-trip"
        );
        assert_eq!(
            rec.get("price").and_then(QueryValue::as_i64),
            Some(9),
            "price field must round-trip"
        );
        assert_eq!(
            rec.get("active").and_then(QueryValue::as_bool),
            Some(true),
            "active field must round-trip"
        );

        client
    })
    .await;
}

/// §9.4: a field literally named "42" must round-trip as the STRING key "42",
/// not as the integer 42. The server assigns a real interner id to this field
/// name (which will be something like 1, 2, 3 … NOT 42). Client-side de-intern
/// must produce the STRING key "42".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v2_section_9_4_numeric_string_field_name() {
    with_client(|client: Client| async move {
        assert!(
            client.server_query_version() >= 2,
            "in-tree test server must negotiate query v2"
        );

        // Insert a record with field name "42" (explicit touch first).
        let dict = field_dict(&client, "v2db", &["42"]).await;
        let mut b = Batch::new();
        b.id(1);
        b.try_insert(
            "ins",
            insert("items").row(doc! { "42" => "numeric-name-value" }),
            &dict,
        )
        .expect("insert build");
        client
            .execute_with_touch("v2db", b.build())
            .await
            .expect("insert");

        // Read back and check the field is present under key "42" (string).
        let mut rb = Batch::new();
        rb.id(2);
        rb.query("sel", Query::from("items").build().expect("query build"));
        let read_resp = client
            .execute_with_touch("v2db", rb.build())
            .await
            .expect("read");

        let result = read_resp.results.get(&OpSlot(0)).expect("sel result");
        assert!(
            !result.records.is_empty(),
            "read must return at least one record"
        );

        // Verify the field named "42" round-trips correctly as a string key.
        let rec = result.records[0].as_value();
        let val = rec.get("42");
        assert!(
            val.is_some(),
            "§9.4: field named '42' must be present in the response as string key '42'"
        );
        assert_eq!(
            val.and_then(QueryValue::as_str),
            Some("numeric-name-value"),
            "§9.4: field value must round-trip"
        );

        // Also verify: the interner id for "42" is NOT 42 itself.
        // §9.4: the string "42" is a field NAME; its server-assigned id will be
        // some monotonically-minted small integer (1, 2, ...) not 42.
        let id_of_42 = client.resolve_field("v2db", "main", "42");
        assert!(id_of_42.is_some(), "field '42' must be in the cache");
        assert_ne!(
            id_of_42.unwrap(),
            42u64,
            "§9.4: the interner id for field named '42' must NOT be 42"
        );

        client
    })
    .await;
}

/// New-field test: inserting a record with a brand-new field name triggers
/// `touch_fields` to mint the field on the server. The id-keyed encode then
/// succeeds, and the field appears in the read-back result.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v2_new_field_pre_touch_and_roundtrip() {
    with_client(|client: Client| async move {
        assert!(
            client.server_query_version() >= 2,
            "in-tree test server must negotiate query v2"
        );

        // Use a field name that has NOT been touched before in this fresh server.
        let unique_field = "brand_new_field_xyz";

        // Verify the field is NOT in the cache yet.
        assert!(
            client.resolve_field("v2db", "main", unique_field).is_none(),
            "new field must not be cached before the first execute_with_touch"
        );

        // Insert a record with the new field — the explicit touch mints
        // the field on the server; the builder then lowers id-keyed.
        let dict = field_dict(&client, "v2db", &[unique_field]).await;
        let mut b = Batch::new();
        b.id(1);
        b.try_insert(
            "ins",
            insert("items").row(doc! { unique_field => "hello-new-field" }),
            &dict,
        )
        .expect("insert build");
        client
            .execute_with_touch("v2db", b.build())
            .await
            .expect("insert with new field");

        // The field must now be in the cache.
        assert!(
            client.resolve_field("v2db", "main", unique_field).is_some(),
            "new field must be cached after execute_with_touch"
        );

        // Read back and verify the field is present in at least one record.
        let mut rb = Batch::new();
        rb.id(2);
        rb.query("sel", Query::from("items").build().expect("query build"));
        let read_resp = client
            .execute_with_touch("v2db", rb.build())
            .await
            .expect("read");
        let result = read_resp.results.get(&OpSlot(0)).expect("sel result");

        let found = result
            .records
            .iter()
            .any(|rec| rec.as_value().get(unique_field).is_some());
        assert!(found, "new field must appear in at least one read record");

        client
    })
    .await;
}

/// De-intern unknown-id refresh test: a second client with a COLD cache reads
/// rows whose ids it has never seen; naming refreshes the dictionary once.
///
/// Setup:
/// 1. Client B connects BEFORE the repo exists: authorization delivers only the
///    dictionaries of that moment, and naming reads them.
/// 2. Client A creates the repo and inserts a record with a new field.
/// 3. Client B reads with `execute_with_touch`: the id-keyed rows carry ids it
///    has never seen, so it refreshes and returns name-keyed records.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v2_deintern_unknown_id_refresh() {
    let temp = TempDir::new().expect("tempdir");
    let (handle, addr, password) = boot_server(&temp).await;

    // Client B first, so that no dictionary of the repo reaches it.
    let client_b = connect_client(addr, password.clone()).await;

    // Client A: mint a field and insert a record.
    let client_a = connect_client(addr, password).await;
    provision_db_table(&client_a, "rfdb").await;

    assert!(
        client_a.server_query_version() >= 2,
        "in-tree test server must negotiate query v2"
    );

    {
        let dict = field_dict(&client_a, "rfdb", &["refresh_field"]).await;
        let mut b = Batch::new();
        b.id(1);
        b.try_insert(
            "ins",
            insert("items").row(doc! { "refresh_field" => "refresh-value" }),
            &dict,
        )
        .expect("insert build");
        client_a
            .execute_with_touch("rfdb", b.build())
            .await
            .expect("client_a insert");
    }

    // Verify client A has the field cached.
    assert!(
        client_a
            .resolve_field("rfdb", "main", "refresh_field")
            .is_some(),
        "client A must have 'refresh_field' cached"
    );

    client_a.close().await;
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Sanity: client B has neither a delivered nor a cached dictionary.
    assert!(
        client_b.repo_scope("rfdb", "main").is_none(),
        "client B must hold no delivered dictionary"
    );
    assert!(
        client_b
            .resolve_field("rfdb", "main", "refresh_field")
            .is_none(),
        "client B must start with empty cache"
    );

    // The ids of the reply are unknown to client B: one refresh names them.
    let mut rb = Batch::new();
    rb.id(2);
    rb.query("sel", Query::from("items").build().expect("query build"));
    let read_resp = client_b
        .execute_with_touch("rfdb", rb.build())
        .await
        .expect("client_b read with cold cache");

    let result = read_resp.results.get(&OpSlot(0)).expect("sel result");
    assert!(
        !result.records.is_empty(),
        "read must return at least one record"
    );

    // After the refresh path, "refresh_field" must be present in the result
    // as a name-keyed string field.
    let found = result
        .records
        .iter()
        .any(|rec| rec.as_value().get("refresh_field").is_some());
    assert!(
        found,
        "after de-intern via refresh_repo, 'refresh_field' must appear in a record"
    );

    // After deintern succeeded, the field must now be in Client B's cache too
    // (because refresh_repo merged it).
    assert!(
        client_b
            .resolve_field("rfdb", "main", "refresh_field")
            .is_some(),
        "client B cache must be populated after refresh_repo"
    );

    client_b.close().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    handle.shutdown().await;
}
