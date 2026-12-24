//! `Client::logout`, `Client::kick_sessions`, the per-user session cap and
//! expiry against a live server: what ends and what they leave alone.

use std::rc::Rc;

use futures::StreamExt;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::dict::Detached;
use shamir_client::builder::write::upsert;
use shamir_client::builder::{doc, Query};
use shamir_client::{Client, ClientError};
use shamir_connect::common::admit::ACTIVE_WINDOW_NS;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_connect::server::family::snapshot::MAX_FAMILIES_PER_USER;
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityRow, ActivityScope, ListActivityReq,
};
use shamir_query_types::read::ScopeTable;
use shamir_scram_test_support::v2_scram_exchange;
use shamir_transport_tcp::tls::extract_tls_exporter;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use zeroize::Zeroizing;

use crate::common::{
    assert_disconnected, boot, create_db_and_items, options, reconnect_options, repo_field_dict,
    tls_connect, Matrix, USERNAME,
};

const OPERATOR: &str = "operator";
const VIEWER: &str = "viewer";
const PASSWORD: &str = "a long operator pass phrase";

/// A session of `username` over plain TCP, so that it can also reconnect.
async fn session(matrix: &Matrix, username: &str) -> Client {
    Client::connect_plain({
        let mut new_options = options(matrix.plain);
        new_options.username = username.into();
        new_options.password = Zeroizing::new(PASSWORD.as_bytes().to_vec());
        new_options
    })
    .await
    .expect("login")
}

/// The bootstrap superuser, after creating `operator` (a second superuser)
/// and `viewer` (no rights).
async fn admin_with_accounts(matrix: &Matrix) -> Client {
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    for name in [OPERATOR, VIEWER] {
        admin
            .create_scram_user(name, Zeroizing::new(PASSWORD.to_string()), Vec::new())
            .await
            .expect("create the account");
    }
    admin
        .set_superuser(OPERATOR, true)
        .await
        .expect("grant superuser");
    admin
}

async fn refuses_reconnect(matrix: &Matrix, client: &Client) {
    let reconnected = client
        .reconnect_plain(reconnect_options(matrix.plain))
        .await;
    assert!(reconnected.is_err(), "an ended session must not reconnect");
}

