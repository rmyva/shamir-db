//! Current reasons for starts deferred by an active lease or failed barrier.

use shamir_db::shamir_db::shamir_db::SeedCatalogueFlushFaultForTest;
use shamir_query_builder::ddl::{drop_subscription, subscription};

use super::lease_gate_tests::{
    bookmark, build_db, create_profile_and_subscription, leader_version, run_op, sub_generation,
    sub_row, sub_state, supervisor, wait_until_lease_gone, write_rows,
};

fn status_note(row: Option<shamir_db::types::value::QueryValue>) -> Option<String> {
    row.and_then(|row| {
        row.get("status_message")
            .and_then(|value| value.as_str())
            .map(String::from)
    })
}

#[tokio::test]
async fn failed_catalogue_barrier_persists_its_current_reason() {
    let leader = build_db().await;
    write_rows(&leader, 0, 2).await;
    let version = leader_version(&leader).await;
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let sup = supervisor(follower.clone(), leader.clone()).with_max_iterations(1);
    let fault = SeedCatalogueFlushFaultForTest::arm_fail_first(&follower, 1);

    sup.reconcile().await;
    assert!(!sup.is_running("sub_a"));
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active")
    );
    assert_eq!(fault.failures(), 1);
    assert_eq!(
        fault.attempts(),
        2,
        "barrier failure, then status-note flush"
    );
    let note = status_note(sub_row(&follower, "sub_a").await).expect("deferred reason");
    assert!(
        note.contains("start deferred: catalogue flush failed"),
        "{note}"
    );
    assert!(
        !note.contains("retry") && !note.contains("tried again"),
        "{note}"
    );
    assert_eq!(bookmark(&follower, "main").await, 0);
    wait_until_lease_gone(&follower, "sub_a").await;

    drop(fault);
    sup.reconcile().await;
    sup.wait_for_subscription("sub_a").await;
    assert!(bookmark(&follower, "main").await >= version);
    assert_eq!(status_note(sub_row(&follower, "sub_a").await), None);
}

#[tokio::test]
async fn valid_lease_refusal_persists_its_current_reason_then_clears_on_start() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    let version = leader_version(&leader).await;
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let sup_a = supervisor(follower.clone(), leader.clone());
    let sup_b = supervisor(follower.clone(), leader.clone()).with_max_iterations(1);

    sup_a.reconcile().await;
    assert!(sup_a.is_running("sub_a"));
    sup_b.reconcile().await;
    assert_eq!(sup_b.active_count(), 0);
    let note = status_note(sub_row(&follower, "sub_a").await).expect("lease refusal reason");
    assert!(
        note.contains("start deferred: valid subscription lease exists"),
        "{note}"
    );
    assert!(
        !note.contains("retry") && !note.contains("tried again"),
        "{note}"
    );
    assert!(
        sup_a.is_running("sub_a"),
        "refusal must not kill the live owner"
    );

    sup_a.stop_all().await;
    assert_eq!(
        follower
            .subscription_lease("sub_a")
            .map(|lease| lease.valid.load(std::sync::atomic::Ordering::Acquire)),
        Some(false)
    );
    sup_b.reconcile().await;
    sup_b.wait_for_subscription("sub_a").await;
    assert!(bookmark(&follower, "main").await >= version);
    assert_eq!(status_note(sub_row(&follower, "sub_a").await), None);
}

#[tokio::test]
async fn a_deferred_note_from_an_old_generation_cannot_replace_current_status() {
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let sup = supervisor(follower.clone(), build_db().await);
    let old_generation = sub_generation(&follower, "sub_a").await;
    let old_subscription = crate::replication::supervisor::Subscription {
        name: "sub_a".into(),
        upstream: "tcp://leader:9000".into(),
        publication: "pub_a".into(),
        profile: "prof_a".into(),
        state: "active".into(),
        binding_generation: old_generation,
        binding_destinations: vec![("app".into(), "main".into())],
    };

    run_op(
        &follower,
        drop_subscription("sub_a")
            .hmac("direct-db-test")
            .build()
            .expect("build subscription drop"),
    )
    .await;
    run_op(
        &follower,
        subscription("sub_a", "tcp://leader:9000", "pub_a", "prof_a"),
    )
    .await;
    assert!(sub_generation(&follower, "sub_a").await > old_generation);

    sup.note_start_for_test(&old_subscription, "start deferred: obsolete lease reason")
        .await;
    assert_eq!(status_note(sub_row(&follower, "sub_a").await), None);
}
