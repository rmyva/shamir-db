use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{Repo, Store};

use crate::seed::follower::SeedFollower;
use crate::seed::hold::SeedHold;
use crate::seed::pull::HoldPull;

/// A manifest digest, as an export names its hold.
const DIGEST: &str = "abababababababababababababababababababababababababababababababab";

const FROM_ZERO_MS: u64 = SeedHold::DEFAULT_HOURS as u64 * 3600 * 1000;

async fn store() -> Arc<dyn Store> {
    InMemoryRepo::new().store_get("__tx__").await.unwrap()
}

fn follower(account: u8, id: &str) -> SeedFollower {
    SeedFollower {
        user_id: [account; 16],
        user: format!("replicator-{account}"),
        follower_id: id.to_owned(),
        node_id: String::new(),
    }
}

async fn export_hold(store: &Arc<dyn Store>, floor: u64, ttl_secs: u64) -> SeedHold {
    let hold = SeedHold::new(DIGEST, floor, ttl_secs, 0);
    hold.save(store).await.unwrap();
    hold
}

async fn pull(
    store: &Arc<dyn Store>,
    follower: &SeedFollower,
    seed_digest: Option<&str>,
    from_version: u64,
    head: u64,
    now_ms: u64,
) {
    let pull = HoldPull {
        follower,
        seed_digest,
        from_version,
        head,
        gap_through: None,
        now_ms,
    };
    SeedHold::track(store, &pull).await.unwrap();
}

async fn own(store: &Arc<dyn Store>, follower: &SeedFollower) -> Option<SeedHold> {
    SeedHold::load(store, &follower.hold_id()).await.unwrap()
}

#[tokio::test]
async fn lowest_live_floor_wins_and_expired_holds_are_removed() {
    let store = store().await;
    assert_eq!(SeedHold::live_floor(&store, 0).await.unwrap(), None);
    SeedHold::new("late", 40, 100, 0)
        .save(&store)
        .await
        .unwrap();
    SeedHold::new("early", 10, 1, 0).save(&store).await.unwrap();

    assert_eq!(SeedHold::live_floor(&store, 500).await.unwrap(), Some(10));
    assert_eq!(SeedHold::live_floor(&store, 1_000).await.unwrap(), Some(40));
    assert_eq!(SeedHold::load(&store, "early").await.unwrap(), None);
    assert_eq!(SeedHold::live_floor(&store, 100_000).await.unwrap(), None);
    assert!(SeedHold::list(&store).await.unwrap().is_empty());
}

#[tokio::test]
async fn each_follower_of_one_export_has_its_own_hold() {
    let store = store().await;
    let export = export_hold(&store, 11, 160).await;
    let (first, second) = (follower(1, "f1"), follower(1, "f2"));
    pull(&store, &first, Some(DIGEST), 11, 20, 1_000).await;
    pull(&store, &second, Some(DIGEST), 11, 20, 1_000).await;
    assert_eq!(own(&store, &first).await.unwrap().floor, 11);

    // The first catches up: only its own hold goes.
    pull(&store, &first, Some(DIGEST), 21, 20, 2_000).await;
    assert_eq!(own(&store, &first).await, None);
    assert_eq!(own(&store, &second).await.unwrap().floor, 11);
    assert_eq!(SeedHold::load(&store, DIGEST).await.unwrap(), Some(export));
    assert_eq!(SeedHold::live_floor(&store, 3_000).await.unwrap(), Some(11));

    // Past the export's position a lagging follower takes no new hold.
    pull(&store, &first, Some(DIGEST), 15, 20, 3_000).await;
    assert_eq!(own(&store, &first).await, None);
}

