//! `resync_required` quarantine contract tests, split from the former
//! `replication_ddl_tests.rs` (layout cap).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    alter_subscription, drop_replication_profile, drop_subscription, list_subscriptions,
    repl_scope, replication_profile, replication_status, subscription,
};
use shamir_query_builder::doc;
use shamir_query_builder::Query;
use shamir_query_types::admin::{
    ReplDirection, ReplMode, SeedStatusRow, SeedSubscriptionLiveStatus,
};
use shamir_query_types::read::receipts::{ListSubscriptionsReceipt, TypedReplyDto};
use shamir_query_types::read::{OpSlot, QueryRecord};

use crate::access::Actor;
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::shamir_db::dict_scope;
use crate::shamir_db::dict_scope::field_scope;
use crate::types::value::QueryValue;
use crate::AdminExecOptions;

use super::helpers::{list_reply_typed, setup, sub_field};

/// RI-10 Part 2: `mark_subscription_resync_required` (called by the
/// follower-loop supervisor on a terminal `JournalGap`) persists
/// `state = "resync_required"` on the subscription's row, and that value
/// round-trips verbatim through BOTH `ListSubscriptions` and
/// `ReplicationStatus` — the pre-existing admin surface that already echoes
/// `state` (no new endpoint was added). Every admin action on the
/// quarantined row is refused (typed `resync_required`), and — S5c-X
/// PR8b-2 — so is DROP: dropping is not evidence of consistency.
#[tokio::test]
async fn resync_required_round_trips_through_status_and_list_then_refuses_recovery() {
    let shamir = setup().await;

    let mut b = Batch::new();
    b.id(1);
    b.op(
        "crp",
        replication_profile("profile_a").stream(
            repl_scope("app").repo("main").build(),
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

    // Simulate what the supervisor does when `run_follower_loop` returns a
    // terminal `ReplError::JournalGap`.
    shamir
        .mark_subscription_resync_required("sub_a", 100, 42)
        .await
        .unwrap();
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("resync_required".into())
    );

    // The typed id-11 receipt round-trips the persisted state verbatim (the
    // store read above pins the same fact).
    let receipt = list_reply_typed(&shamir, 2, list_subscriptions()).await;
    let TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt { subscriptions }) = receipt
    else {
        panic!("list_subscriptions must decode to the id-11 receipt, got {receipt:?}")
    };
    assert_eq!(subscriptions.len(), 1, "sub_a is listed");
    assert_eq!(subscriptions[0].name, "sub_a");
    assert_eq!(subscriptions[0].state, "resync_required");

    // `ReplicationStatus` carries a TYPED reply row
    // (`TypedReplyDto::SeedRepositoryStatusLive`) — it still succeeds and
    // echoes the row verbatim. The fixture has no `app` db, so the profile resolves no
    // stream and the row is the catalogue fallback variant.
    let mut b = Batch::new();
    b.id(3);
    b.op("rs", replication_status());
    let resp = shamir
        .execute_with_admin_options(
            Actor::System,
            "testdb",
            &b.try_build().unwrap(),
            AdminExecOptions {
                policy: shamir_query_types::batch::ExecPolicy::EMBEDDED,
                repo_admin_observer: None,
                cancel: None,
            },
        )
        .await
        .unwrap();
    let QueryRecord::TypedReply(dto) = &resp.results[&OpSlot(0)].records[0] else {
        panic!(
            "status must be a typed reply row, got {:?}",
            resp.results[&OpSlot(0)].records[0]
        )
    };
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = &**dto else {
        panic!("the typed reply is the status envelope, got {dto:?}")
    };
    let SeedSubscriptionLiveStatus { subscriptions } = envelope;
    assert_eq!(subscriptions.len(), 1);
    let SeedStatusRow::Catalogue(row) = &subscriptions[0] else {
        panic!(
            "expected a catalogue fallback row, got {:?}",
            subscriptions[0]
        )
    };
    assert_eq!(row.get("name").and_then(|v| v.as_str()), Some("sub_a"));
    assert_eq!(
        row.get("state").and_then(|v| v.as_str()),
        Some("resync_required")
    );

    // S5c-X PR8b (revised): the quarantine is a durable marker — ANY admin
    // action on the quarantined row is refused until a replacement seed is
    // installed: Resume, Pause and SetProfile all fail with the typed code.
    for (alias, action) in [
        ("alt_resume", alter_subscription("sub_a").resume()),
        ("alt_pause", alter_subscription("sub_a").pause()),
    ] {
        let mut b = Batch::new();
        b.id(4);
        b.try_op(alias, action).unwrap();
        let error = shamir
            .execute("testdb", &b.try_build().unwrap())
            .await
            .unwrap_err();
        assert_eq!(error.code(), Some("resync_required"), "{error}");
        assert_eq!(
            sub_field(&shamir, "sub_a", "state").await,
            Some("resync_required".into()),
            "refusal must not mutate the row"
        );
    }

    // S5c-X PR8b-2: dropping a quarantined subscription is REFUSED —
    // dropping is not evidence that its data became consistent; follow the
    // reseed runbook instead. Round 6, traced: `ensure_drop_allowed` returns
    // the typed quarantine error and the admin dispatch maps it to the
    // DEDICATED `replication_destination_quarantined` code — the read-path
    // `resync_required` above is only for reads and the Resume/Pause gate.
    // COUNTERFACTUAL: `resync_required` here is the stale round-5 oracle.
    let mut b = Batch::new();
    b.id(5);
    b.op(
        "drop",
        drop_subscription("sub_a")
            .hmac("dummy")
            .build()
            .expect("drop subscription builder"),
    );
    let error = shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap_err();
    assert_eq!(
        error.code(),
        Some("replication_destination_quarantined"),
        "{error}"
    );
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("resync_required".into()),
        "refused DROP must not mutate the row"
    );
}

