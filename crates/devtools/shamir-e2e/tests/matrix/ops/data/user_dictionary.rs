//! The dictionary operations of a user without superuser rights, against a live
//! server: the dictionary takes `Read` on the repository or a right on one of
//! its tables; registering names takes `Write` on the repository or a table.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::write::{doc, Insert};
use shamir_client::builder::Query;
use shamir_client::{BatchRequest, Client, ClientError, QueryValue};
use zeroize::Zeroizing;

use crate::common::{boot, create_db_and_items, options, Matrix};

const DB: &str = "user_dictionary";
const USER: &str = "reader";
const PASSWORD: &str = "a long reader pass phrase";
/// A field name only the repository closed to the user holds.
const SECRET: &str = "password_hint";

async fn write_row(
    client: &Client,
    repo: &'static str,
    table: &'static str,
    field: &'static str,
) -> Result<(), ClientError> {
    client
        .execute_named(DB, |batch, names| {
            let row = doc().set(field, "x")?;
            Ok(batch.try_insert(
                "w",
                Insert::with_repo(repo, table).row(row),
                &names.repo(repo),
            )?)
        })
        .await
        .map(|_| ())
}

/// The rows of `items`, keyed by name.
async fn rows(client: &Client) -> Result<Vec<QueryValue>, ClientError> {
    let reply = client
        .execute_named(DB, |batch, names| {
            let query = Query::from("items").with_scope(names.repo("main"));
            Ok(batch.try_query("r", query)?)
        })
        .await?;
    Ok(reply.response.rows_as(&reply.handles).expect("rows"))
}

fn has_field(rows: &[QueryValue], field: &str) -> bool {
    rows.iter().any(|row| row.get(field).is_some())
}

fn dump(repo: &str) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(20);
    batch.op("dump", ddl::interner_dump().repo(repo));
    batch.build()
}

fn touch(name: &str, incarnation: [u8; 16]) -> Batch {
    let mut batch = Batch::new();
    batch.id(21);
    batch.op(
        "touch",
        ddl::interner_touch([name])
            .repo("main")
            .incarnation(incarnation),
    );
    batch
}

fn nested(name: &str, incarnation: [u8; 16]) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(22);
    batch.sub_batch_no_bind("sub", touch(name, incarnation).build());
    batch.build()
}

/// Touch `name` alone, nested and inside an interactive transaction; a refused
/// begin is the answer of the last.
async fn touch_every_way(
    client: &Client,
    prefix: &str,
    incarnation: [u8; 16],
) -> [Result<(), ClientError>; 3] {
    let alone = client
        .execute(DB, touch(&format!("{prefix}_alone"), incarnation).build())
        .await;
    let sub = client
        .execute(DB, nested(&format!("{prefix}_nested"), incarnation))
        .await;
    let inside = match client.tx_begin(DB, "main", None).await {
        Ok(tx) => {
            let reply = client
                .tx_execute(
                    DB,
                    tx.tx_handle,
                    touch(&format!("{prefix}_in_tx"), incarnation).build(),
                )
                .await;
            client
                .tx_rollback(DB, tx.tx_handle)
                .await
                .expect("rollback");
            reply.map(|_| ())
        }
        Err(refused) => Err(refused),
    };
    [alone.map(|_| ()), sub.map(|_| ()), inside]
}

fn assert_denied<T: std::fmt::Debug>(result: Result<T, ClientError>) {
    match result {
        Err(ClientError::Db { code, message, .. }) => {
            assert_eq!(code, "access_denied", "{message}");
            assert!(!message.contains(SECRET), "{message}");
        }
        other => panic!("expected access_denied, got {other:?}"),
    }
}

async fn chmod(admin: &Client, repo: &str, mode: u16) {
    admin
        .chmod(DB, ddl::res::store(DB, repo), mode)
        .await
        .expect("chmod repository");
}

async fn chmod_items(admin: &Client, mode: u16) {
    admin
        .chmod(DB, ddl::res::table(DB, "main", "items"), mode)
        .await
        .expect("chmod table");
}

