//! The SDK's REST session against a live server.

use std::time::Duration;

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::write::upsert;
use shamir_client::builder::{doc, Query};
use shamir_client::{Client, ClientError};
use shamir_query_builder::ddl::auth::create_user;
use shamir_query_builder::wire::admin::{kick_sessions, logout};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

use super::fixture::{boot, Fixture, Settings};
use crate::common::{create_db_and_items, options, reconnect_options};

async fn connect(fixture: &Fixture) -> Client {
    Client::connect(options(fixture.tcp))
        .await
        .expect("connect")
}

const OPERATOR: &str = "operator";
const OPERATOR_PASSWORD: &str = "a long operator pass phrase";

async fn operator(fixture: &Fixture) -> Client {
    Client::connect({
        let mut new_options = options(fixture.tcp);
        new_options.username = OPERATOR.into();
        new_options.password = Zeroizing::new(OPERATOR_PASSWORD.as_bytes().to_vec());
        new_options
    })
    .await
    .expect("operator login")
}

fn assert_status<T: std::fmt::Debug>(result: Result<T, ClientError>, expected: u16) {
    assert!(
        matches!(&result, Err(ClientError::RestStatus { status, .. }) if *status == expected),
        "expected HTTP {expected}, got {result:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rest_session_writes_and_reads() {
    let fixture = boot(Settings::default()).await;
    let client = connect(&fixture).await;
    let db = "rest_rw";
    create_db_and_items(&client, db).await;

    let rest = client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");
    rest.ping().await.expect("REST ping");
    let pong = rest
        .request(&client, &DbRequest::Ping)
        .await
        .expect("signed request");
    assert!(matches!(pong, DbResponse::Pong), "{pong:?}");

    // `execute` carries ids both ways, as `Client::execute`; the two halves of
    // `execute_named` put names around it.
    let named = client
        .prepare_named(db, |batch, names| {
            let main = names.repo("main");
            batch.id(20);
            batch.try_upsert(
                "w",
                upsert("items")
                    .scoped(main.clone())
                    .key(doc! { "sku" => "R1" })
                    .value(doc! { "sku" => "R1", "qty" => 7 }),
            )?;
            Ok(batch.try_query("r", Query::from("items").with_scope(main))?)
        })
        .await
        .expect("lower by name");
    let response = rest
        .execute(&client, db, named.request().clone())
        .await
        .expect("write and read over REST");
    let response = client
        .name_response(&named, response)
        .await
        .expect("name the rows");
    let rows = &response.results.get(&OpSlot(1)).expect("rows").records;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get_value_str("sku"), Some("R1"));

    client.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_takes_and_returns_names_and_forgets_what_its_ddl_retires() {
    let fixture = boot(Settings::default()).await;
    let client = connect(&fixture).await;
    let db = "rest_named";
    create_db_and_items(&client, db).await;
    let rest = client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");

    let reply = rest
        .execute_named(&client, db, |batch, names| {
            let main = names.repo("main");
            batch.try_upsert(
                "w",
                upsert("items")
                    .scoped(main.clone())
                    .key(doc! { "sku" => "N1" })
                    .value(doc! { "sku" => "N1", "fresh" => 1 }),
            )?;
            Ok(batch.try_query("r", Query::from("items").with_scope(main))?)
        })
        .await
        .expect("write and read by name over REST");
    let rows = &reply
        .response
        .results
        .get(&OpSlot(1))
        .expect("rows")
        .records;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get_value_str("sku"), Some("N1"));
    assert!(client.repo_dictionary(db, "main").is_some());

    // A DDL naming a repository retires what is cached under the name, as
    // `Client::execute` does.
    let mut batch = Batch::new();
    batch.create_repo("repo", ddl::create_repo("main").if_not_exists());
    rest.execute(&client, db, batch.build())
        .await
        .expect("DDL over REST");
    assert!(client.repo_dictionary(db, "main").is_none());
    assert!(client.resolve_field(db, "main", "sku").is_none());

    // So does a DDL built by hand and sent as a whole request.
    let ddl_request = || {
        let mut batch = Batch::new();
        batch.create_repo("repo", ddl::create_repo("main").if_not_exists());
        DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: db.into(),
            batch: batch.build(),
        }
    };
    client.dump_repo(db, "main").await.expect("dump");
    rest.request(&client, &ddl_request())
        .await
        .expect("DDL request over REST");
    assert!(client.repo_dictionary(db, "main").is_none());
    client.dump_repo(db, "main").await.expect("dump");
    client
        .send_request(&ddl_request())
        .await
        .expect("DDL request on the connection");
    assert!(client.repo_dictionary(db, "main").is_none());

    client.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rest_session_takes_its_own_deadline() {
    // A listener that never answers, configured as the REST authority.
    let silent = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let fixture = boot(Settings {
        authority: Some(silent.local_addr().expect("address").to_string()),
        ..Default::default()
    })
    .await;
    let client = connect(&fixture).await;
    let budget = Duration::from_millis(200);
    let rest = client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session")
        .with_request_timeout(budget);

    let late = rest.ping().await;
    assert!(
        matches!(&late, Err(ClientError::RequestTimeout(spent, _)) if *spent == budget),
        "{late:?}"
    );

    client.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replayed_altered_and_excluded_requests_are_refused() {
    let fixture = boot(Settings::default()).await;
    let client = connect(&fixture).await;
    let other = client.open_rest_session("127.0.0.1:1").await;
    assert!(
        matches!(&other, Err(ClientError::Db { code, .. }) if code == "validation"),
        "{other:?}"
    );
    let rest = client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");

    let prepared = rest
        .prepare(&client, &DbRequest::Ping)
        .await
        .expect("prepare");
    rest.send(prepared.clone()).await.expect("first use");
    assert_status(rest.send(prepared).await, 401);

    let mut altered = rest
        .prepare(&client, &DbRequest::Ping)
        .await
        .expect("prepare");
    altered.body.push(0);
    assert_status(rest.send(altered).await, 401);

    let begin = DbRequest::TxBegin {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        repo: "main".into(),
        isolation: None,
    };
    assert_status(rest.request(&client, &begin).await, 403);
    for ending in [logout(false), kick_sessions("admin").build()] {
        assert_status(rest.request(&client, &ending).await, 403);
    }

    let create = create_user("bob", "correct horse battery staple")
        .hmac("00")
        .build()
        .expect("create_user builds");
    let mut inner = Batch::new();
    inner.op("u", create);
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("nested", inner.try_build().expect("inner batch"));
    let nested = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: outer.try_build().expect("outer batch"),
    };
    assert_status(rest.request(&client, &nested).await, 403);

    client.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nonce_expires() {
    let fixture = boot(Settings {
        nonce_ttl_ms: 100,
        ..Default::default()
    })
    .await;
    let client = connect(&fixture).await;
    let rest = client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");
    let prepared = rest
        .prepare(&client, &DbRequest::Ping)
        .await
        .expect("prepare");
    // The lifetime itself is what is under test.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_status(rest.send(prepared).await, 401);

    client.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_generation_ends_the_rest_session() {
    let fixture = boot(Settings::default()).await;
    let first = connect(&fixture).await;
    let stale = first
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");
    let prepared = stale
        .prepare(&first, &DbRequest::Ping)
        .await
        .expect("prepare");

    let resumed = first
        .reconnect(reconnect_options(fixture.tcp))
        .await
        .expect("reconnect");
    assert!(resumed.generation() > first.generation());
    assert_status(stale.send(prepared).await, 401);

    let fresh = resumed
        .open_rest_session(&fixture.authority)
        .await
        .expect("open a REST session for the new generation");
    fresh
        .request(&resumed, &DbRequest::Ping)
        .await
        .expect("request");

    resumed.close().await;
    first.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revoked_login_ends_the_rest_session() {
    let fixture = boot(Settings::default()).await;
    let client = connect(&fixture).await;
    let rest = client
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");
    let prepared = rest
        .prepare(&client, &DbRequest::Ping)
        .await
        .expect("prepare");
    // Changing the account's rights invalidates its logins.
    client
        .set_replicator("admin", true)
        .await
        .expect("set replicator");
    assert_status(rest.send(prepared).await, 401);

    client.close().await;
    fixture.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logout_and_kick_end_the_rest_session() {
    let fixture = boot(Settings::default()).await;
    let admin = connect(&fixture).await;
    admin
        .create_scram_user(
            OPERATOR,
            Zeroizing::new(OPERATOR_PASSWORD.to_string()),
            Vec::new(),
        )
        .await
        .expect("create the account");

    let kicked = operator(&fixture).await;
    let rest = kicked
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");
    let prepared = rest
        .prepare(&kicked, &DbRequest::Ping)
        .await
        .expect("prepare");
    let ended = admin.kick_sessions(OPERATOR, None).await.expect("kick");
    assert_eq!(ended, 1);
    assert_status(rest.send(prepared).await, 401);

    let leaving = operator(&fixture).await;
    let rest = leaving
        .open_rest_session(&fixture.authority)
        .await
        .expect("open the REST session");
    let prepared = rest
        .prepare(&leaving, &DbRequest::Ping)
        .await
        .expect("prepare");
    leaving.logout(false).await.expect("logout");
    assert_status(rest.send(prepared).await, 401);

    kicked.close().await;
    admin.close().await;
    fixture.handle.shutdown().await;
}
