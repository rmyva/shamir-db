//! Dictionaries over a live server: every login delivers them and the client
//! uses them; reads and subscriptions declare them, fetch a missing or replaced
//! one by themselves, and a watch of a dropped repository ends with its reason.

use std::time::Duration;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::write::{doc, Insert};
use shamir_client::builder::Query;
use shamir_client::{Client, CredentialKey, DVal, KeyConnectOptions, NamedPushData, QueryValue};
use shamir_query_types::admin::DropRepoOp;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;

use crate::common::{boot, create_db_and_items, options, reconnect_options, Matrix, USERNAME};

const SEED: [u8; 32] = [0x29; 32];
const AWAIT: Duration = Duration::from_secs(60);

async fn login(matrix: &Matrix) -> Client {
    Client::connect(options(matrix.tcp))
        .await
        .expect("password login")
}

async fn write(client: &Client, db: &str, fields: &[&str]) {
    client
        .execute_named(db, |batch, names| {
            let mut row = doc();
            for field in fields {
                row = row.set(*field, format!("for-{field}"))?;
            }
            Ok(batch.try_insert(
                "w",
                Insert::with_repo("main", "items").row(row),
                &names.repo("main"),
            )?)
        })
        .await
        .expect("write");
}

/// `SELECT *` as built, with no name and no scope of the caller's.
async fn select_all(client: &Client, db: &str) -> Vec<QueryRecord> {
    let mut batch = Batch::new();
    batch.query("all", Query::from("items").build().expect("query"));
    let mut response = client.execute(db, batch.build()).await.expect("read");
    std::mem::take(&mut response.results[&OpSlot(0)].records)
}

/// Every field of every row is spelled by the dictionary the client holds now,
/// and holds the value written under that name.
fn assert_rightly_named(client: &Client, db: &str, rows: &[QueryRecord]) {
    for row in rows {
        let QueryRecord::Full(DVal::Map(fields), _) = row else {
            panic!("expected an id-keyed row, got {row:?}");
        };
        for (id, value) in fields {
            let name = client
                .field_name(db, "main", id.get())
                .unwrap_or_else(|| panic!("field id {} has no name", id.get()));
            assert_eq!(value, &DVal::String(format!("for-{name}")));
        }
    }
}

async fn enroll_key(matrix: &Matrix, admin: &Client) -> KeyConnectOptions {
    let credential = CredentialKey::from_seed(SEED);
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "delivery")
        .await
        .expect("begin enrollment");
    let transcript = admin
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).await.expect("sign").to_vec();
    let kid = admin
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll a key")
        .kid;
    let password = options(matrix.tcp);
    {
        let mut new_options = KeyConnectOptions::new(
            password.addr,
            password.server_name,
            USERNAME.into(),
            kid,
            credential,
            admin.server_pub_key_pin(),
            String::new(),
        );
        new_options.connect_timeout = password.connect_timeout;
        new_options.handshake_timeout = password.handshake_timeout;
        new_options.request_timeout = password.request_timeout;
        new_options
    }
}

