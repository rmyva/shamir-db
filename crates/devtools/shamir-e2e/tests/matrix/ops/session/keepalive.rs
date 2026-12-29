//! A quiet client keeps its session by pinging itself.

use std::time::Duration;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::write::{doc, Insert};
use shamir_client::{Client, NamedPushData};
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_query_types::TableRef;

use crate::common::{boot, create_db_and_items, options};

const DB: &str = "keepalive";
/// Ten minutes: under the 15 of idle once, past them twice.
const AGE_NS: u64 = 10 * ns::MINUTE;
const QUIET: Duration = Duration::from_millis(100);
const AWAIT: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quiet_subscriber_pings_so_its_session_is_not_idle() {
    let matrix = boot().await;
    let setup = Client::connect(options(matrix.tcp))
        .await
        .expect("setup login");
    create_db_and_items(&setup, DB).await;
    setup.close().await;

    let watcher = Client::connect(options(matrix.tcp))
        .await
        .expect("watcher login");
    watcher.set_keepalive(Some(QUIET));
    let silent = Client::connect(options(matrix.tcp))
        .await
        .expect("silent login");
    silent.set_keepalive(None);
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

    // The setup client is closed; observe the watcher's own family activity
    // directly so the observation does not refresh that session itself.
    let watcher_identity = SessionIdentity::from_bytes(watcher.session_id());
    let activity_before_age = UnixNanos::now().as_u64();
    matrix.handle.age_sessions(AGE_NS);
    tokio::time::timeout(AWAIT, async {
        loop {
            let last_activity = matrix
                .handle
                .session_families()
                .last_activity_ns(&watcher_identity)
                .expect("watcher family remains present");
            if last_activity >= activity_before_age {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("watcher keepalive must refresh its family after first age");

    // The watcher was observed refreshed after the first age; the second age
    // expires the silent session while the watcher remains active.
    matrix.handle.age_sessions(AGE_NS);

    assert!(silent.ping().await.is_err(), "an idle session expires");
    watcher.ping().await.expect("the pinged session stays");

    let writer = Client::connect(options(matrix.tcp))
        .await
        .expect("writer login");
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
