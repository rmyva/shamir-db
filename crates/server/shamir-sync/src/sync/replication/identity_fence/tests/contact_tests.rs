//! First Hello pins identity before Pull; ephemeral backends recreate __tx__.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use shamir_db::engine::meta::repl::bookmark_v3::{
    decode_bookmark_v3, load_bookmark_v3, save_bookmark_v3, BookmarkV3,
};
use shamir_db::engine::meta::repo_identity::RepoIdentity;
use shamir_db::engine::meta::{MetaEnvelope, MetaKey};
use shamir_db::engine::repo::BoxRepoFactory;
use shamir_db::storage::error::{DbError, FollowerRefusalReason};
use shamir_db::storage::types::RecordKey;
use shamir_db::SeedRefusal;
use shamir_query_types::wire::repl::ReplResponse;

use super::identity_fence_tests::{build_factory, build_memory, repo, write_rows};
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::identity_fence::{checks, recorded};
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn hello_records_actual_bookmark_value_before_any_pull() {
    let leader = build_memory().await;
    let follower = build_memory().await;
    let info = repo(&follower).tx_info_store().await.unwrap();
    let hello = InProcessReplSource::new(leader.clone())
        .hello("probe")
        .await
        .unwrap();
    checks::fence_hello_recorded(&follower, "app", "main", &hello, None)
        .await
        .unwrap();
    let bytes = info
        .get(RecordKey::from_slice(
            MetaKey::ReplicationBookmark.as_record_id().as_bytes(),
        ))
        .await
        .unwrap();
    // `decode_bookmark_v3` is the record's only reader: it refuses anything
    // but the current generation, so a successful decode is the version pin.
    let record = decode_bookmark_v3(&bytes).unwrap();
    assert_eq!(record.bookmark, 0);
    let fence = record.fence.expect("first Hello records a fence");
    assert_eq!(fence.bookmark, 0);
    assert_eq!(
        fence.lineage_id,
        repo(&leader).repo_identity().await.unwrap().lineage_id
    );
    assert_eq!(record.clean_through, None);
    assert_eq!(record.outstanding_receipt, None);

    let seeded = BookmarkV3 {
        fence: None,
        bookmark: 17,
        clean_through: None,
        outstanding_receipt: None,
    };
    save_bookmark_v3(&info, &seeded).await.unwrap();
    checks::fence_hello_recorded(&follower, "app", "main", &hello, None)
        .await
        .unwrap();
    let preserved_bytes = info
        .get(RecordKey::from_slice(
            MetaKey::ReplicationBookmark.as_record_id().as_bytes(),
        ))
        .await
        .unwrap();
    let preserved = decode_bookmark_v3(&preserved_bytes).unwrap();
    assert_eq!(preserved.bookmark, 17);
    let fence = preserved.fence.expect("Hello records the identity fence");
    assert_eq!(fence.bookmark, 17);
    assert_eq!(
        fence.lineage_id,
        repo(&leader).repo_identity().await.unwrap().lineage_id
    );
    assert_eq!(preserved.clean_through, None);
    assert_eq!(preserved.outstanding_receipt, None);
}
#[tokio::test]
async fn changed_first_pull_cannot_replace_first_hello_identity() {
    let first = build_memory().await;
    let regenerated = build_memory().await;
    write_rows(&regenerated, 10, 4).await;
    let follower = build_memory().await;
    let source = Arc::new(super::identity_fence_tests::StaticHelloSource {
        hello: InProcessReplSource::new(first)
            .hello("probe")
            .await
            .unwrap(),
        inner: Arc::new(InProcessReplSource::new(regenerated)),
        pulls: Default::default(),
    });
    let before = repo(&follower).current_commit_version().await.unwrap();
    let error = run_follower_loop(
        Arc::new(follower.clone()),
        source.clone(),
        FollowerLoopConfig::new("probe", "app", "main")
            .with_poll_wait_ms(0)
            .with_max_iterations(1),
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    super::identity_fence_tests::assert_identity_mismatch(&error, SeedRefusal::WrongIdentity);
    assert_eq!(source.pulls.load(Ordering::Acquire), 1);
    assert_eq!(
        repo(&follower).current_commit_version().await.unwrap(),
        before
    );
    assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), 0);
}