/// The names delivered at login resolve with no dump, and a word another
/// writer adds afterwards is learned by naming one read.
async fn uses_the_delivered_dictionary(client: &Client, writer: &Client, db: &str, word: &str) {
    let id = client
        .resolve_field(db, "main", "first")
        .expect("delivered at this authorization");
    assert_eq!(client.field_name(db, "main", id).as_deref(), Some("first"));
    assert!(client.resolve_field(db, "main", word).is_none());

    write(writer, db, &["first", word]).await;
    let reply = client
        .execute_named(db, |batch, names| {
            let query = Query::from("items").with_scope(names.repo("main"));
            Ok(batch.try_query("r", query)?)
        })
        .await
        .expect("read by name");
    let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    let expected = format!("for-{word}");
    assert!(
        rows.iter()
            .any(|row| row.get(word).and_then(|v| v.as_str()) == Some(expected.as_str())),
        "{rows:?}"
    );
    assert!(client.resolve_field(db, "main", word).is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_login_delivers_the_dictionaries_and_learns_a_new_word() {
    let guard = FlakeGuard::new("dictionary delivery at every login");
    let matrix = boot().await;
    let admin = login(&matrix).await;
    create_db_and_items(&admin, "delivery").await;
    write(&admin, "delivery", &["first"]).await;
    let key_login = enroll_key(&matrix, &admin).await;
    guard.mark("seeded and a key enrolled");

    let password = login(&matrix).await;
    uses_the_delivered_dictionary(&password, &admin, "delivery", "by_password").await;
    guard.mark("password login done");

    let keyed = Client::connect_key(key_login).await.expect("key login");
    uses_the_delivered_dictionary(&keyed, &admin, "delivery", "by_key").await;
    guard.mark("key login done");

    let resumed = password
        .reconnect(reconnect_options(matrix.tcp))
        .await
        .expect("reconnect");
    uses_the_delivered_dictionary(&resumed, &admin, "delivery", "by_reconnect").await;
    guard.mark("reconnect done");

    password.close().await;
    resumed.close().await;
    keyed.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

async fn drop_repo(client: &Client, db: &str) {
    let op = client
        .sign_op(
            db,
            BatchOp::DropRepo(DropRepoOp {
                drop_repo: "main".into(),
                hmac: None,
                cascade: true,
                if_exists: false,
            }),
        )
        .expect("sign");
    let mut batch = Batch::new();
    batch.drop_repo("drop", op);
    client.execute(db, batch.build()).await.expect("drop repo");
}

async fn create_repo(client: &Client, db: &str) {
    let mut batch = Batch::new();
    batch.create_repo("mr", ddl::create_repo("main"));
    batch.create_table("tb", ddl::create_table("items").repo("main"));
    client
        .execute(db, batch.build())
        .await
        .expect("create repo");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_fetches_a_missing_or_replaced_dictionary_by_itself() {
    let guard = FlakeGuard::new("reads declare their dictionary");
    let matrix = boot().await;
    // Logged in before the database exists: nothing was delivered for it.
    let reader = login(&matrix).await;
    let writer = login(&matrix).await;
    create_db_and_items(&writer, "declared").await;
    write(&writer, "declared", &["a", "b"]).await;
    assert!(reader.repo_dictionary("declared", "main").is_none());

    let rows = select_all(&reader, "declared").await;
    assert_eq!(rows.len(), 1);
    assert_rightly_named(&reader, "declared", &rows);
    reader
        .changes_since("declared", "main", 0, None)
        .await
        .expect("changes_since declares the dictionary");
    guard.mark("first contact done");

    drop_repo(&writer, "declared").await;
    create_repo(&writer, "declared").await;
    // The same names, registered the other way round.
    write(&writer, "declared", &["b"]).await;
    write(&writer, "declared", &["a"]).await;

    let rows = select_all(&reader, "declared").await;
    assert_eq!(rows.len(), 2);
    assert_rightly_named(&reader, "declared", &rows);
    guard.mark("replaced repository read");

    reader.close().await;
    writer.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn records_and_keys_watches_end_with_the_reason_of_a_dropped_repository() {
    let guard = FlakeGuard::new("watch of a dropped repository");
    let matrix = boot().await;
    let watcher = login(&matrix).await;
    let writer = login(&matrix).await;
    // A database per mode: no repository is reopened while a watch may hold it.
    for (db, keys) in [("watched_records", false), ("watched_keys", true)] {
        create_db_and_items(&writer, db).await;
        let reply = watcher
            .execute_named(db, |batch, _| {
                let table = TableRef::with_repo("main", "items");
                let watch = Subscribe::table(table);
                let watch = if keys {
                    watch.deliver_keys()
                } else {
                    watch.deliver_records()
                };
                Ok(batch.subscribe("watch", watch.build()))
            })
            .await
            .expect("subscribe");
        let mut watch = watcher
            .named_subscription(&reply, &reply.handles)
            .expect("granted");

        drop_repo(&writer, db).await;
        let reason = tokio::time::timeout(AWAIT, async {
            while let Some(push) = watch.next().await {
                if let Some(NamedPushData::ReactiveError(fault)) = push.expect("push").data {
                    return Some(fault.code);
                }
            }
            None
        })
        .await
        .expect("the watch ends");
        assert_eq!(reason, Some(WireFaultCode::UnknownTable), "keys={keys}");
        guard.mark("watch ended");
    }

    watcher.close().await;
    writer.close().await;
    matrix.shutdown().await;
}
