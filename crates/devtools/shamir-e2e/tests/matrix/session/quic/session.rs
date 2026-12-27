//! Sessions over the QUIC listener: password, key, a reply larger than the
//! flow-control window, a subscription, and the server stopping.

use std::time::Duration;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::write::{doc, Insert};
use shamir_client::builder::Query;
use shamir_client::{Client, CredentialKey, KeyConnectOptions, NamedPushData, QueryValue};
use shamir_query_types::TableRef;

use crate::common::{boot, create_db_and_items, exercise, options, Matrix, USERNAME};

const SEED: [u8; 32] = [0x51; 32];
const AWAIT: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_over_quic_runs_batches_and_serves_a_concurrent_second_client() {
    let matrix = boot().await;

    let first = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic first");
    let second = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic second");
    assert_eq!(first.server_pub_key_pin(), second.server_pub_key_pin());

    tokio::join!(exercise(&first, "quic_one"), exercise(&second, "quic_two"));

    first.close().await;
    second.close().await;
    matrix.shutdown().await;
}

/// Enroll the key over TCP+TLS and return the QUIC login that uses it.
async fn enroll(matrix: &Matrix) -> KeyConnectOptions {
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("password login");
    let credential = CredentialKey::from_seed(SEED);
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "quic")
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
    let trusted_pin = admin.server_pub_key_pin();
    admin.close().await;

    let mut login = KeyConnectOptions::new(
        matrix.quic,
        "localhost".into(),
        USERNAME.into(),
        kid,
        credential,
        trusted_pin,
        String::new(),
    );
    login.connect_timeout = Some(Duration::from_secs(10));
    login.handshake_timeout = Some(AWAIT);
    login.request_timeout = Some(Duration::from_secs(30));
    login
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn key_login_over_quic_serves_requests() {
    let matrix = boot().await;
    let login = enroll(&matrix).await;

    let client = Client::connect_key_quic(login)
        .await
        .expect("key login over quic");
    exercise(&client, "quic_key").await;

    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_larger_than_the_window_arrives_whole() {
    const DB: &str = "quic_large";
    // 6 MiB of rows against a 2 MiB window.
    const ROWS: usize = 96;
    const ROW_BYTES: usize = 64 * 1024;
    let matrix = boot().await;
    let client = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic");
    create_db_and_items(&client, DB).await;
    for chunk in 0..ROWS / 8 {
        client
            .execute_named(DB, |batch, names| {
                for n in 0..8 {
                    let row = doc()
                        .set("n", (chunk * 8 + n) as i64)?
                        .set("blob", "x".repeat(ROW_BYTES))?;
                    batch.try_insert(
                        format!("w{n}"),
                        Insert::with_repo("main", "items").row(row),
                        &names.repo("main"),
                    )?;
                }
                Ok(())
            })
            .await
            .expect("insert");
    }

    let reply = client
        .execute_named(DB, |batch, names| {
            let all = Query::from("items").with_scope(names.repo("main"));
            Ok(batch.try_query("all", all)?)
        })
        .await
        .expect("read");
    let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    assert_eq!(rows.len(), ROWS);

    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_subscription_over_quic_delivers_a_change() {
    const DB: &str = "quic_push";
    let matrix = boot().await;
    let watcher = Client::connect_quic(options(matrix.quic))
        .await
        .expect("watcher");
    create_db_and_items(&watcher, DB).await;
    let reply = watcher
        .execute_named(DB, |batch, _| {
            let watch = Subscribe::table(TableRef::with_repo("main", "items"));
            Ok(batch.subscribe("watch", watch.deliver_records().build()))
        })
        .await
        .expect("subscribe");
    let mut watch = watcher
        .named_subscription(&reply, &reply.handles)
        .expect("granted");

    let writer = Client::connect_quic(options(matrix.quic))
        .await
        .expect("writer");
    writer
        .execute_named(DB, |batch, names| {
            let row = doc().set("note", "delivered")?;
            Ok(batch.try_insert(
                "w",
                Insert::with_repo("main", "items").row(row),
                &names.repo("main"),
            )?)
        })
        .await
        .expect("write");
    tokio::time::timeout(AWAIT, async {
        while let Some(push) = watch.next().await {
            if let Some(NamedPushData::Change(_)) = push.expect("push").data {
                return;
            }
        }
        panic!("the subscription ended");
    })
    .await
    .expect("the change arrives");

    writer.close().await;
    watcher.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopping_server_ends_the_quic_session_at_once() {
    let matrix = boot().await;
    let client = Client::connect_quic(options(matrix.quic))
        .await
        .expect("connect_quic");
    client.ping().await.expect("ping");

    matrix.shutdown().await;

    // Well below the idle timeout: the server said so, the client did not wait.
    let after = tokio::time::timeout(Duration::from_secs(10), client.ping())
        .await
        .expect("the close reached the client");
    assert!(after.is_err(), "the server is gone");
}