/// An ordinary user, logged in while both repositories are closed to it.
async fn setup(matrix: &Matrix) -> (Client, Client) {
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, DB).await;
    let mut hidden = Batch::new();
    hidden.id(2);
    hidden.create_repo("mr", ddl::create_repo("hidden"));
    hidden.create_table("tb", ddl::create_table("secrets").repo("hidden"));
    admin
        .execute(DB, hidden.build())
        .await
        .expect("create the hidden repository");
    write_row(&admin, "main", "items", "sku")
        .await
        .expect("seed main");
    write_row(&admin, "hidden", "secrets", SECRET)
        .await
        .expect("seed hidden");
    chmod(&admin, "main", 0o700).await;
    chmod(&admin, "hidden", 0o700).await;
    for (resource, mode) in [
        (ddl::res::database(DB), 0o755),
        (ddl::res::table(DB, "main", "items"), 0o755),
    ] {
        admin
            .chmod(DB, resource, mode)
            .await
            .expect("chmod database and table");
    }
    admin
        .create_scram_user(USER, Zeroizing::new(PASSWORD.to_string()), Vec::new())
        .await
        .expect("create the account");
    let user = Client::connect({
        let mut new_options = options(matrix.tcp);
        new_options.username = USER.into();
        new_options.password = Zeroizing::new(PASSWORD.as_bytes().to_vec());
        new_options
    })
    .await
    .expect("user login");
    (admin, user)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ordinary_user_uses_the_dictionaries_its_rights_allow() {
    let matrix = boot().await;
    let (admin, user) = setup(&matrix).await;
    admin.dump_repo(DB, "main").await.expect("admin dump");
    let incarnation = admin
        .repo_scope(DB, "main")
        .expect("dictionary scope")
        .incarnation();

    // Without rights: no dump, no touch, no names.
    assert_denied(user.execute(DB, dump("main")).await);
    let [alone, nested, begin] = touch_every_way(&user, "closed", incarnation).await;
    assert_denied(alone);
    assert_denied(nested);
    // A closed repository answers a begin as an absent one.
    let absent = user.tx_begin(DB, "gone", None).await.map(|_| ());
    assert!(matches!(begin, Err(ClientError::Db { .. })), "{begin:?}");
    assert_eq!(format!("{begin:?}"), format!("{absent:?}"));

    // A later read grant: the client dumps and reads by name; no new names
    // while neither the repository nor the table grants `w`.
    chmod(&admin, "main", 0o755).await;
    assert!(has_field(
        &rows(&user).await.expect("read after grant"),
        "sku"
    ));
    assert_denied(write_row(&user, "main", "items", "colour").await);
    for refused in touch_every_way(&user, "read_only", incarnation).await {
        assert_denied(refused);
    }

    // A write grant on the table alone: a new field name is written and read
    // back, though the repository still grants no `w`.
    chmod_items(&admin, 0o777).await;
    write_row(&user, "main", "items", "colour")
        .await
        .expect("write a new field");
    assert!(has_field(&rows(&user).await.expect("read back"), "colour"));
    for touched in touch_every_way(&user, "open", incarnation).await {
        touched.expect("touch with write rights");
    }
    admin.dump_repo(DB, "main").await.expect("admin re-dump");
    for name in ["open_alone", "open_nested", "open_in_tx"] {
        assert!(admin.resolve_field(DB, "main", name).is_some(), "{name}");
    }
    for name in ["closed_alone", "read_only_nested", "read_only_in_tx"] {
        assert!(admin.resolve_field(DB, "main", name).is_none(), "{name}");
    }

    // The other repository stays closed and its names stay unknown.
    assert_denied(user.execute(DB, dump("hidden")).await);
    assert!(user.resolve_field(DB, "hidden", SECRET).is_none());
    assert!(user.resolve_field(DB, "main", SECRET).is_none());

    user.close().await;
    admin.close().await;
    matrix.shutdown().await;
}