#[tokio::test]
async fn another_account_can_neither_release_nor_extend_a_hold() {
    let store = store().await;
    let export = export_hold(&store, 11, 160).await;
    let owner = follower(1, "f1");
    pull(&store, &owner, Some(DIGEST), 11, 20, 1_000).await;
    let held = own(&store, &owner).await.unwrap();

    // Same follower id and digest, another account.
    let intruder = follower(2, "f1");
    pull(&store, &intruder, Some(DIGEST), 99, 20, 100_000).await;
    pull(&store, &intruder, Some(DIGEST), 11, 20, 100_000).await;
    pull(&store, &intruder, Some(DIGEST), 99, 20, 100_000).await;

    assert_eq!(own(&store, &owner).await, Some(held));
    assert_eq!(SeedHold::load(&store, DIGEST).await.unwrap(), Some(export));
}

#[tokio::test]
async fn only_an_advancing_position_extends_the_hold() {
    let store = store().await;
    export_hold(&store, 11, 160).await;
    let replica = follower(1, "f1");
    pull(&store, &replica, Some(DIGEST), 11, 50, 1_000).await;
    assert_eq!(own(&store, &replica).await.unwrap().expires_at_ms, 161_000);

    pull(&store, &replica, Some(DIGEST), 11, 50, 100_000).await;
    assert_eq!(own(&store, &replica).await.unwrap().expires_at_ms, 161_000);

    pull(&store, &replica, Some(DIGEST), 21, 50, 100_000).await;
    let advanced = own(&store, &replica).await.unwrap();
    assert_eq!((advanced.floor, advanced.expires_at_ms), (21, 260_000));

    pull(&store, &replica, Some(DIGEST), 21, 50, 200_000).await;
    assert_eq!(own(&store, &replica).await, Some(advanced));

    // Alive and stuck: the hold ends at its expiry and stays ended.
    for now_ms in [260_000, 300_000, 400_000, 500_000] {
        pull(&store, &replica, Some(DIGEST), 21, 50, now_ms).await;
        assert!(own(&store, &replica).await.unwrap().ended, "at {now_ms}");
        assert_eq!(SeedHold::live_floor(&store, now_ms).await.unwrap(), None);
    }
}

#[tokio::test]
async fn a_stuck_follower_from_version_0_does_not_take_a_second_hold() {
    let store = store().await;
    let replica = follower(1, "f1");
    pull(&store, &replica, None, 1, 50, 0).await;
    for now_ms in [FROM_ZERO_MS, FROM_ZERO_MS + 1, FROM_ZERO_MS * 3 / 2] {
        pull(&store, &replica, None, 1, 50, now_ms).await;
        assert!(own(&store, &replica).await.unwrap().ended, "at {now_ms}");
        assert_eq!(SeedHold::live_floor(&store, now_ms).await.unwrap(), None);
    }
}

