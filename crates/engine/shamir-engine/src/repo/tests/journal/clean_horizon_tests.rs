//! Conservative cold certification over the same store after a hard drop.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{Repo, Store};
use shamir_tx::changefeed::{
    clean_horizon_key, decode_clean_horizon, decode_gap_marker, encode_gap_marker, gap_marker_key,
};
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::meta::repo_identity::{load_state, LifecycleState};
use crate::repo::durability_policy::{
    DurabilityPolicy, ReplicationServe, RetentionOverflow, WalCommitTier,
    DEFAULT_WAL_RETENTION_MAX_BYTES,
};
use crate::repo::{BoxRepo, RepoInstance};
use crate::table::TableConfig;
use crate::tx::IsolationLevel;

fn open(backing: &Arc<InMemoryRepo>) -> RepoInstance {
    RepoInstance::new(
        "clean-test".into(),
        BoxRepo::InMemory(backing.clone()),
        vec![TableConfig::new("items")],
    )
}

async fn commit(repo: &RepoInstance) -> u64 {
    let table = repo.get_table("items").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut m = new_map();
    m.insert("name".to_string(), QueryValue::Str("value".to_string()));
    let value = query_value_to_inner(&QueryValue::Map(m), interner).unwrap();
    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    table.insert_tx(&value, Some(&mut tx)).await.unwrap();
    repo.commit_tx(tx).await.unwrap();
    drop(snapshot);
    repo.tx_gate()
        .await
        .unwrap()
        .version_allocation_high_water_mark()
}

async fn j(store: &Arc<dyn Store>) -> u64 {
    decode_clean_horizon(&store.get(clean_horizon_key().into()).await.unwrap()).unwrap()
}

// Stop only the writer, NOT the clean-checkpoint path. Waiting for termination
// prevents the background drainer's retained feed from racing a new writer.
async fn stop_writer(repo: &RepoInstance) {
    repo.changefeed()
        .await
        .unwrap()
        .feed
        .shutdown_and_wait()
        .await
        .unwrap();
}

// Red without clean J: a complete journal still receives the conservative gap.
#[tokio::test]
async fn clean_shutdown_hard_reopen_has_no_new_gap() {
    let backing = Arc::new(InMemoryRepo::new());
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    let h = commit(&repo).await;
    repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
    let store = backing.store_get("__changelog__").await.unwrap();
    assert_eq!(j(&store).await, h);
    stop_writer(&repo).await;
    drop(repo);
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    let handle = repo.changefeed().await.unwrap();
    assert_eq!(
        handle.feed.read_from(&handle.store, 0, 100).await.gap_at,
        None,
    );
    assert_eq!(handle.feed.clean_horizon(), h);
    handle.feed.shutdown_and_wait().await.unwrap();
}

// Red without cold certification: complete events wrongly conceal unclean stop.
#[tokio::test]
async fn hard_drop_certifies_cursors_and_preserves_old_interval() {
    let backing = Arc::new(InMemoryRepo::new());
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    let first = commit(&repo).await;
    repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
    stop_writer(&repo).await;
    drop(repo);
    // New admission lifecycle: never commit on the stopped clean instance.
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    let h = commit(&repo).await;
    repo.flush_buffers().await.unwrap();
    let handle = repo.changefeed().await.unwrap();
    handle.feed.record_recovery_gap(1, first).await.unwrap();
    handle.feed.shutdown_and_wait().await.unwrap();
    drop(handle);
    drop(repo);
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    let handle = repo.changefeed().await.unwrap();
    let store = backing.store_get("__changelog__").await.unwrap();
    let interval = store.get(gap_marker_key().into()).await.unwrap();
    assert_eq!(decode_gap_marker(&interval).unwrap(), (1, h));
    for from in 0..=h {
        assert_eq!(
            handle.feed.read_from(&handle.store, from, 100).await.gap_at,
            Some(from.max(1)),
        );
    }
    assert_eq!(j(&store).await, h);
    commit(&repo).await;
    repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
    let pull = handle.feed.read_from(&handle.store, h + 1, 100).await;
    assert_eq!(pull.gap_at, None);
    assert_eq!(pull.events.len(), 1);
    handle.feed.shutdown_and_wait().await.unwrap();
}

