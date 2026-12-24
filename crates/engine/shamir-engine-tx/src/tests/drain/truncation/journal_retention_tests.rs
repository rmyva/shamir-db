//! The changefeed journal is cut by age and size, and a cut read says so.

use std::sync::Arc;
#[cfg(feature = "fjall")]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::changefeed::version_key;
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

#[cfg(feature = "fjall")]
use crate::repo::BoxRepoFactory;
use crate::repo::{BoxRepo, DurabilityPolicy, RepoInstance, SeedFollower, SeedHold};
use crate::table::TableConfig;
use crate::tx::drain::sweep::journal_retention::JournalRetention;

const DAY_NS: u64 = 24 * 60 * 60 * 1_000_000_000;

fn now_ns() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_nanos()).unwrap()
}

fn backing() -> BoxRepo {
    BoxRepo::InMemory(Arc::new(InMemoryRepo::new()))
}

async fn repo_with_events(backing: &BoxRepo, count: i64) -> RepoInstance {
    let repo = RepoInstance::new("journal".into(), backing.clone(), Vec::new());
    // The tests drive the cut themselves; the background one would race them.
    repo.disable_background_drainer_for_test();
    repo.add_table_for_test(TableConfig::new("t"));
    write(&repo, count).await;
    repo
}

async fn write(repo: &RepoInstance, count: i64) {
    let table = repo.get_table("t").await.unwrap();
    for value in 0..count {
        let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        table
            .insert_tx(&InnerValue::Int(value), Some(&mut tx))
            .await
            .unwrap();
        repo.commit_tx(tx).await.unwrap();
    }
    repo.drainer().drain_all(&repo.core).await.unwrap();
}

/// Versions a read from the start returns, and its gap.
async fn read(repo: &RepoInstance, from: u64) -> (Vec<u64>, Option<u64>) {
    let page = repo.read_changelog_from(from, 100).await.unwrap();
    let versions = page.events.iter().map(|e| e.commit_version).collect();
    (versions, page.gap_at)
}

async fn run(repo: &RepoInstance, now_ns: u64) {
    let mut retention = JournalRetention::without_age_grace();
    while retention.run_slice(&repo.core, now_ns).await {}
}

/// `(version key, stored bytes)` of the rows still on disk.
async fn stored(repo: &RepoInstance) -> Vec<(u64, usize)> {
    let handle = repo.core.changefeed().await.unwrap();
    let rows = handle.store.rows_from(version_key(0), 100).await.unwrap();
    rows.iter()
        .map(|(key, value)| {
            let version = u64::from_be_bytes(key.as_ref().try_into().unwrap());
            (version, key.len() + value.len())
        })
        .collect()
}

#[tokio::test]
async fn events_past_the_age_limit_are_cut() {
    let repo = repo_with_events(&backing(), 4).await;
    let (versions, gap) = read(&repo, 1).await;
    assert_eq!((versions.len(), gap), (4, None));

    run(&repo, now_ns() + 6 * DAY_NS).await;
    assert_eq!(read(&repo, 1).await, (versions.clone(), None));

    run(&repo, now_ns() + 8 * DAY_NS).await;
    assert_eq!(read(&repo, 1).await, (Vec::new(), Some(1)));
    assert_eq!(stored(&repo).await, Vec::new());
    // A consumer that had read everything has no gap.
    assert_eq!(read(&repo, versions[3] + 1).await, (Vec::new(), None));
}

#[tokio::test]
async fn the_oldest_events_past_the_size_limit_are_cut() {
    let repo = repo_with_events(&backing(), 5).await;
    let rows = stored(&repo).await;
    assert_eq!(rows.len(), 5);
    let two_newest = (rows[3].1 + rows[4].1) as u64;
    repo.set_durability(
        DurabilityPolicy::default().with_changelog_retention(7 * 24 * 60 * 60, two_newest),
    )
    .unwrap();

    run(&repo, now_ns()).await;
    assert_eq!(stored(&repo).await, rows[3..].to_vec());
    let (versions, gap) = read(&repo, rows[0].0).await;
    assert_eq!(versions, vec![rows[3].0, rows[4].0]);
    assert_eq!(gap, Some(rows[0].0));
    assert_eq!(read(&repo, rows[2].0 + 1).await.1, None);
    assert_eq!(repo.journal_cut_horizon().await.unwrap(), rows[2].0);
}

