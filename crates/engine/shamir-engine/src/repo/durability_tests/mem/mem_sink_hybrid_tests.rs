//! Hybrid-backend (Mem WAL sink over a persisted identity) policy tests.
//! Requires the `fjall` feature: `BoxRepoFactory::hybrid` wraps the
//! fjall-backed half of the hybrid factory.

use shamir_query_types::batch::VisibilityWait;
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::TableConfig;

const STATUS: VisibilityWait = VisibilityWait::Bounded { timeout_ms: 0 };

#[tokio::test]
async fn hybrid_reopen_starts_a_new_lineage_and_keeps_no_table_data() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("hybrid-info");
    let policy = crate::repo::durability_policy::DurabilityPolicy::new(
        crate::repo::durability_policy::WalCommitTier::Synced,
        crate::repo::durability_policy::DEFAULT_WAL_RETENTION_MAX_BYTES,
        crate::repo::durability_policy::RetentionOverflow::RefuseWrites,
        crate::repo::durability_policy::ReplicationServe::Durable,
    )
    // Hybrid backend: Mem WAL sink, no persistent WAL; the Synced tier is
    // silently downgraded by `for_wal_backend`.
    ;
    let repo = RepoInstance::from_factory_with_durability(
        "hybrid-policy".into(),
        BoxRepoFactory::hybrid(path.clone()),
        vec![TableConfig::new("items")],
        policy,
    )
    .await
    .unwrap();
    let identity = repo.repo_identity().await.unwrap();
    let table = repo.get_table("items").await.unwrap();
    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    table
        .insert_tx(&InnerValue::Str("ephemeral".into()), Some(&mut tx))
        .await
        .unwrap();
    let info = repo.commit_tx_with_options(tx, STATUS).await.unwrap();
    drop(pin);
    let group = repo.wal_group().await.unwrap();
    assert!(group.is_mem_sink());
    assert_eq!(group.instance_sync_calls(), 0);
    assert_eq!(group.instance_sync_rounds(), 0);
    assert_eq!(group.recoverable_through(), info.commit_version);
    repo.shutdown_clean(std::time::Duration::from_secs(10))
        .await
        .unwrap();
    repo.stop_journal_writer_for_test().await.unwrap();
    drop(table);
    drop(group);
    drop(repo);
    // The first incarnation's background tasks (drain loop) hold the fjall
    // directory lock until they next run and observe the owner gone; on a
    // current-thread runtime that happens only once we yield. Retry the open
    // while the lock is still being released (bounded: 5 s).
    let mut attempts = 0;
    let reopened = loop {
        match RepoInstance::from_factory_with_durability(
            "hybrid-policy".into(),
            BoxRepoFactory::hybrid(path.clone()),
            vec![TableConfig::new("items")],
            policy,
        )
        .await
        {
            Ok(repo) => break repo,
            Err(err) if attempts < 250 && err.to_string().contains("Locked") => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(err) => panic!("reopen failed after {attempts} retries: {err}"),
        }
    };
    // PR #160 lineage fence: hybrid repositories mint a NEW lineage at every
    // process start (nothing survives a restart), so the reopened identity
    // must differ from the first incarnation's.
    assert_ne!(reopened.repo_identity().await.unwrap(), identity);
    assert!(reopened.wal_group().await.unwrap().is_mem_sink());
    assert_eq!(
        reopened
            .get_table("items")
            .await
            .unwrap()
            .counter()
            .get()
            .await
            .unwrap(),
        0
    );
    reopened.stop_journal_writer_for_test().await.unwrap();
}