/// S5c-X round 2: an ordinary drop of a quarantined subscription stays
/// refused, but `.confirm_quarantine()` releases the quarantine: the durable
/// drop removes the row and rolls back this subscription's own cache claims,
/// so ordinary reads of the previously covered destination succeed again.
/// Red on the old code: the op had no `confirm_quarantine` field and every
/// drop of a quarantined row was refused unconditionally.
#[tokio::test]
async fn confirmed_drop_releases_quarantine_and_restores_ordinary_reads() {
    let shamir = setup().await;

    // Concrete binding so the drop guard resolves real (db, repo) keys.
    let instance = shamir.get_db("testdb").unwrap();
    instance
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();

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
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("resync_required".into())
    );

    // The DEFAULT (unconfirmed) drop stays refused with the typed code.
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "drop",
        drop_subscription("sub_a")
            .hmac("dummy")
            .build()
            .expect("drop subscription builder"),
    );
    let error = shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap_err();
    assert_eq!(
        error.code(),
        Some("replication_destination_quarantined"),
        "unconfirmed drop must stay refused: {error}"
    );
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("resync_required".into()),
        "refused DROP must not mutate the row"
    );

    // While quarantined, the covered destination refuses ordinary reads.
    let outcome = shamir.read_changelog_bounded("testdb", "main", 0, 10).await;
    let refused = match outcome {
        Err(error) => error,
        Ok(_) => panic!("quarantined read must be refused before the confirmed drop"),
    };
    assert_eq!(refused.code(), Some("resync_required"), "{refused}");

    // The CONFIRMED drop succeeds and releases the quarantine.
    let mut b = Batch::new();
    b.id(3);
    b.op(
        "drop",
        drop_subscription("sub_a")
            .hmac("dummy")
            .confirm_quarantine()
            .build()
            .expect("confirmed drop subscription builder"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .expect("confirmed drop must succeed");
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        None,
        "the confirmed drop must have deleted the row"
    );

    // The previously covered destination accepts ordinary reads again: the
    // changelog is non-empty (Some) and returns no typed quarantine refusal.
    let log = shamir
        .read_changelog_bounded("testdb", "main", 0, 10)
        .await
        .expect("ordinary read must succeed after the confirmed release");
    assert!(
        log.is_some(),
        "the changelog read must return actual data after release"
    );
}