/// The operator's rows of one activity registry, sessions oldest first.
async fn operator_rows(admin: &Client, db: &str, kind: ActivityKind) -> Vec<ActivityRow> {
    let page = admin
        .list_activity(
            db,
            ListActivityReq {
                scope: ActivityScope::All,
                kind,
                limit: None,
                continuation: None,
            },
        )
        .await
        .expect("list activity");
    let mut rows: Vec<ActivityRow> = page
        .rows
        .into_iter()
        .filter(|row| match row {
            ActivityRow::Session { user, .. }
            | ActivityRow::Request { user, .. }
            | ActivityRow::Transaction { user, .. }
            | ActivityRow::Cursor { user, .. } => user == OPERATOR,
        })
        .collect();
    rows.sort_by_key(|row| match row {
        ActivityRow::Session { created_at_ns, .. } => *created_at_ns,
        _ => 0,
    });
    rows
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logout_ends_the_family_and_leaves_the_other_sessions() {
    let matrix = boot().await;
    let admin = admin_with_accounts(&matrix).await;
    let first = session(&matrix, OPERATOR).await;
    let second = session(&matrix, OPERATOR).await;

    assert_eq!(first.logout(false).await.expect("logout"), 1);
    second.ping().await.expect("the other session stays");
    // Only the second family is left: the first is gone, not just its socket.
    assert_eq!(admin.kick_sessions(OPERATOR, None).await.expect("kick"), 1);
    assert!(second.ping().await.is_err());
    refuses_reconnect(&matrix, &second).await;

    // `disconnect` drops only the socket: the family is still there to be
    // ended. `close` ends it, so its place is free at once.
    session(&matrix, OPERATOR).await.disconnect().await;
    assert_eq!(admin.kick_sessions(OPERATOR, None).await.expect("kick"), 1);
    session(&matrix, OPERATOR).await.close().await;
    assert_eq!(admin.kick_sessions(OPERATOR, None).await.expect("kick"), 0);
    // A client that handed its session on leaves it to the successor. A
    // session resumes under the channel binding it was opened with.
    let first = session(&matrix, OPERATOR).await;
    let resumed = first
        .reconnect_plain(reconnect_options(matrix.plain))
        .await
        .expect("reconnect");
    first.close().await;
    resumed.ping().await.expect("the successor serves");
    resumed.close().await;
    assert_eq!(admin.kick_sessions(OPERATOR, None).await.expect("kick"), 0);

    second.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logout_can_end_every_session_of_the_user() {
    let matrix = boot().await;
    let admin = admin_with_accounts(&matrix).await;
    let other = session(&matrix, OPERATOR).await;
    let caller = session(&matrix, OPERATOR).await;

    assert_eq!(caller.logout(true).await.expect("logout"), 2);
    assert!(other.ping().await.is_err());
    refuses_reconnect(&matrix, &other).await;
    assert_eq!(admin.kick_sessions(OPERATOR, None).await.expect("kick"), 0);
    admin.ping().await.expect("another user is unaffected");

    other.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_ends_transactions_cursors_and_reconnect() {
    let matrix = boot().await;
    let admin = admin_with_accounts(&matrix).await;
    let db = "kick_state";
    create_db_and_items(&admin, db).await;
    let dict = repo_field_dict(&admin, db, "main", &["sku", "qty"]).await;
    let mut seed = Batch::new();
    seed.id(20);
    for (alias, sku) in [("a", "a"), ("b", "b")] {
        seed.try_upsert(
            alias,
            upsert("items")
                .scoped(dict.clone())
                .key(doc! { "sku" => sku })
                .value(doc! { "sku" => sku, "qty" => 1 }),
        )
        .expect("upsert op builds");
    }
    admin
        .execute(db, seed.build())
        .await
        .expect("seed two rows");

    let operator = session(&matrix, OPERATOR).await;
    let dict = repo_field_dict(&operator, db, "main", &["sku", "qty"]).await;
    let transaction = operator.transaction(db, "main", None).await.expect("begin");
    let (incarnation, _) = operator.repo_dictionary(db, "main").expect("dictionary");
    let query = Query::from("items")
        .with_scope(Rc::new(Detached(dict)))
        .build()
        .expect("query build");
    let scope = ScopeTable {
        repo: "main".into(),
        incarnation: incarnation.to_vec(),
    };
    let mut cursor = operator.stream_cursor(db, query, 1, vec![scope]);
    cursor.next().await.expect("first row").expect("first page");
    for kind in [ActivityKind::Transactions, ActivityKind::Cursors] {
        assert_eq!(operator_rows(&admin, db, kind).await.len(), 1, "{kind:?}");
    }

    assert_eq!(admin.kick_sessions(OPERATOR, None).await.expect("kick"), 1);

    for kind in [
        ActivityKind::Sessions,
        ActivityKind::Transactions,
        ActivityKind::Cursors,
    ] {
        assert!(operator_rows(&admin, db, kind).await.is_empty(), "{kind:?}");
    }
    assert!(operator.ping().await.is_err());
    refuses_reconnect(&matrix, &operator).await;

    drop(cursor);
    drop(transaction);
    operator.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_ends_the_one_session_chosen_from_the_listing() {
    let matrix = boot().await;
    let admin = admin_with_accounts(&matrix).await;
    let db = "kick_one";
    create_db_and_items(&admin, db).await;
    let chosen = session(&matrix, OPERATOR).await;
    let kept = session(&matrix, OPERATOR).await;

    let rows = operator_rows(&admin, db, ActivityKind::Sessions).await;
    assert_eq!(rows.len(), 2);
    let ActivityRow::Session { session_handle, .. } = &rows[0] else {
        panic!("a session row, got {:?}", rows[0]);
    };
    assert_eq!(
        admin
            .kick_sessions(OPERATOR, Some(*session_handle))
            .await
            .expect("kick one"),
        1
    );
    assert!(chosen.ping().await.is_err());
    refuses_reconnect(&matrix, &chosen).await;
    kept.ping().await.expect("the other session stays");

    let gone = admin.kick_sessions(OPERATOR, Some(*session_handle)).await;
    assert!(
        matches!(&gone, Err(ClientError::Db { code, .. }) if code == "not_found"),
        "{gone:?}"
    );

    chosen.close().await;
    kept.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kick_is_for_superusers_only() {
    let matrix = boot().await;
    let admin = admin_with_accounts(&matrix).await;
    let viewer = session(&matrix, VIEWER).await;

    let refused = viewer.kick_sessions(OPERATOR, None).await;
    assert!(
        matches!(&refused, Err(ClientError::Db { code, .. }) if code == "permission_denied"),
        "{refused:?}"
    );
    admin.ping().await.expect("nothing ended");

    viewer.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

/// A hand-held session of the bootstrap superuser that never sends a request,
/// so only the server can end its connection.
async fn silent_session(matrix: &Matrix) -> TlsStream<TcpStream> {
    let mut tls = tls_connect(matrix.tcp).await;
    let exporter = extract_tls_exporter(&tls).expect("TLS exporter");
    v2_scram_exchange(&mut tls, USERNAME, crate::common::PASSWORD, exporter).await;
    tls
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_session_cap_disconnects_the_idle_session_it_drops() {
    let matrix = boot().await;
    // The first of the user's sessions is the least recently active one.
    let mut oldest = silent_session(&matrix).await;
    let mut others = Vec::new();
    for _ in 1..MAX_FAMILIES_PER_USER {
        others.push(
            Client::connect(options(matrix.tcp))
                .await
                .expect("login below the cap"),
        );
    }
    matrix.handle.age_sessions(ACTIVE_WINDOW_NS);

    let newest = Client::connect(options(matrix.tcp))
        .await
        .expect("login at the cap");

    assert_disconnected(&mut oldest).await;
    newest.ping().await.expect("the new session serves");
    for client in &others {
        client.ping().await.expect("the other sessions stay");
    }

    newest.close().await;
    for client in others {
        client.close().await;
    }
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expiry_disconnects_a_session_and_leaves_nothing_behind() {
    let matrix = boot().await;
    let admin = admin_with_accounts(&matrix).await;
    let db = "expiry_state";
    create_db_and_items(&admin, db).await;
    let dict = repo_field_dict(&admin, db, "main", &["sku", "qty"]).await;
    let mut seed = Batch::new();
    seed.id(20);
    for (alias, sku) in [("a", "a"), ("b", "b")] {
        seed.try_upsert(
            alias,
            upsert("items")
                .scoped(dict.clone())
                .key(doc! { "sku" => sku })
                .value(doc! { "sku" => sku, "qty" => 1 }),
        )
        .expect("upsert op builds");
    }
    admin
        .execute(db, seed.build())
        .await
        .expect("seed two rows");

    let mut silent = silent_session(&matrix).await;
    let operator = session(&matrix, OPERATOR).await;
    let dict = repo_field_dict(&operator, db, "main", &["sku", "qty"]).await;
    let transaction = operator.transaction(db, "main", None).await.expect("begin");
    let (incarnation, _) = operator.repo_dictionary(db, "main").expect("dictionary");
    let query = Query::from("items")
        .with_scope(Rc::new(Detached(dict)))
        .build()
        .expect("query build");
    let scope = ScopeTable {
        repo: "main".into(),
        incarnation: incarnation.to_vec(),
    };
    let mut cursor = operator.stream_cursor(db, query, 1, vec![scope]);
    cursor.next().await.expect("first row").expect("first page");
    for kind in [ActivityKind::Transactions, ActivityKind::Cursors] {
        assert_eq!(operator_rows(&admin, db, kind).await.len(), 1, "{kind:?}");
    }

    // What the periodic sweep does once the idle time has passed.
    let later = UnixNanos::now().as_u64() + 16 * ns::MINUTE;
    matrix.handle.session_families().gc_expired(later);

    assert_disconnected(&mut silent).await;
    assert!(operator.ping().await.is_err());
    refuses_reconnect(&matrix, &operator).await;
    // Every session expired, this observer's too: it logs in again.
    let observer = Client::connect(options(matrix.tcp))
        .await
        .expect("login after the sweep");
    for kind in [
        ActivityKind::Sessions,
        ActivityKind::Transactions,
        ActivityKind::Cursors,
    ] {
        assert!(
            operator_rows(&observer, db, kind).await.is_empty(),
            "{kind:?}"
        );
    }

    drop(cursor);
    drop(transaction);
    operator.close().await;
    observer.close().await;
    admin.close().await;
    matrix.shutdown().await;
}
