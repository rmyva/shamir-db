//! Publication durability overrides and the resync-required covering
//! predicate, split from the former `replication_ddl_tests.rs` (layout cap).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    list_publications, publication, repl_scope, replication_profile, subscription,
};
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::read::receipts::{ListPublicationsReceipt, TypedReplyDto};

use crate::shamir_db::dict_scope;

use super::helpers::{list_reply_typed, setup};

/// S5c-X 2b: publishing an EPHEMERAL backend (in-memory repo, no persistent
/// WAL) requires an explicit `replication_serve: completed_reseed` durability
/// override. A plain in-memory repo + publication fails with the typed code
/// `ephemeral_backend_requires_completed_reseed` and leaves NO publication
/// row (the check runs before any store write); a second in-memory repo with
/// the explicit override publishes fine.
#[tokio::test]
async fn publication_over_ephemeral_backend_requires_completed_reseed() {
    use shamir_query_builder::ddl::create_repo;
    use shamir_query_types::durability::{DurabilityOverride, ReplicationServe};

    let shamir = setup().await;
    // A fn item (not a closure) so the returned `&str` borrows from the argument.
    fn err_code(error: &crate::query::batch::BatchError) -> Option<&str> {
        match error {
            crate::query::batch::BatchError::QueryError { code, .. } => code.as_deref(),
            _ => None,
        }
    }

    // Plain in-memory repo under the default durable policy.
    let mut b = Batch::new();
    b.id(1);
    b.op("cr", create_repo("r1"));
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();

    // Publication covering it → typed refusal.
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "cp",
        publication("pub_x").scope(repl_scope("testdb").repo("r1").build()),
    );
    let error = shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap_err();
    assert_eq!(
        err_code(&error),
        Some("ephemeral_backend_requires_completed_reseed"),
        "error: {error}"
    );
    assert!(error.to_string().contains("testdb/r1"), "{error}");
    assert!(
        error.to_string().contains("completed_reseed"),
        "message must name the required explicit value: {error}"
    );

    // No partial write: the typed id-12 receipt shows an EMPTY catalogue.
    let receipt = list_reply_typed(&shamir, 3, list_publications()).await;
    let TypedReplyDto::ListPublications(ListPublicationsReceipt { publications }) = receipt else {
        panic!("list_publications must decode to the id-12 receipt, got {receipt:?}")
    };
    assert!(
        publications.is_empty(),
        "no partial write: {publications:?}"
    );

    // Second in-memory repo with the EXPLICIT completed_reseed override.
    let mut b = Batch::new();
    b.id(4);
    b.op(
        "cr",
        create_repo("r2").durability(DurabilityOverride {
            replication_serve: Some(ReplicationServe::CompletedReseed),
            ..Default::default()
        }),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(5);
    b.op(
        "cp",
        publication("pub_y").scope(repl_scope("testdb").repo("r2").build()),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .expect("explicit completed_reseed override must allow publication");

    // The populated list is the typed id-12 receipt carrying the pub_y row
    // with its explicit completed_reseed scope; the store read below pins the
    // same persistence fact.
    let receipt = list_reply_typed(&shamir, 6, list_publications()).await;
    let TypedReplyDto::ListPublications(ListPublicationsReceipt { publications }) = receipt else {
        panic!("list_publications must decode to the id-12 receipt, got {receipt:?}")
    };
    assert_eq!(publications.len(), 1, "pub_y must be listed");
    assert_eq!(publications[0].name, "pub_y");
    assert_eq!(publications[0].scopes.len(), 1);
    assert_eq!(publications[0].scopes[0].db, "testdb");
    assert_eq!(publications[0].scopes[0].repo, Some(Some("r2".to_string())));

    let table = shamir.system_store().publications_table().await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let refs = crate::types::common::new_map();
    let ctx = crate::query::filter::FilterContext::new(interner, &refs);
    let result = table
        .read(
            &crate::query::read::ReadQuery::new("publications").filter(dict_scope::eq_filter(
                interner,
                "name",
                crate::query::filter::FilterValue::String("pub_y".to_string()),
            )),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1, "pub_y must persist");
}

/// S5c-X 2e: `has_resync_required_subscription_covering` — a subscription in
/// `state = "resync_required"` whose profile has a Pull stream over the repo
/// makes the predicate true for the covered (db, repo) and false for an
/// uncovered one; with no subscriptions at all it is false (the leader serve
/// path must NOT refuse subscription-free nodes).
#[tokio::test]
async fn resync_required_subscription_covering_predicate() {
    let shamir = setup().await;

    // No subscriptions → false for anything (regression guard).
    assert!(!shamir
        .has_resync_required_subscription_covering("testdb", "main")
        .await
        .unwrap());

    let mut b = Batch::new();
    b.id(1);
    b.op(
        "crp",
        replication_profile("cluster").stream(
            repl_scope("testdb").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "cs",
        subscription("sub_a", "tcp://leader:9000", "pub_a", "cluster"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();

    // An ACTIVE subscription does not block serving.
    assert!(!shamir
        .has_resync_required_subscription_covering("testdb", "main")
        .await
        .unwrap());

    shamir
        .mark_subscription_resync_required("sub_a", 100, 42)
        .await
        .unwrap();

    // Covered repo → true; uncovered repo/db → false.
    assert!(shamir
        .has_resync_required_subscription_covering("testdb", "main")
        .await
        .unwrap());
    assert!(!shamir
        .has_resync_required_subscription_covering("testdb", "other")
        .await
        .unwrap());
    assert!(!shamir
        .has_resync_required_subscription_covering("otherdb", "main")
        .await
        .unwrap());
}
