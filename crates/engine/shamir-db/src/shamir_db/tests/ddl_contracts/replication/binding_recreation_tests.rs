//! Durable-binding-outlives-profile recreation contract tests, split from
//! the former `replication_ddl_tests.rs` (layout cap).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    drop_replication_profile, repl_scope, replication_profile, subscription,
};
use shamir_query_builder::doc;
use shamir_query_builder::Query;
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::read::OpSlot;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::shamir_db::dict_scope::field_scope;

use super::helpers::{setup, sub_row};

/// S5c-X PR8b-2 (evidence rows 3 + 5, recreate-profile leg; round 2 C11
/// reorder): the REAL recreate-after-delete flow — once a row is bound, the
/// DURABLE binding outlives everything: deleting `profile_a`, recreating it
/// with DIFFERENT scopes (which now succeeds — no profile row exists to
/// guard; the upsert-mismatch refusal while the profile is still referenced
/// lives in `binding_lifecycle_tests::binding_profile_replacement_…`), and
/// recreating it with the SAME scopes never lifts the quarantine; the row
/// keeps its ORIGINAL binding and the original destinations stay blocked.
#[tokio::test]
async fn recreating_profile_with_different_scopes_keeps_original_binding() {
    let shamir = setup().await;
    let instance = shamir.get_db("testdb").unwrap();
    for repo in ["main", "side"] {
        instance
            .add_repo(
                RepoConfig::new(repo, BoxRepoFactory::in_memory())
                    .add_table(crate::engine::table::TableConfig::new("users")),
            )
            .await
            .unwrap();
    }

    // Valid durable binding: profile_a over testdb/main, sub_a active.
    let mut b = Batch::new();
    b.id(1);
    b.op(
        "crp",
        replication_profile("profile_a").stream(
            repl_scope("testdb").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "cs",
        subscription("sub_a", "tcp://leader:9000", "pub_a", "profile_a"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    shamir
        .mark_subscription_resync_required("sub_a", 100, 42)
        .await
        .unwrap();

    // S5c-X round 2 (C11): the REAL recreate-after-delete flow. DELETE the
    // referenced profile FIRST — no profile row exists to guard anymore, so
    // recreating it with DIFFERENT scopes SUCCEEDS now.
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "drp",
        drop_replication_profile("profile_a")
            .hmac("dummy")
            .build()
            .expect("drop replication profile builder"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(3);
    b.op(
        "crp2",
        replication_profile("profile_a").stream(
            repl_scope("testdb").repo("side").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .expect("recreating an UNREFERENCED profile with new scopes must succeed");

    // The row keeps its ORIGINAL binding: testdb/main only.
    let row = sub_row(&shamir, "sub_a").await;
    let destinations = row
        .get("binding_destinations")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(destinations.len(), 1);
    assert_eq!(
        destinations[0].get("repo").and_then(|v| v.as_str()),
        Some("main")
    );

    // The ORIGINAL destination stays blocked (the binding outlived both the
    // profile and its different-scopes recreation), and the proposed new
    // scope is NOT quarantined.
    let outcome = shamir.read_changelog_bounded("testdb", "main", 0, 10).await;
    assert!(
        outcome.is_err(),
        "original bound destination must stay quarantined"
    );
    let error = match outcome {
        Err(error) => error,
        Ok(_) => panic!("original bound destination must stay quarantined after reopen"),
    };
    assert_eq!(error.code(), Some("resync_required"));
    // `side` was never bound: writes AND reads work with actual data.
    let mut b = Batch::new();
    b.id(4);
    let rs = field_scope(&shamir, "testdb", "side", &["name", "age"]).await;
    b.scopes([rs.scope.clone()]);
    b.try_insert(
        "ins",
        shamir_query_builder::write::Insert::with_repo("side", "users")
            .row(doc! { "name" => "Side", "age" => 2 }),
        &*rs.resolver,
    )
    .expect("fixture insert build");
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let mut b = Batch::new();
    b.id(5);
    b.scopes([rs.scope.clone()]);
    b.try_query(
        "r",
        Query::with_repo("side", "users").with_scope(std::rc::Rc::clone(&rs.resolver)),
    )
    .expect("fixture query build");
    let resp = shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let served = crate::shamir_db::dict_scope::served_row(
        &resp.results[&OpSlot(0)].records[0],
        &*rs.resolver,
        &["name", "age"],
    );
    assert_eq!(served.get("name").and_then(|v| v.as_str()), Some("Side"));

    // Drop again, then recreate with the SAME scopes: the original gate
    // STILL holds (same-scopes recreation never lifts a quarantine).
    let mut b = Batch::new();
    b.id(6);
    b.op(
        "drp2",
        drop_replication_profile("profile_a")
            .hmac("dummy")
            .build()
            .expect("drop replication profile builder"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let mut b = Batch::new();
    b.id(7);
    b.op(
        "same",
        replication_profile("profile_a").stream(
            repl_scope("testdb").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let outcome = shamir.read_changelog_bounded("testdb", "main", 0, 10).await;
    let error = match outcome {
        Err(error) => error,
        Ok(_) => panic!("same-scopes recreation must keep the quarantine gate"),
    };
    assert_eq!(error.code(), Some("resync_required"));
}