#[tokio::test]
async fn a_follower_from_version_0_gets_a_hold_with_its_first_pull() {
    let store = store().await;
    let replica = follower(1, "f1");
    pull(&store, &replica, None, 1, 50, 0).await;
    let held = own(&store, &replica).await.unwrap();
    assert_eq!(
        (held.floor, held.expires_at_ms, held.follower),
        (1, FROM_ZERO_MS, Some(replica.clone()))
    );
    pull(&store, &replica, None, 51, 50, 1_000).await;
    assert_eq!(own(&store, &replica).await, None);

    // Neither a pull that names no follower, nor a follower already under way,
    // nor one at the head of an empty source, nor one whose history is already
    // certified gone.
    pull(&store, &follower(1, ""), None, 1, 50, 0).await;
    pull(&store, &follower(1, "midway"), None, 30, 50, 0).await;
    pull(&store, &follower(1, "empty"), None, 1, 0, 0).await;
    let gapped = follower(1, "gapped");
    let request = HoldPull {
        follower: &gapped,
        seed_digest: None,
        from_version: 1,
        head: 50,
        gap_through: Some(40),
        now_ms: 0,
    };
    SeedHold::track(&store, &request).await.unwrap();
    assert!(SeedHold::list(&store).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_hold_that_keeps_more_than_the_limit_is_given_up() {
    let store = store().await;
    export_hold(&store, 5, 160).await;
    let (behind, ahead) = (follower(1, "behind"), follower(1, "ahead"));
    for (replica, floor) in [(&behind, 10), (&ahead, 40)] {
        pull(&store, replica, None, 1, 50, 0).await;
        pull(&store, replica, None, floor, 50, 0).await;
    }

    let (floor, given_up) = SeedHold::floor_within(&store, 1_000, 700, |floor| (100 - floor) * 10)
        .await
        .unwrap();

    assert_eq!((floor, given_up), (Some(40), 2));
    assert_eq!(SeedHold::load(&store, DIGEST).await.unwrap(), None);
    assert!(own(&store, &behind).await.unwrap().ended);
    pull(&store, &behind, None, 11, 50, 2_000).await;
    assert!(own(&store, &behind).await.unwrap().ended);
    assert!(!own(&store, &ahead).await.unwrap().ended);
}

/// Fill the repository with follower holds, each account up to its bound.
async fn fill_with_followers(store: &Arc<dyn Store>) {
    for index in 0..SeedHold::MAX_PER_REPO {
        let account = u8::try_from(index / SeedHold::MAX_PER_ACCOUNT).unwrap() + 1;
        let replica = follower(account, &format!("f{index}"));
        pull(store, &replica, None, 1, 50, 0).await;
    }
}

#[tokio::test]
async fn the_number_of_holds_is_bounded() {
    let store = store().await;
    fill_with_followers(&store).await;
    let extra = follower(200, "extra");
    pull(&store, &extra, None, 1, 50, 0).await;
    assert_eq!(own(&store, &extra).await, None);
    assert_eq!(
        SeedHold::sweep(&store, 0).await.unwrap().len(),
        SeedHold::MAX_PER_REPO
    );
}

#[tokio::test]
async fn one_account_cannot_take_the_holds_of_the_others() {
    let store = store().await;
    for index in 0..=SeedHold::MAX_PER_ACCOUNT {
        pull(&store, &follower(1, &format!("f{index}")), None, 1, 50, 0).await;
    }
    assert_eq!(
        SeedHold::sweep(&store, 0).await.unwrap().len(),
        SeedHold::MAX_PER_ACCOUNT
    );
    let other = follower(2, "f0");
    pull(&store, &other, None, 1, 50, 0).await;
    assert!(own(&store, &other).await.is_some());
}

#[tokio::test]
async fn follower_holds_do_not_count_against_an_export() {
    let store = store().await;
    fill_with_followers(&store).await;
    assert!(SeedHold::room_for_export(&store, 0).await.unwrap());
    for index in 0..SeedHold::MAX_PER_REPO {
        SeedHold::new(format!("export-{index}"), 1, 160, 0)
            .save(&store)
            .await
            .unwrap();
    }
    assert!(!SeedHold::room_for_export(&store, 0).await.unwrap());
}

#[tokio::test]
async fn a_seeded_pull_that_names_no_follower_takes_no_hold() {
    let store = store().await;
    let export = export_hold(&store, 11, 160).await;
    pull(&store, &follower(1, ""), Some(DIGEST), 11, 20, 1_000).await;
    assert_eq!(SeedHold::list(&store).await.unwrap(), [export]);
}

#[tokio::test]
async fn a_cancelled_hold_is_not_taken_again() {
    let store = store().await;
    let replica = follower(1, "f1");
    pull(&store, &replica, None, 1, 50, 0).await;
    let id = replica.hold_id();

    let cancelled = SeedHold::cancel(&store, &id, 1_000).await.unwrap();
    assert_eq!(cancelled.map(|hold| hold.floor), Some(1));
    assert_eq!(SeedHold::cancel(&store, &id, 1_000).await.unwrap(), None);
    assert_eq!(
        SeedHold::cancel(&store, "unknown", 1_000).await.unwrap(),
        None
    );
    pull(&store, &replica, None, 2, 50, 2_000).await;
    assert!(SeedHold::sweep(&store, 2_000).await.unwrap().is_empty());
}