// No J is a legacy directory. Reopening again does not widen the interval.
#[tokio::test]
async fn legacy_certifies_once_and_metadata_never_enters_ranges() {
    let backing = Arc::new(InMemoryRepo::new());
    let repo = open(&backing);
    let h = commit(&repo).await;
    repo.flush_buffers().await.unwrap();
    stop_writer(&repo).await;
    drop(repo);
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    let store = backing.store_get("__changelog__").await.unwrap();
    let gap = store.get(gap_marker_key().into()).await.unwrap();
    assert_eq!(decode_gap_marker(&gap).unwrap(), (1, h));
    repo.shutdown_clean(Duration::from_secs(30)).await.unwrap();
    stop_writer(&repo).await;
    drop(repo);
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    assert_eq!(store.get(gap_marker_key().into()).await.unwrap(), gap);
    let handle = repo.changefeed().await.unwrap();
    let rows = handle.store.range_from(Bytes::new(), 100).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        handle
            .feed
            .read_from(&handle.store, h + 1, 100)
            .await
            .gap_at,
        None,
    );
    handle.feed.shutdown_and_wait().await.unwrap();
}

// A staged repair with absent J models the durable state after failed J set.
#[tokio::test]
async fn gap_without_j_recertifies_idempotently_and_bad_j_refuses_recovery() {
    let backing = Arc::new(InMemoryRepo::new());
    let repo = open(&backing);
    let h = commit(&repo).await;
    repo.flush_buffers().await.unwrap();
    stop_writer(&repo).await;
    drop(repo);
    let store = backing.store_get("__changelog__").await.unwrap();
    store
        .set(gap_marker_key().into(), encode_gap_marker((1, h)))
        .await
        .unwrap();
    store.flush().await.unwrap();
    let repo = open(&backing);
    repo.recover_v2_inflight().await.unwrap();
    assert_eq!(j(&store).await, h);
    let interval = store.get(gap_marker_key().into()).await.unwrap();
    assert_eq!(decode_gap_marker(&interval).unwrap(), (1, h));
    stop_writer(&repo).await;
    drop(repo);
    store
        .set(clean_horizon_key().into(), Bytes::from_static(b"bad"))
        .await
        .unwrap();
    let repo = open(&backing);
    assert!(repo.recover_v2_inflight().await.is_err());
}

// A repair-pending version in the prefix refuses the Clean certificate:
// `finish_clean_shutdown` must reject the clamped checkpoint, and the
// lifecycle record stays Armed under `CompletedReseed` serving.
#[tokio::test]
async fn clean_shutdown_refuses_to_certify_past_a_deferred_version() {
    let backing = Arc::new(InMemoryRepo::new());
    let repo = RepoInstance::new(
        "clamped-shutdown".into(),
        BoxRepo::InMemory(backing.clone()),
        vec![TableConfig::new("items")],
    );
    // CompletedReseed: the Clean certificate WOULD be written if the
    // checkpoint succeeded.
    repo.set_durability(DurabilityPolicy::new(
        WalCommitTier::Buffered,
        DEFAULT_WAL_RETENTION_MAX_BYTES,
        RetentionOverflow::RefuseWrites,
        ReplicationServe::CompletedReseed,
    ))
    .unwrap();
    // No background pass may retire the injected version before the checkpoint.
    repo.disable_background_drainer_for_test();
    repo.recover_v2_inflight().await.unwrap();
    repo.ensure_replication_armed().await.unwrap();
    let h = commit(&repo).await;

    // Establish completed event persistence before injecting.
    {
        let handle = repo.changefeed().await.unwrap();
        handle.feed.flush_hint();
        for _ in 0..10_000 {
            if handle.feed.last_persisted_version() >= h {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            handle.feed.last_persisted_version() >= h,
            "event {h} must be persisted before the pending injection"
        );
        // Inject the channel-full state: version h is repair-pending.
        handle.feed.repair_pending().record_channel_full(h);
    }

    // Exercise `finish_clean_shutdown` directly: no `flush_buffers` drain
    // that could retire the injected version before the checkpoint.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let result = repo.finish_clean_shutdown(deadline).await;
    let error = result.expect_err("a clamped checkpoint must refuse the Clean certificate");
    let message = match error {
        DbError::Storage(message) => message,
        other => panic!("a clamped checkpoint is a storage error: {other:?}"),
    };
    assert!(
        message.contains("clamped"),
        "the error must name the clamp: {message}"
    );
    assert!(
        message.contains(&format!("requested through {h}")),
        "the error must name the requested horizon: {message}"
    );
    let stored: u64 = message
        .split("stored through ")
        .nth(1)
        .and_then(|tail| tail.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse().ok())
        .unwrap_or_else(|| panic!("the error must name the stored horizon: {message}"));
    assert!(
        stored < h,
        "the stored horizon {stored} must stay below the deferred version {h}"
    );

    // The lifecycle record stays Armed: no Clean certificate was written.
    let store = repo.tx_info_store().await.unwrap();
    let state = load_state(&store).await.unwrap();
    assert_eq!(
        state,
        Some(LifecycleState::Armed),
        "a clamped checkpoint must not write the Clean certificate"
    );
    stop_writer(&repo).await;
    drop(repo);
}
