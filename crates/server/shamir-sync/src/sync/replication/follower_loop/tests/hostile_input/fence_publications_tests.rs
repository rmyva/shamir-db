//! Hostile-input coverage limits for `fence::publications`
//! (`transport/seed/fence.rs`): the function reads `system/publications`
//! TABLE STATE and decodes the `scopes` column in MessagePack through an
//! in-memory create-then-read round-trip.
//!
//! REACHABILITY NOTE: `publications` reads the engine table into typed
//! `QueryValue`s, then serializes `row["scopes"]` and decodes those bytes as
//! `Vec<ReplScope>`. Its writer is validated publication DDL; this test lane
//! has no crate-visible raw-row writer to corrupt `scopes` while preserving
//! the rest of the store state. The valid producer controls below are not
//! hostile coverage. Raw bytes cannot be supplied to `publications`; typed
//! hostile stream fixtures exercise `decode_streams` at its separate boundary.

use std::sync::Arc;

use shamir_db::access::{principal64_from_username, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{publication, repl_scope};
use shamir_query_types::admin::CreatePublicationOp;

use crate::replication::source::seed::fence::publications;

async fn build_db(owner_label: &str) -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64_from_username(owner_label));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg, owner)
        .await
        .expect("add repo");
    shamir
}

async fn create_publication(db: &ShamirDb, name: &str) {
    // The scope names a repository this store does not host: publishing a local
    // in-memory repository needs a durability override that is not under test.
    // Publication DDL manages the system catalogue, so it runs through the
    // trusted `execute` path (as the engine DDL tests do), not as a db owner.
    let mut batch = Batch::named(name);
    batch.id(name);
    batch.op(
        name,
        publication(name).scope(repl_scope("remote").repo("main").build()),
    );
    let resp = db
        .execute("app", &batch.build())
        .await
        .expect("publication DDL executes");
    assert!(
        !resp.results.contains_key("__error"),
        "publication DDL failed: {resp:?}"
    );
}

/// A fresh store publishes nothing: the reader must succeed with an EMPTY
/// list (never a partially filled list passed off as success).
#[tokio::test]
async fn empty_publication_table_reads_as_empty_success() {
    let db = Arc::new(build_db("alice").await);
    let ops = publications(&db).await.expect("publications read");
    assert!(ops.is_empty(), "fresh store must publish nothing: {ops:?}");
}

/// Accepted-seed control: a producer-created publication round-trips
/// through table state into exactly the typed op the producer declared.
#[tokio::test]
async fn producer_created_publication_roundtrips_exactly() {
    let db = Arc::new(build_db("alice").await);
    create_publication(&db, "pub_app").await;
    let ops = publications(&db).await.expect("publications read");
    assert_eq!(
        ops,
        vec![CreatePublicationOp {
            create_publication: "pub_app".to_string(),
            scopes: vec![repl_scope("remote").repo("main").build()],
        }],
        "table state must decode to the exact producer-declared publication"
    );
}
