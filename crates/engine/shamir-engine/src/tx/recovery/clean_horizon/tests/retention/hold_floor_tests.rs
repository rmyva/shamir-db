//! Current-behavior scope: a real disk-backed source can certify a retention
//! gap PAST a version that was settled and seed-exportable moments earlier.
//!
//! This is the source-side precondition of the delayed seed-resume defect
//! (task #2199): once retention certifies `gap_through > seed bookmark`, the
//! follower-side Hello validation (`validate_seed_hello`) refuses the resumed
//! subscription with `HorizonAboveBookmark`. This file does NOT test a fix —
//! no source-side hold exists — it pins the current behavior with the real
//! retention path (`enforce_retention`) on a real Fjall repository.
//!
//! Note: the file name predates the correction round; the removed
//! truncation-pin hold implementation is gone, and only this scoped
//! current-behavior test remains.

#[cfg(feature = "fjall")]
use shamir_query_types::{ReplicationServe, RetentionOverflow, WalCommitTier};
#[cfg(feature = "fjall")]
use shamir_storage::error::DbResult;
#[cfg(feature = "fjall")]
use shamir_tx::changefeed::cold::events_in_range;

#[cfg(feature = "fjall")]
use crate::repo::{BoxRepoFactory, DurabilityPolicy, RepoInstance};
#[cfg(feature = "fjall")]
use crate::table::TableConfig;
#[cfg(feature = "fjall")]
use crate::tx::clean_horizon::retention::enforce_retention;

#[cfg(feature = "fjall")]
fn policy(cap: u64, action: RetentionOverflow) -> DurabilityPolicy {
    DurabilityPolicy::new(
        WalCommitTier::Buffered,
        cap,
        action,
        ReplicationServe::Durable,
    )
}

#[cfg(feature = "fjall")]
async fn open_disk(
    name: &str,
    path: &std::path::Path,
    mode: RetentionOverflow,
) -> DbResult<RepoInstance> {
    RepoInstance::from_factory_with_test_segment_bytes(
        name.into(),
        BoxRepoFactory::fjall_raw(path.to_path_buf()),
        vec![TableConfig::new("t")],
        policy(512, mode),
        256,
    )
    .await
}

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

/// Replays the retained WAL into the settled history and publishes the
/// durable watermark, exactly as the disk retention fixtures do.
#[cfg(feature = "fjall")]
async fn settle_committed_history(repo: &RepoInstance) {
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
}

/// Disk-backed (fjall_raw) — requires the `fjall` feature.
///
/// Current behavior, not a fix: after the horizon is settled at the seed
/// bookmark, ordinary commit growth plus one retention pass certifies a gap
/// strictly THROUGH the bookmark, and the journal above the bookmark stays
/// contiguous. A seed exported at `bookmark` before this pass therefore
/// faces a source whose certified gap covers every version the follower
/// still needs below the new commit frontier — the exact state in which the
/// delayed resume after export/install is refused with
/// `HorizonAboveBookmark`.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn retention_certifies_a_gap_through_a_previously_settled_seed_bookmark() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("seed_bookmark");
    let repo = open_disk("seed_bookmark", &path, RetentionOverflow::DeclareGap)
        .await
        .unwrap();
    seed(&repo, 80).await;
    settle_committed_history(&repo).await;
    let bookmark = repo.current_commit_version().await.unwrap();
    assert_eq!(bookmark, 80);
    // Nothing certified yet: version 80 is a valid seed export horizon.
    assert_eq!(repo.certified_gap_interval().await.unwrap(), None);

    seed(&repo, 40).await;
    enforce_retention(&repo.core, u64::MAX).await.unwrap();

    let (first, through) = repo.certified_gap_interval().await.unwrap().unwrap();
    assert!(
        through > bookmark,
        "current behavior: retention must certify the gap through {bookmark} \
         (got gap {first}..{through}); this is the source-side state that \
         makes a delayed seed resume fail",
    );
    // The journal above the bookmark is intact; the follower's needed range
    // is rejected for resume because it lies INSIDE the certified gap
    // (between `first` and `through`), even though the journal rows remain
    // readable (not above it).
    let store = repo.changelog_store_for_test().await.unwrap();
    let events = events_in_range(store.as_ref(), bookmark, 120, 64)
        .await
        .unwrap();
    assert_eq!(events.len(), 40);
}
