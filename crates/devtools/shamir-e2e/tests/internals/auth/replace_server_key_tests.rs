//! `replace-server-key` against a real server: the old pin is refused by every
//! way in, the new one logs in with the same password and the data is there.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::builder::Query;
use shamir_client::{
    Client, ClientError, ConnectOptions, CredentialKey, IdentityFailure, KeyConnectOptions,
    ReconnectOptions,
};
use shamir_query_types::read::OpSlot;
use shamir_server::server_key::{self, ReplaceKeyError, ReplaceServerKeyArgs};
use tempfile::TempDir;
use zeroize::Zeroizing;

use super::support::{connect, launch, reopen, with_password};

const PASSWORD: &str = "correct horse battery staple";

fn pinned(addr: std::net::SocketAddr, pin: [u8; 32]) -> ConnectOptions {
    let mut options = ConnectOptions::new(
        addr,
        "localhost".into(),
        "admin".into(),
        Zeroizing::new(PASSWORD.as_bytes().to_vec()),
    );
    options.trusted_pin = Some(pin);
    options
}

fn key_options(addr: std::net::SocketAddr, kid: &str, pin: [u8; 32]) -> KeyConnectOptions {
    KeyConnectOptions::new(
        addr,
        "localhost".into(),
        "admin".into(),
        kid.to_string(),
        CredentialKey::from_seed([7; 32]),
        pin,
        String::new(),
    )
}

async fn write_row(client: &Client) {
    let mut setup = Batch::new();
    setup.id(1);
    setup.create_db("db", ddl::create_db("kept"));
    client
        .execute("default", setup.build())
        .await
        .expect("create db");
    let mut tables = Batch::new();
    tables.id(2);
    tables.create_repo("repo", ddl::create_repo("main"));
    tables.create_table("table", ddl::create_table("items").repo("main"));
    client
        .execute("kept", tables.build())
        .await
        .expect("create table");
    client.dump_repo("kept", "main").await.expect("dump");
    client
        .touch_fields("kept", "main", &["sku"])
        .await
        .expect("touch");
    let dict = client.repo_scope("kept", "main").expect("dictionary");
    let mut rows = Batch::new();
    rows.id(3);
    rows.try_insert("ins", insert("items").row(doc! { "sku" => "X1" }), &dict)
        .expect("insert build");
    client
        .execute_with_touch("kept", rows.build())
        .await
        .expect("insert");
}

fn refused_for_the_pin(result: Result<Client, ClientError>) -> bool {
    matches!(
        result,
        Err(ClientError::ServerIdentityChanged(ref change))
            if change.reason == IdentityFailure::PinMismatch && change.rotation.is_none()
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replacing_the_server_key_ends_every_trust_in_the_old_one() {
    let temp = TempDir::new().expect("tempdir");
    let args = ReplaceServerKeyArgs {
        actor: "test-operator".to_string(),
    };
    let handle = launch(&temp, with_password("admin", PASSWORD)).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    let admin = connect(addr, "admin", PASSWORD).await.expect("login");
    write_row(&admin).await;
    let credential = CredentialKey::from_seed([7; 32]);
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "admin key")
        .await
        .expect("begin enrollment");
    let transcript = admin
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).await.expect("sign").to_vec();
    let kid = admin
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll")
        .kid;
    let old_pin = admin.server_pub_key_pin();
    let old_session = admin.reconnect_state();

    let refused = server_key::run(temp.path(), &args, || true);
    assert!(
        matches!(refused, Err(ReplaceKeyError::Locked(_))),
        "a running server must refuse the command: {refused:?}"
    );
    admin.close().await;
    handle.shutdown().await;

    let report = reopen(|| server_key::run(temp.path(), &args, || true)).await;
    assert_eq!(report.previous_pin, old_pin);
    assert_ne!(report.pin, old_pin);

    let handle = launch(&temp, with_password("admin", PASSWORD)).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    assert!(refused_for_the_pin(
        Client::connect(pinned(addr, old_pin)).await
    ));
    assert!(refused_for_the_pin(
        Client::connect_key(key_options(addr, &kid, old_pin)).await
    ));
    assert!(old_session
        .reconnect(ReconnectOptions::new(addr, "localhost".into()))
        .await
        .is_err());

    Client::connect_key(key_options(addr, &kid, report.pin))
        .await
        .expect("the login key works under the new pin");
    let client = Client::connect(pinned(addr, report.pin))
        .await
        .expect("the same password under the new pin");
    let mut read = Batch::new();
    read.id(4);
    read.query("rows", Query::from("items").build().expect("query"));
    let response = client
        .execute_with_touch("kept", read.build())
        .await
        .expect("read");
    let rows = response.results.get(&OpSlot(0)).expect("rows");
    assert_eq!(rows.records.len(), 1);
    assert_eq!(rows.records[0].get_value_str("sku"), Some("X1"));
    client.close().await;
    handle.shutdown().await;
}