#[tokio::test]
async fn missing_identity_is_fail_closed_even_without_a_record() {
    let leader = build_memory().await;
    let follower = build_memory().await;
    let source = InProcessReplSource::new(leader);
    let mut hello = source.hello("probe").await.unwrap();
    if let ReplResponse::Hello { repos, .. } = &mut hello {
        repos[0].repo_lineage_id = None;
    }
    assert!(matches!(
        checks::fence_hello_recorded(&follower, "app", "main", &hello, None).await,
        Err(crate::replication::ReplError::Seed(
            SeedRefusal::MissingIdentity
        ))
    ));
    let mut pull = source.pull("app", "main", 1, 1000, Some(0)).await.unwrap();
    if let ReplResponse::Pull { history_epoch, .. } = &mut pull {
        *history_epoch = None;
    }
    let info = repo(&follower).tx_info_store().await.unwrap();
    assert!(matches!(
        checks::fence_pull_identity(&info, &pull, None, None).await,
        Err(crate::replication::ReplError::Seed(
            SeedRefusal::MissingIdentity
        ))
    ));
    assert_eq!(recorded::load(&info).await.unwrap(), None);
}

#[tokio::test]
async fn hello_history_epoch_change_stops_before_pull() {
    let leader = build_memory().await;
    let follower = build_memory().await;
    let source = InProcessReplSource::new(leader.clone());
    checks::fence_hello_recorded(
        &follower,
        "app",
        "main",
        &source.hello("probe").await.unwrap(),
        None,
    )
    .await
    .unwrap();
    repo(&leader).bump_history_epoch().await.unwrap();
    let error = checks::fence_hello_recorded(
        &follower,
        "app",
        "main",
        &source.hello("probe").await.unwrap(),
        None,
    )
    .await
    .unwrap_err();
    super::identity_fence_tests::assert_identity_mismatch(&error, SeedRefusal::WrongHistoryEpoch);
    assert_eq!(repo(&follower).replication_bookmark().await.unwrap(), 0);
}

#[test]
fn memory_and_hybrid_reopen_with_new_lineage_and_stop_followers() {
    for hybrid in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hybrid");
        let factory = || {
            if hybrid {
                BoxRepoFactory::hybrid(&path)
            } else {
                BoxRepoFactory::in_memory()
            }
        };
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        };
        let rt = runtime();
        let identity = rt.block_on(async {
            let leader = build_factory(factory()).await;
            repo(&leader).repo_identity().await.unwrap()
        });
        drop(rt);
        let rt = runtime();
        rt.block_on(async {
            let leader = build_factory(factory()).await;
            let observed = repo(&leader).repo_identity().await.unwrap();
            assert_ne!(identity.lineage_id, observed.lineage_id);
            assert_eq!(observed.history_epoch, 0);
            let follower = build_memory().await;
            let info = repo(&follower).tx_info_store().await.unwrap();
            recorded::save(
                &info,
                recorded::FenceRecord {
                    bookmark: 0,
                    lineage_id: identity.lineage_id,
                    history_epoch: identity.history_epoch,
                    observed_identity: Some(identity),
                },
            )
            .await
            .unwrap();
            let before = repo(&follower).current_commit_version().await.unwrap();
            let error = run_follower_loop(
                Arc::new(follower.clone()),
                Arc::new(InProcessReplSource::new(leader)),
                FollowerLoopConfig::new("probe", "app", "main").with_max_iterations(1),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
            super::identity_fence_tests::assert_identity_mismatch(
                &error,
                SeedRefusal::WrongIdentity,
            );
            assert_eq!(
                repo(&follower).current_commit_version().await.unwrap(),
                before
            );
        });
        drop(rt);
    }
}