/// `mark_subscription_resync_required` on a subscription name that does not
/// exist is a no-op (does not error) — the subscription may have been
/// dropped concurrently by an admin command racing with gap detection.
#[tokio::test]
async fn mark_resync_required_on_missing_subscription_is_a_noop() {
    let shamir = setup().await;
    shamir
        .mark_subscription_resync_required("does_not_exist", 100, 42)
        .await
        .expect("missing subscription must not error the caller");
}

/// S5c-X PR8b-2 binding contract: after a VALID durable binding exists and
/// the subscription is marked `resync_required`, deleting the replication
/// profile must not unblock anything — the bound destination stays refused
/// with the typed `resync_required` code while an unrelated populated repo
/// still returns its actual data. Coverage comes from the row's durable
/// binding, never from profile resolution.
#[tokio::test]
async fn resync_marking_keeps_bound_destinations_blocked_without_profile() {
    let shamir = setup().await;

    // testdb/main (the bound destination) + testdb/side (unrelated,
    // populated): both must exist with a `users` table.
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

    // Valid durable binding via the builder: profile_a is CONCRETE.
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
        .expect("marking must succeed: the row's binding is valid");

    // Persisted state + durable marker were written.
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("resync_required".into())
    );
    let table = shamir.system_store().subscriptions_table().await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let refs = crate::types::common::new_map();
    let ctx = crate::query::filter::FilterContext::new(interner, &refs);
    let row = table
        .read(
            &crate::query::read::ReadQuery::new("subscriptions").filter(dict_scope::eq_filter(
                interner,
                "name",
                crate::query::filter::FilterValue::String("sub_a".to_string()),
            )),
            &ctx,
        )
        .await
        .unwrap()
        .records
        .remove(0)
        .as_value()
        .into_owned();
    assert_eq!(row.get("quarantined"), Some(&QueryValue::Bool(true)));
    assert!(row.get("binding_version").is_some(), "row must be bound");

    // DELETE the profile: the binding, not the profile, is the authority.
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

    // The bound destination is STILL refused with the typed code.
    let outcome = shamir.read_changelog_bounded("testdb", "main", 0, 10).await;
    let error = match outcome {
        Err(error) => error,
        Ok(_) => panic!("bound destination must stay quarantined after the profile is deleted"),
    };
    assert_eq!(
        error.code(),
        Some("resync_required"),
        "read of testdb/main must be refused with the typed quarantine code"
    );

    // An unrelated populated repo still returns its actual data.
    let mut b = Batch::new();
    b.id(3);
    let rs = field_scope(&shamir, "testdb", "side", &["name", "age"]).await;
    b.scopes([rs.scope.clone()]);
    b.try_insert(
        "ins",
        shamir_query_builder::write::Insert::with_repo("side", "users")
            .row(doc! { "name" => "Bob", "age" => 7 }),
        &*rs.resolver,
    )
    .expect("fixture insert build");
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let mut b = Batch::new();
    b.id(4);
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
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

    // status/list show the quarantined state: the list receipt is decoded
    // pinned separately below; the status-only batch runs under the
    // NUMERIC codec and echoes the quarantined state verbatim.
    let mut b = Batch::new();
    b.id(5);
    b.op("rs", replication_status());
    let resp = shamir
        .execute_with_admin_options(
            Actor::System,
            "testdb",
            &b.try_build().unwrap(),
            AdminExecOptions {
                policy: shamir_query_types::batch::ExecPolicy::EMBEDDED,
                repo_admin_observer: None,
                cancel: None,
            },
        )
        .await
        .unwrap();
    // ls: the typed id-11 receipt echoes the quarantined state verbatim.
    let receipt = list_reply_typed(&shamir, 6, list_subscriptions()).await;
    let TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt { subscriptions }) = receipt
    else {
        panic!("list_subscriptions must decode to the id-11 receipt, got {receipt:?}")
    };
    assert_eq!(subscriptions.len(), 1, "sub_a is listed");
    assert_eq!(subscriptions[0].name, "sub_a");
    assert_eq!(
        subscriptions[0].quarantined,
        Some(Some(true)),
        "the receipt echoes the quarantined flag"
    );
    assert_eq!(
        subscriptions[0].state,
        sub_field(&shamir, "sub_a", "state").await.unwrap(),
        "the receipt echoes the persisted state verbatim"
    );
    // rs: the typed envelope still echoes the quarantined state verbatim.
    let QueryRecord::TypedReply(dto) = &resp.results[&OpSlot(0)].records[0] else {
        panic!(
            "status must be a typed reply row, got {:?}",
            resp.results[&OpSlot(0)].records[0]
        )
    };
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = &**dto else {
        panic!("the typed reply is the status envelope, got {dto:?}")
    };
    assert_eq!(envelope.subscriptions.len(), 1);
    let SeedStatusRow::Catalogue(row) = &envelope.subscriptions[0] else {
        panic!(
            "the deleted profile resolves no stream, so the status row is the catalogue fallback, got {:?}",
            envelope.subscriptions[0]
        )
    };
    assert_eq!(row.get("name").and_then(|v| v.as_str()), Some("sub_a"));
    assert_eq!(
        row.get("state").and_then(|v| v.as_str()),
        Some("resync_required")
    );
}

