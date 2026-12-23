//! Retention against a replica's first load (task #2199), on a real
//! disk-backed repository through the real `enforce_retention` path: without a
//! hold the gap passes a version that was seed-exportable moments earlier; with
//! one it stops there, until the hold keeps more than its byte limit.

#[cfg(feature = "fjall")]
use shamir_query_types::{ReplicationServe, RetentionOverflow, WalCommitTier};
#[cfg(feature = "fjall")]
use shamir_tx::changefeed::cold::events_in_range;

#[cfg(feature = "fjall")]
use crate::repo::{BoxRepoFactory, DurabilityPolicy, RepoInstance, SeedHold};
#[cfg(feature = "fjall")]
use crate::table::TableConfig;
#[cfg(feature = "fjall")]
use crate::tx::clean_horizon::retention::{enforce_retention, RetentionAction};

#[cfg(feature = "fjall")]
async fn seed(repo: &RepoInstance, count: usize) {
    let table = repo.get_table("t").await.unwrap();
    for index in 0..count {
        let (mut tx, _guard) = repo
            .begin_tx(crate::tx::IsolationLevel::Snapshot)
            .await
            .unwrap();
        table
            .insert_tx(
                &shamir_types::types::value::InnerValue::Str(format!(
                    "row-{index}-{}",
                    "x".repeat(512)
                )),
                Some(&mut tx),
            )
            .await
            .unwrap();
        repo.commit_tx(tx).await.unwrap();
    }
}

/// 80 settled versions (the exportable state), as the disk retention fixtures
/// build them: replay the retained WAL into history and publish the watermark.
#[cfg(feature = "fjall")]
async fn exportable_repo(name: &str, path: &std::path::Path, cap: u64) -> RepoInstance {
    let repo = RepoInstance::from_factory_with_test_segment_bytes(
        name.into(),
        BoxRepoFactory::fjall_raw(path.to_path_buf()),
        vec![TableConfig::new("t")],
        DurabilityPolicy::new(
            WalCommitTier::Buffered,
            cap,
            RetentionOverflow::DeclareGap,
            ReplicationServe::Durable,
        ),
        256,
    )
    .await
    .unwrap();
    seed(&repo, 80).await;
    let entries = repo.repo_wal().await.unwrap().recover().await.unwrap();
    for entry in entries {
        crate::tx::replay_v2_entry(&entry, &repo.core)
            .await
            .unwrap();
    }
    repo.repo_interner().await.unwrap().persist().await.unwrap();
    let watermark = repo.tx_gate().await.unwrap().completion().watermark();
    repo.tx_gate().await.unwrap().mark_durable(watermark);
    repo.flush_all_history().await.unwrap();
    assert_eq!(repo.current_commit_version().await.unwrap(), 80);
    assert_eq!(repo.certified_gap_interval().await.unwrap(), None);
    repo
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn retention_certifies_a_gap_through_a_previously_settled_seed_bookmark() {
    let temp = tempfile::TempDir::new().unwrap();
    let repo = exportable_repo("seed_bookmark", &temp.path().join("seed_bookmark"), 512).await;

    seed(&repo, 40).await;
    enforce_retention(&repo.core, u64::MAX).await.unwrap();

    let (first, through) = repo.certified_gap_interval().await.unwrap().unwrap();
    assert!(through > 80, "gap {first}..{through}");
    // The journal rows themselves stay: only the certificate forbids them.
    let store = repo.changelog_store_for_test().await.unwrap();
    let events = events_in_range(store.as_ref(), 80, 120, 64).await.unwrap();
    assert_eq!(events.len(), 40);
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn a_live_seed_hold_keeps_the_gap_at_the_bookmark_without_refusing_writes() {
    let temp = tempfile::TempDir::new().unwrap();
    // The 40 held rows are over the cap and under its byte limit for a hold.
    let repo = exportable_repo("seed_held", &temp.path().join("seed_held"), 12 * 1024).await;
    let info = repo.tx_info_store().await.unwrap();
    SeedHold::new("seed", 81, 3600, SeedHold::now_ms())
        .save(&info)
        .await
        .unwrap();

    seed(&repo, 40).await;
    assert_eq!(
        enforce_retention(&repo.core, u64::MAX).await.unwrap(),
        RetentionAction::Held
    );

    let (_, through) = repo.certified_gap_interval().await.unwrap().unwrap();
    assert_eq!(through, 80);
    assert!(!repo.wal_retention_refuse_writes());
    let store = repo.changelog_store_for_test().await.unwrap();
    let events = events_in_range(store.as_ref(), 80, 120, 64).await.unwrap();
    assert_eq!(events.len(), 40);
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn an_expired_seed_hold_no_longer_limits_retention() {
    let temp = tempfile::TempDir::new().unwrap();
    let repo = exportable_repo("seed_expired", &temp.path().join("seed_expired"), 512).await;
    let info = repo.tx_info_store().await.unwrap();
    SeedHold::new("seed", 81, 1, 0).save(&info).await.unwrap();

    seed(&repo, 40).await;
    enforce_retention(&repo.core, u64::MAX).await.unwrap();

    let (_, through) = repo.certified_gap_interval().await.unwrap().unwrap();
    assert!(through > 80);
    assert!(SeedHold::list(&info).await.unwrap().is_empty());
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn a_hold_over_its_byte_limit_no_longer_limits_retention() {
    let temp = tempfile::TempDir::new().unwrap();
    let repo = exportable_repo("seed_over", &temp.path().join("seed_over"), 512).await;
    let info = repo.tx_info_store().await.unwrap();
    SeedHold::new("seed", 81, 3600, SeedHold::now_ms())
        .save(&info)
        .await
        .unwrap();

    seed(&repo, 40).await;
    enforce_retention(&repo.core, u64::MAX).await.unwrap();

    let (_, through) = repo.certified_gap_interval().await.unwrap().unwrap();
    assert!(through > 80);
    assert!(SeedHold::list(&info).await.unwrap().is_empty());
    let gate = repo.core.durability_handle().wal_retention_gate();
    assert_eq!(gate.holds_given_up_total(), 1);
}