#[tokio::test]
async fn bookmark_codec_round_trips_boundaries_and_rejects_trailing_bytes() {
    let follower = build_memory().await;
    let info = repo(&follower).tx_info_store().await.unwrap();
    let bookmark_key =
        || RecordKey::from_slice(MetaKey::ReplicationBookmark.as_record_id().as_bytes());
    // Round-trip the v3 bookmark CODEC through `save_bookmark_v3` — the v3
    // writer the receipt advance path is built on — because the
    // `recorded::save` fresh-baseline path on an ABSENT key forces the flat
    // AND fence bookmark to ZERO (bookmark.rs fresh-baseline branch), so it
    // cannot store an arbitrary bookmark. COUNTERFACTUAL: reverting to the
    // old "save the supplied record on an absent key and expect it back"
    // oracle turns the u64::MAX iterations red, because that writer forces
    // bookmark 0 and the equality against the supplied value is
    // deterministically false. The fence bookmark is synced to the flat
    // bookmark exactly like the receipt checkpoint does (the v3 decode
    // invariant `fence.bookmark == record.bookmark`).
    for bookmark in [0, 1, u64::MAX - 1, u64::MAX] {
        for observed_identity in [
            None,
            Some(RepoIdentity {
                lineage_id: [255; 16],
                history_epoch: u64::MAX,
            }),
        ] {
            // Fixture reset: each boundary pair round-trips from a clean key
            // (the strict writer refuses over foreign bytes and preserves an
            // existing record's bookmark).
            info.remove(bookmark_key()).await.unwrap();
            // Establish the fence with the fresh-baseline writer (it writes
            // bookmark 0 on an absent key, preserving the identity fields).
            recorded::save(
                &info,
                recorded::FenceRecord {
                    bookmark: 0,
                    lineage_id: [17; 16],
                    history_epoch: u64::MAX,
                    observed_identity,
                },
            )
            .await
            .unwrap();
            let fence_from_baseline = recorded::load(&info)
                .await
                .unwrap()
                .expect("the fresh baseline must be readable");
            // Write the boundary through the v3 writer, syncing the fence's
            // bookmark to the record's bookmark.
            save_bookmark_v3(
                &info,
                &BookmarkV3 {
                    fence: Some(recorded::FenceRecord {
                        bookmark,
                        ..fence_from_baseline
                    }),
                    bookmark,
                    clean_through: None,
                    outstanding_receipt: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                recorded::load(&info).await.unwrap(),
                Some(recorded::FenceRecord {
                    bookmark,
                    ..fence_from_baseline
                })
            );
            assert_eq!(
                load_bookmark_v3(&info).await.unwrap().unwrap().bookmark,
                bookmark
            );
            assert_eq!(
                repo(&follower).replication_bookmark().await.unwrap(),
                bookmark
            );
            // Honest trailing-byte probe: append one byte to the bytes the
            // real v3 writer produced, and expect the strict reader to
            // refuse. A refused state keeps refusing — the writer never
            // overwrites it (fixture reset below, not production behaviour).
            let mut bytes = info.get(bookmark_key()).await.unwrap().to_vec();
            bytes.push(0);
            info.set(bookmark_key(), Bytes::from(bytes)).await.unwrap();
            assert!(recorded::load(&info).await.is_err());
            // `save_bookmark_v3` blind-writes (encode + set), so the
            // refusal probe goes through the strict aware writer, which
            // reads before writing and refuses over foreign bytes.
            assert!(recorded::save(
                &info,
                recorded::FenceRecord {
                    bookmark,
                    ..fence_from_baseline
                }
            )
            .await
            .is_err());
        }
    }
    info.remove(bookmark_key()).await.unwrap();

    // Legacy tuple version 1 (the pre-v3 fixed-width fence encoding, no
    // trailing bytes) is a typed legacy refusal, never a rewrite: `load`
    // reports `LegacyBookmarkFormat` and `save` declines to mint a v3 record
    // over it.
    let legacy = MetaEnvelope::new((
        1u16,
        recorded::FenceRecord {
            bookmark: 7,
            lineage_id: [17; 16],
            history_epoch: 0,
            observed_identity: None,
        },
    ))
    .encode()
    .unwrap();
    info.set(bookmark_key(), Bytes::from(legacy)).await.unwrap();
    assert!(matches!(
        recorded::load(&info).await,
        Err(DbError::FollowerStateRefused {
            reason: FollowerRefusalReason::LegacyBookmarkFormat
        })
    ));
    assert!(recorded::save(
        &info,
        recorded::FenceRecord {
            bookmark: 0,
            lineage_id: [17; 16],
            history_epoch: 0,
            observed_identity: None,
        }
    )
    .await
    .is_err());
    info.remove(bookmark_key()).await.unwrap();
}