/// No-stealing: sub_a and sub_b share testdb/main, both quarantined
/// independently. sub_a's confirmed drop deletes only its own row; the
/// shared destination stays quarantined under sub_b's own claim, and only
/// sub_b's confirmed drop (last owner) releases it. Red on the old code:
/// the confirmed path returned the row's destinations unfiltered, so the
/// shared repo would have been abandoned out from under sub_b.
#[tokio::test]
async fn confirmed_drop_does_not_steal_a_destination_still_bound_by_another_subscription() {
    let shamir = setup().await;
    let instance = shamir.get_db("testdb").unwrap();
    instance
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(crate::engine::table::TableConfig::new("users")),
        )
        .await
        .unwrap();

    // Two subscriptions, SAME destination testdb/main (distinct profiles:
    // the admission rule requires exactly one stream per profile).
    for (sub, profile) in [("sub_a", "profile_a"), ("sub_b", "profile_b")] {
        let mut b = Batch::new();
        b.id(1);
        b.op(
            "crp",
            replication_profile(profile).stream(
                repl_scope("testdb").repo("main").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
        );
        b.op("cs", subscription(sub, "tcp://leader:9000", "pub", profile));
        shamir
            .execute("testdb", &b.try_build().unwrap())
            .await
            .unwrap();
    }

    shamir
        .mark_subscription_resync_required("sub_a", 100, 42)
        .await
        .unwrap();
    // sub_b is quarantined SEPARATELY: its own claim must survive sub_a's
    // confirmed drop untouched.
    shamir
        .mark_subscription_resync_required("sub_b", 200, 43)
        .await
        .unwrap();
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "drop",
        drop_subscription("sub_a")
            .hmac("dummy")
            .confirm_quarantine()
            .build()
            .expect("confirmed drop subscription builder"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .expect("confirmed drop of sub_a must succeed");
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        None,
        "sub_a's own row must be deleted"
    );
    assert_eq!(
        sub_field(&shamir, "sub_b", "state").await,
        Some("resync_required".into()),
        "sub_b's own quarantine must be untouched"
    );

    // The shared destination stays quarantined under sub_b's own claim.
    let shared = shamir.read_changelog_bounded("testdb", "main", 0, 10).await;
    let refused = match shared {
        Err(error) => error,
        Ok(_) => panic!("the shared destination must stay quarantined for sub_b"),
    };
    assert_eq!(refused.code(), Some("resync_required"), "{refused}");

    // Last owner drops: sub_b's confirmed drop releases the destination and
    // ordinary reads succeed again.
    let mut b = Batch::new();
    b.id(3);
    b.op(
        "drop",
        drop_subscription("sub_b")
            .hmac("dummy")
            .confirm_quarantine()
            .build()
            .expect("confirmed drop subscription builder"),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .expect("confirmed drop of sub_b must succeed");
    let released = shamir
        .read_changelog_bounded("testdb", "main", 0, 10)
        .await
        .expect("the destination must serve again after the last owner drops");
    assert!(
        released.is_some(),
        "the changelog read must return data after the last owner drops"
    );
}