#[tokio::test]
async fn a_restart_between_the_cut_and_the_deletion_repeats_the_deletion() {
    let backing = backing();
    let repo = repo_with_events(&backing, 4).await;
    let rows = stored(&repo).await;
    let cut = rows[1].0;
    repo.core
        .changefeed()
        .await
        .unwrap()
        .feed
        .record_cut(cut)
        .await
        .unwrap();
    assert_eq!(stored(&repo).await.len(), 4, "nothing is deleted yet");
    assert_eq!(read(&repo, 1).await.1, Some(1));
    repo.stop_journal_writer_for_test().await.unwrap();
    drop(repo);

    let repo = RepoInstance::new("journal".into(), backing, Vec::new());
    assert_eq!(repo.journal_cut_horizon().await.unwrap(), cut);
    run(&repo, now_ns()).await;
    assert_eq!(stored(&repo).await, rows[2..].to_vec());
}

#[tokio::test]
async fn a_hold_stops_the_age_limit_and_loses_to_the_size_limit() {
    let repo = repo_with_events(&backing(), 4).await;
    let rows = stored(&repo).await;
    let info = repo.tx_info_store().await.unwrap();
    SeedHold::new("export", rows[2].0, 3600, SeedHold::now_ms())
        .save(&info)
        .await
        .unwrap();

    run(&repo, now_ns() + 8 * DAY_NS).await;
    assert_eq!(stored(&repo).await, rows[2..].to_vec());
    assert_eq!(repo.journal_holds().await.unwrap().len(), 1);

    repo.set_durability(DurabilityPolicy::default().with_changelog_retention(1, 1))
        .unwrap();
    run(&repo, now_ns()).await;
    assert_eq!(stored(&repo).await, Vec::new());
    assert_eq!(repo.journal_holds().await.unwrap(), Vec::new());
    assert_eq!(read(&repo, rows[2].0).await.1, Some(rows[2].0));
}

#[tokio::test]
async fn a_live_replica_stops_the_age_limit() {
    let repo = repo_with_events(&backing(), 4).await;
    let rows = stored(&repo).await;
    repo.core
        .durability_handle()
        .live_replicas
        .record("replica", rows[1].0);

    run(&repo, now_ns() + 8 * DAY_NS).await;
    assert_eq!(stored(&repo).await, rows[1..].to_vec());
    assert_eq!(read(&repo, rows[1].0).await.1, None);
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn a_reopened_repository_cuts_its_journal_without_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let open = |policy| {
        RepoInstance::from_factory_with_durability(
            "journal".into(),
            BoxRepoFactory::fjall_raw(path.clone()),
            vec![TableConfig::new("t")],
            policy,
        )
    };
    let repo = open(DurabilityPolicy::default()).await.unwrap();
    write(&repo, 3).await;
    assert_eq!(read(&repo, 1).await.0.len(), 3);
    repo.stop_journal_writer_for_test().await.unwrap();
    repo.close_for_reopen().await;

    // One byte: the size limit cuts everything, with no age grace.
    let policy = DurabilityPolicy::default().with_changelog_retention(7 * 24 * 60 * 60, 1);
    let repo = open(policy).await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while repo.journal_cut_horizon().await.unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the journal of an idle reopened repository is cut");
}

/// The pull itself is what holds the journal for a replica.
#[tokio::test]
async fn a_replica_that_pulls_holds_the_journal() {
    let repo = repo_with_events(&backing(), 4).await;
    let rows = stored(&repo).await;
    let follower = SeedFollower {
        user_id: [1; 16],
        user: "replicator".to_owned(),
        follower_id: "ab".to_owned(),
        node_id: String::new(),
    };
    repo.track_journal_hold(&follower, None, rows[1].0)
        .await
        .unwrap();

    run(&repo, now_ns() + 8 * DAY_NS).await;
    let kept = stored(&repo).await;
    assert!(
        kept.ends_with(&rows[1..]),
        "rows from the pulled version on must stay: {kept:?}"
    );
}
