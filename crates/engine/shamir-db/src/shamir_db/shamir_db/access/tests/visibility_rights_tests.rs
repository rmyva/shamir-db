use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::batch::{BatchError, VisibilityState, VisibilityWait};
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::ShamirDb;

const DB: &str = "testdb";
const REPO: &str = "main";
const USER: u64 = 77;
const WRITER: u64 = 78;
const STRANGER: u64 = 99;

fn meta(owner: Actor, mode: u16) -> ResourceMeta {
    ResourceMeta {
        owner,
        group: None,
        mode,
    }
}

/// The minimal rights of the guide: `r-x` on the database, `--x` on the
/// repository, the rights on one table each.
async fn minimal_rights() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db(DB).await.unwrap();
    let config = RepoConfig::new(REPO, BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("mine"))
        .add_table(TableConfig::new("inbox"));
    shamir.add_repo(DB, config).await.unwrap();
    for (path, meta) in [
        (ResourcePath::database(DB), meta(Actor::System, 0o705)),
        (ResourcePath::store(DB, REPO), meta(Actor::System, 0o701)),
        (
            ResourcePath::table(DB, REPO, "mine"),
            meta(Actor::User(USER), 0o700),
        ),
        // Write without read.
        (
            ResourcePath::table(DB, REPO, "inbox"),
            meta(Actor::User(WRITER), 0o200),
        ),
    ] {
        shamir.set_resource_meta(&path, &meta).await.unwrap();
    }
    shamir
}

async fn wait(shamir: &ShamirDb, user: u64, version: u64) -> Result<VisibilityState, BatchError> {
    shamir
        .wait_for_visibility(Actor::User(user), DB, REPO, version, VisibilityWait::Strict)
        .await
}

// Red before: both table users got `access_denied`.
#[tokio::test]
async fn a_user_of_one_table_waits_for_the_own_write() {
    let shamir = minimal_rights().await;
    let scope = field_scope(&shamir, DB, REPO, &["id"]).await;
    let mut batch = Batch::new();
    batch.transactional();
    batch.scopes([scope.scope.clone()]);
    batch
        .try_insert(
            "w",
            insert("mine").row(doc().set("id", "own").expect("field")),
            scope.resolver.as_ref(),
        )
        .expect("insert");
    let response = shamir
        .execute_as(Actor::User(USER), DB, &batch.try_build().expect("batch"))
        .await
        .unwrap();
    let version = response
        .transaction
        .and_then(|tx| tx.commit_version)
        .expect("commit position");

    assert_eq!(
        wait(&shamir, USER, version).await.unwrap(),
        VisibilityState::Visible
    );
    assert_eq!(
        wait(&shamir, WRITER, version).await.unwrap(),
        VisibilityState::Visible
    );
    let refused = wait(&shamir, STRANGER, version).await.unwrap_err();
    assert_eq!(refused.code(), Some("access_denied"));
}
