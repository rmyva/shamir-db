//! Hello and Pull read the source's stored identity: they take no write
//! admission, so they never queue behind a writer, and a changed identity is
//! still reported.

use std::time::Duration;

use shamir_db::access::{principal64_from_username, Actor};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::wire::repl::ReplResponse;

use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use crate::replication::tests::supervisor_tests::build_db;

async fn hello_epoch(source: &InProcessReplSource) -> u64 {
    let reply = tokio::time::timeout(Duration::from_secs(30), source.hello("follower"))
        .await
        .expect("hello waited for write admission")
        .expect("hello");
    let ReplResponse::Hello { repos, .. } = reply else {
        panic!("expected Hello, got {reply:?}");
    };
    repos
        .iter()
        .find(|info| info.db == "app" && info.repo == "main")
        .and_then(|info| info.history_epoch)
        .expect("app/main advertised with an epoch")
}

#[tokio::test]
async fn hello_and_pull_are_served_while_write_admission_is_held() {
    let leader = build_db().await;
    let (resolver, scope) = field_scope(&leader, "app", "main", &["id"]).await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.transactional();
    batch.scopes([scope]);
    batch
        .try_insert(
            "put",
            insert("items").row(doc! { "id" => "a" }),
            resolver.as_ref(),
        )
        .expect("insert lowers through the dictionary scope");
    leader
        .execute_as(
            Actor::User(principal64_from_username("alice")),
            "app",
            &batch.build(),
        )
        .await
        .expect("fixture write");

    let repo = leader
        .get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("leader repo");
    let source = InProcessReplSource::new((*leader).clone());
    let permit = repo.write_domain().admit().await.expect("write admission");

    let epoch = hello_epoch(&source).await;
    let pull = tokio::time::timeout(
        Duration::from_secs(30),
        source.pull("app", "main", 0, 10, None),
    )
    .await
    .expect("pull waited for write admission")
    .expect("pull");
    let ReplResponse::Pull { history_epoch, .. } = pull else {
        panic!("expected Pull, got {pull:?}");
    };
    assert_eq!(history_epoch, Some(epoch));
    drop(permit);

    repo.bump_history_epoch().await.expect("bump");
    assert_eq!(hello_epoch(&source).await, epoch + 1);
}
